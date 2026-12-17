# 四类云能力的本地/自托管服务基础设施设计

日期：2026-12-12
基线：`community` 分支（上游 DonutBrowser v0.37.3 `d1ec586f` + 本仓社区化改造）
范围：**只读审计 + 架构设计**。本文件不改变任何代码；客户端接线、门控替换见任务 #7。
非目标：跨 OS 指纹（单独立项）；不伪造/不绕过任何 Donut 官方云鉴权。

工作量分级：**S**（≤2 人周）/**M**（3–6 人周）/**L**（≥7 人周，含新服务端组件与协议实现）。

| 能力 | 本设计结论 | 工作量 |
| --- | --- | --- |
| Agent 任务 + 定时调度 | 自建本地 Agent 运行时（LLM 循环 + 工具执行）+ 本地 routine 库/调度器 + 独立守护进程；聊天/记忆经 donut-sync 自托管 | **L** |
| 远程控制/会话 | 自建 relay + 出站式 host agent（无需开放入站端口），保留 `cdp-relay/1` 客户端契约；资料交接走 donut-sync | **L** |
| Cookie Bot | 本地调度 + 本地浏览器自动化宿主（复用现有 CDP/REST 工具与 cookie 管线）；远程 fleet 可后置 | **M** |
| 团队协作 | 扩展现有 `donut-sync`（本地身份 + 角色 + 锁 + 活动流 + 团队命名空间） | **M** |
| 共享身份/配置层（四类共用） | 身份并入 donut-sync 或独立 `fpbox-auth`；客户端可配置的 service endpoint | **S–M** |

---

## 0. 总体原则

1. **默认本机闭环**：所有服务默认只绑定 `127.0.0.1`；不出本机即可完整使用四类能力（远程会话除外——它本质上跨机，但 relay/host 均可由用户自建）。
2. **零官方依赖模式**：自托管模式下，客户端与所有服务**不得**向 `*.donutbrowser.com`、`download.wayfern.com` 等官方域发起任何请求（Wayfern 浏览器自身的可选 token 除外，见 §9）。现有硬编码官方端点清单见附录 A。
3. **协议契约优先**：尽量保持客户端已有的线上契约（`cdp-relay/1`、SSE 帧词汇、同步对象路由），把"官方云"替换成"用户自建实现"，减少客户端改动面。
4. **服务端与主仓同许可**：新增服务端 crate/容器一律 AGPL-3.0，源码同仓（满足 AGPL 第 13 条）。
5. **不伪造官方鉴权**：本地身份体系独立签发自己的 token；不复用、不伪造 Donut access token / entitlements / Wayfern token。

---

## 1. 现状审计总表

### 1.1 能力 × 本地/云端职责

| 能力 | 已在本地的逻辑 | 官方云依赖 | 关键文件 |
| --- | --- | --- | --- |
| Agent 任务 | 资料装载、Wayfern 启动、CDP 引擎连接、批量/转向/停止、任务视图、聊天本地存档、每 profile 记忆笔记、收件箱 | entitlement `agent`、agent token 签发、routines/日程/认领、credits、run 上报、playbooks、聊天密封云同步、webhook/Slack 集成 | `src-tauri/src/agent_tasks/**` |
| 远程控制/会话 | 会话索引/状态机消费、启动门禁、资料交接门禁、CDP relay 客户端、live view | 远程主机租赁与调度（VM/fleet）、会话 CRUD、SSE 事件流、relay 端点下发、资料云存储 | `remote_session.rs`、`remote_handoff.rs`、`cdp_target.rs` |
| Cookie Bot | 仅"出口可达性"本地预检；浏览器自动化原语散落在其他模块 | 日程/冲突/运行/预设/用户模板/用量全部在云；bot 行为本身也由云端主机执行 | `cookie_bot.rs`（纯 wire） |
| 团队协作 | 只读角色本地执行、启动门禁、profile 锁客户端、团队同步的 group/权限消费 | 账号/团队成员/角色、profile-locks、团队活动流、团队命名空间与席位校验（donut-sync 的 Account/Cloud 模式反向调用 Donut API） | `team_lock.rs`、`team_members.rs`、`team_activity.rs`、`team_roles.rs`、`sync/*`、`donut-sync/src/*` |

### 1.2 共享出口常量（全部需要可配置化）

`src-tauri/src/cloud_auth.rs:16-17`：

```rust
pub const CLOUD_API_URL: &str = "https://api.donutbrowser.com";
pub const CLOUD_SYNC_URL: &str = "https://sync.donutbrowser.com";
```

其余官方端点均基于这两个常量拼接（附录 A）。`donut-sync/src/accounts.rs:14-21` 另有 `DEFAULT_DONUT_API_URL = "https://api.donutbrowser.com"`，`mcp_remote.rs:6,70` 有 `wss://api.donutbrowser.com/api/mcp-bridge`。

### 1.3 可复用的既有底座

- **自托管同步已存在**：`donut-sync/` 是完整可自建服务端（S3 兼容存储、`/v1/objects/*`、`/v1/transfer`、`/v1/locks/*`、`/v1/objects/subscribe` SSE、可选的静态 `SYNC_TOKEN` 模式与 at-rest 加密）。`donut-sync/src/http.rs:245-285` 为路由表，`donut-sync/src/config.rs` 为全部环境变量。
- **浏览器自动化原语**：`browser_runner.rs`、`cdp_target.rs`（本地/远端 CDP 统一入口）、`live_view.rs`（截屏/输入回放）、`api_server.rs`（本地 REST 自动化）、`mcp_server.rs`（工具引擎）、`human_typing.rs`/`human_hold.rs`、`cookie_manager.rs`/`cookie_paste.rs`/`cookie_health.rs`。
- **身份/加密原语**：`donut-sync/src/jwt.rs`（RS256 校验）、`auth.rs`（`Mode::SelfHosted/Cloud/Account`、`TeamRole`）、`locks.rs`（租约锁）；客户端 `sync/encryption.rs`（E2E 密封）。
- **客户端已有自托管通路**：`sync/account_server.rs:1-8` 定义三种同步源（Cloud / Account / SelfHosted），`sync/engine.rs:784-836` 在未登录时回退到 `settings.sync_server_url` + `SYNC_TOKEN`（`sync/engine.rs:885-887` `is_self_hosted_sync`）。

---

## 2. 能力一：Agent 任务 + 定时调度（L）

### 2.1 现状（file:line）

- 模块自我定位："Donut 只是界面；不调用任何模型"——引擎在 Wayfern 浏览器内，云端跑模型并回报：
  `agent_tasks/mod.rs:1-10`、`AGENTS.md:79`。
- entitlement 门控：`agent_tasks/mod.rs:221-233`（`AGENT_NOT_ENTITLED`）。
- token：云端 `POST {CLOUD_API_URL}/api/agent/token`（`agent_tasks/cloud.rs:406-419`），客户端缓存/刷新（`agent_tasks/token.rs`），并通过 CDP `Wayfern.agentConfigure` 交给引擎（`agent_tasks/mod.rs:254-296`）。
- 引擎驱动：`Wayfern.agentStart/agentControl/agentAnswer`（`agent_tasks/mod.rs:675,1219,1252`；`agent_tasks/engine.rs:1-10` 明确这是 Wayfern 专有 CDP 域）。
- routine/日程：routine 列表、保存、删除、查询均在云（`agent_tasks/cloud.rs:421-508`）；桌面只"认领到期 fire"（`agent_tasks/schedule.rs:1-8,102-160`，claim 端点 `cloud.rs:508`）。
- run 生命周期上报：`cloud.rs:550,592`；本地 `reports.rs` 只负责并发/重试通道。
- 本地确实存在的：聊天记录 `agent_chats/<id>.json`（`agent_tasks/chat.rs:7-8,353`）、每 profile 记忆笔记（`agent_tasks/memory.rs:130`）、收件箱聚合（`agent_tasks/inbox.rs:1-10`）、批量与转向（`agent_tasks/batch.rs`、`mod.rs`）。
- 云端还有：credits（`cloud.rs:400`）、playbooks（`agent_tasks/playbooks.rs:216-259`）、聊天密封同步（`agent_tasks/chat_sync/remote.rs:122-249`，均走 `/api/agent/*`）、Webhook/Slack 集成（`agent_tasks/integrations.rs:111-253`）。
- 启动入口：`agent_tasks/host.rs:302-343` 的命令分发（`routines.*`、`tasks.run`、`credits.get`）。

### 2.2 目标架构

```
┌────────────────────────────── fpbox-desktop ──────────────────────────────┐
│ 现有 Agent UI / 命令层 (agent_tasks::host)                                 │
│        │ 本地 REST / Tauri IPC（不再走 cloud_api）                          │
│        ▼                                                                  │
│ 本地 Agent 服务（M1 可 in-process，M4 起独立守护进程 fpbox-agentd）          │
│   ├─ RoutineStore      SQLite: routines / fires / runs / playbooks         │
│   ├─ LocalScheduler    next_fire 持久化、时区、错过策略（立即/跳过/补跑）     │
│   ├─ RunOrchestrator   每 profile 串行队列、批量并发上限、停止/转向           │
│   ├─ LocalAgentLoop    LLM ⇄ 工具循环（OpenAI 兼容 chat/completions）        │
│   │     ├─ LLM Provider 配置: base_url / api_key(钥匙串) / model / 参数      │
│   │     └─ Tool Executor → 复用 mcp_server 工具集 + cdp_target Page.*       │
│   ├─ ProfileHost       启动浏览器（Wayfern 有用户 token 则用之，否则 Chromium/ │
│   │                     Chrome 通道），CDP 连接，页面池                      │
│   └─ LocalReports      本地运行历史 + 可选用户自建 webhook（仅用户 URL）       │
└───────────────────────────────────────────────────────────────────────────┘
        │ 聊天/记忆跨设备时（可选）
        ▼
   donut-sync（自托管，见 §5）：对象存储 + E2E 密封；替代 /api/agent/chat-* 云路由
```

### 2.3 关键设计决策

1. **不能复用 Wayfern 引擎域**：`Wayfern.agent*` 是闭源浏览器内实现，模型与工具循环在官方侧。本地 Agent 必须自建循环（LLM tool-calling + CDP 工具执行）。可复用的是 `mcp_server.rs` 的浏览器工具集（`mcp_toolsets.rs`）与 `cdp_target.rs` 的会话管理——这两者已在本地完整实现。
2. **LLM Provider**：默认 OpenAI 兼容协议（Ollama / LM Studio / vLLM / 任意网关）。配置进 `AppSettings`：`agent_llm_base_url`、`agent_llm_model`、`agent_llm_api_key`（钥匙串，不落 JSON）；不做内置模型下载。
3. **调度持久化**：新增 SQLite（`rusqlite` 已在依赖内，bundled）。表：`routines(id, profile_id, prompt, schedule_json, enabled, next_fire_at, action_cap)`、`fires(id, routine_id, due_at, claimed_by, state)`、`runs(id, routine_id, started_at, ended_at, status, report_json)`。单机即可；多机调度可沿用现有"认领"语义（先到先得租约），但 M1–M3 不做多机。
4. **守护进程形态**：桌面打开时 in-process 跑即可；需要"关窗也定时"时提供 `fpbox-agentd`（同仓新 crate，复用同一 SQLite 与本地 REST），由系统服务/计划任务拉起。守护进程只监听回环。
5. **token 语义替换**：本地模式下 `mint_token` 改为本地签发（JWT/HMAC，绑定本机实例与 profile 会话），仅用于本地引擎；不产出、不接受官方 agent token。
6. **聊天跨端同步**：`chat_sync` 现有协议（密钥封装/密封记录/分页）与 donut-sync 对象模型高度同构。M3 方案：把 `agent_tasks/chat_sync/remote.rs` 的 transport 换成 "donut-sync 扩展路由"（新增 `/v1/agent/chats*`，或直接用 `/v1/objects/` 前缀 + 自有 manifest），crypto/keys/records 层保留。
7. **Webhook/Slack**：本地出站 HTTP，仅允许用户显式配置的 URL；禁止默认指向官方 `hooks/agent/*`（`agent_tasks/integrations.rs:118-136`）。

### 2.4 代码缺口（file:line）

| 缺口 | 位置 |
| --- | --- |
| entitlement 门控改为本地开关 | `agent_tasks/mod.rs:221-233` |
| token 签发替换 | `agent_tasks/cloud.rs:406-419`；`agent_tasks/token.rs`；`mod.rs:254-296` |
| runtime 循环替换（引擎域） | `agent_tasks/engine.rs:1-10`；`agent_tasks/mod.rs:675,1219,1252` |
| routine 存储/CRUD/日程 | `agent_tasks/cloud.rs:421-508`；`agent_tasks/schedule.rs:102-160` |
| run 上报 | `agent_tasks/cloud.rs:550,592`；`agent_tasks/reports.rs` |
| credits | `agent_tasks/cloud.rs:400`；`host.rs:312` |
| playbooks 云端化 | `agent_tasks/playbooks.rs:216-259` |
| 聊天云同步 transport | `agent_tasks/chat_sync/remote.rs:122-249` |
| 集成（webhook/subscriptions） | `agent_tasks/integrations.rs:111-253` |
| 命令分发中的云端语义 | `agent_tasks/host.rs:302-343` |

### 2.5 里程碑

- **A1（M）**：本地单任务 Agent（本地 LLM + 工具循环 + CDP），无 routine；UI 直连本地命令。
- **A2（M）**：本地 routine 库 + 持久化调度器（SQLite）、错过策略、停止/转向。
- **A3（S–M）**：playbooks/记忆/聊天本地化；聊天跨端改 donut-sync。
- **A4（M）**：`fpbox-agentd` 守护进程 + 系统服务 + 多 profile 队列 + 本地报告/用户 webhook。

---

## 3. 能力二：远程控制/会话（L）

### 3.1 现状（file:line）

- 云是唯一能租赁远程主机的一方：`remote_session.rs:1-8`。
- 会话 API：启动 `POST /api/remote-sessions`（`remote_session.rs:288`）、结束（`:376`）、列表（`:476`）、单查（`:490`）、CDP 描述符 `GET /api/remote-sessions/{id}/cdp`（`:568`）、事件流 `GET /api/remote-sessions/events`（`:1202`，SSE）。
- 会话状态词汇：`provisioning | ready | live | closed | error`，`cdp_ready`，`kind = interactive|cookie_bot`（`remote_session.rs:424-449`）。
- SSE 帧：data 内 `{"type":"snapshot"|"state"|"progress"|"closed", "at", "sessions"|"session"}`；心跳走 `event: ping|heartbeat`（`remote_session.rs:991-1002`）。
- relay 契约：`{"ws_url","protocol":"cdp-relay/1","auth":"bearer"}`（`remote_session.rs:540-556`）；客户端以 **Authorization: Bearer** 头连接（`cdp_target.rs:1407-1430`，绝不放进 query），帧为原始 CDP JSON，单帧上限 16 MiB（`cdp_target.rs:55,1394-1399`）。
- 资料交接：远端结束后由本机经同步引擎拉回（`remote_handoff.rs:1-45`；`sync/engine.rs:4554` `pull_profile_after_remote_session`）。
- 出口预检：远端只接受公网可达出口（`remote_exit.rs:1-45`；`remote_session.rs:281`、`cookie_bot.rs:769`）。
- 反向相邻能力：Donut 云驱动本机 MCP 的 `mcp_remote.rs`（出站 WS + `donut-mcp-bridge/1`，`:1-66,70`）——本设计不重做，但 relay 建成后可复用同一出站通道形态。

### 3.2 目标架构（出站式，无需公网入站）

```
controller(desktop)                        用户自建控制面 (VPS/局域网)                    host agent(用户机器/VM)
┌──────────────┐   HTTPS  /v1/sessions*  ┌────────────────────────────┐   WSS(出站)   ┌────────────────────┐
│ remote_session│ ──────────────────────▶ │ fpbox-relay / control      │ ◀──────────── │ fpbox-hostd        │
│ 客户端契约不变 │   SSE /v1/sessions/events│  ├ 会话表/生命周期状态机      │  双向 CDP 帧   │  ├ 拉取 profile     │
│ cdp_target    │ ◀────────────────────── │  ├ SSE 快照+增量             │               │  ├ 启动浏览器/CDP   │
│  Bearer=本地JWT│  GET .../{id}/cdp      │  ├ /v1/relay?session=&role=  │               │  ├ 会话 lease 续约  │
└──────────────┘ ──────────────────────▶ │  └ 鉴权/租约/限流            │               │  └ 结束后回传资料   │
                                          └────────────────────────────┘               └────────────────────┘
                                                     ▲                                        │
                                                     └──────────── donut-sync（资料交接） ◀────┘
```

### 3.3 关键设计决策

1. **保留客户端契约**：新控制面直接实现 `cdp-relay/1` 与上述 SSE 词汇，客户端只需替换 base URL 与 token 来源（任务 #7），`remote_session.rs` 的状态机/门禁不动。
2. **NAT 穿透**：host agent 只做出站 WSS（同 `mcp_remote.rs` 的安全论证），relay 按 `session_id` 配对 controller/host 两条 socket；无需端口映射。可选 WebRTC DataChannel + 自建 STUN/TURN（coturn）降低延迟，WS relay 作为基线始终保留。
3. **会话生命周期**：control plane 维护 `provisioning→ready→live→closed/error`；host 注册时声明 `platform/容量`；创建会话时按 profile 的 `remote_platform` 选 host；`cdp_ready` 仅在 host 上报浏览器 CDP 可连后置真。
4. **认证**：
   - controller：本地身份体系签发的 access token（Bearer），relay 校验 JWT（RS256，与 donut-sync `jwt.rs` 同源实现）。
   - host：设备 token（长期）+ 每会话短期 session token；relay 只允许 host 加入分配给它的 session。
   - 绝不把 token 放 URL；控制面日志脱敏。
5. **资料交接**：host 通过 donut-sync 拉取 profile 包（`SYNC_TOKEN` 或团队 token），结束时上传；controller 用现有 `pull_profile_after_remote_session`（`sync/engine.rs:4554`）拉回。host 侧必须沿用现有 `sync/lease.rs` 的租约语义，防两写。
6. **出口检查**：host agent 复用 `remote_exit` 判定；本地回环代理在远端一律拒绝（现有逻辑不放松）。
7. **远程控制（反向 MCP）**：若需要"自托管版 Enterprise remote control"，M4 可让 `mcp_remote.rs` 指向自建 relay（协议不变），前提是控制面实现 `donut-mcp-bridge/1` 服务端。

### 3.4 代码缺口（file:line）

| 缺口 | 位置 |
| --- | --- |
| 会话 CRUD 云端点 | `remote_session.rs:288,371-386,476-506` |
| CDP 描述符 | `remote_session.rs:568` |
| SSE 事件流 | `remote_session.rs:1202`（解析器 `:908-1002` 可原样复用） |
| 云登录/云同步前置门 | `remote_session.rs:1342,1358-1383` |
| token 来源 | `remote_session.rs:622-630`（`access_token_for_cdp`） |
| host 侧守护进程 | **仓库内不存在**（fleet/VM 供应为官方闭源侧） |
| 控制面（relay/调度） | **仓库内不存在**，需新建 crate |
| 资料交接 | 已有客户端逻辑 `remote_handoff.rs` + `sync/engine.rs:4554`；缺 host 侧 |

### 3.5 里程碑

- **R1（M）**：自建 control plane + relay（单用户、手动注册 host、单会话、`cdp-relay/1`）。
- **R2（M）**：`fpbox-hostd`（出站 WSS、启动浏览器、profile 拉取/回传、lease）。
- **R3（M）**：多 host 调度 + 事件流全量语义 + 会话恢复/清理 + 出口预检。
- **R4（S–M）**：WebRTC/TURN 可选低延迟路径；反向 MCP bridge。

---

## 4. 能力三：Cookie Bot（M）

### 4.1 现状（file:line）

- 纯 wire：`cookie_bot.rs:1-10` 明确"行为全部归云 API；本地不保留任何 schedule 副本"。
- 云端路由：`/api/cookie-bot`（`cookie_bot.rs:849`）下的 schedules（`:859,880,932,1174`）、conflicts（`:1204`）、runs（`:1235-1281`）、presets（`:1298`）、user-templates（`:1334-1401`）、usage（`:1478`）。
- 本地仅：出口可达性预检（`cookie_bot.rs:623-729,769`；`remote_exit.rs`）、本地 profile 事实上报（`cookie_bot.rs:1006-1060`，同为云调用）、`COOKIE_BOT_REQUIRES_CLOUD_SYNC`（`:639`）。
- bot 行为（导航、暖 cookie、节奏）在远端主机执行；本机没有调度器与执行器。

### 4.2 目标架构（本地宿主）

```
┌──────────────────────── fpbox-desktop / cookiebotd ───────────────────────┐
│ CookieBotService (本地)                                                    │
│  ├─ ScheduleStore   SQLite: profile_id, preset, sites[], window(时区),     │
│  │                  max_minutes, enabled, next_fire_at                     │
│  ├─ Scheduler       每 profile 互斥（复用 profile 锁），冲突本地判定          │
│  ├─ Runner          启动该 profile 浏览器（现有 browser_runner + 代理/Xray） │
│  │    ├─ 导航站点序列，按 presets（本地内置: balanced/thorough/…）           │
│  │    ├─ 人类化节奏: human_typing / human_hold / 滚动/停留                  │
│  │    └─ cookie 持久化与校验: cookie_manager / cookie_paste / cookie_health  │
│  ├─ Templates       用户模板本地 CRUD（替代 /user-templates）               │
│  └─ Reports         本地运行历史 + 用量统计 + 可选用户 webhook               │
└───────────────────────────────────────────────────────────────────────────┘
可选：用户 VPS 上的 fpbox-hostd 复用 §3 的 runner，把"远程执行"变成自托管 fleet
```

### 4.3 关键设计决策

1. **本地跑，不走云**：单机本地运行天然满足出口条件（本地代理可用）；`remote_exit` 的公网可达限制只在"远端主机执行"时适用，本地 runner 不施加该限制。
2. **预设/模板本地化**：presets 由本地配置定义（站点轨迹长度/停留/滚动模式），user-templates 存 SQLite；不再有服务端下发。
3. **调度**：与 Agent scheduler 共用同一个"任务调度内核"（`fpbox-agentd` 可同时承载两类定时任务），但 Cookie Bot 不需要 LLM。
4. **运行隔离**：一个 profile 同时只允许一个 run（本地锁 + `sync/lease.rs`）；运行前快照 cookie 目录，失败回滚，避免写坏身份。
5. **fleet 后置**：M3 可选让用户自己的 host 执行，复用 §3 的 host agent；不实现官方 VM 供应。

### 4.4 代码缺口（file:line）

| 缺口 | 位置 |
| --- | --- |
| 全部日程/运行/模板/用量云调用 | `cookie_bot.rs:849-1478` |
| 云同步前置门 | `cookie_bot.rs:639` |
| 本地事实上报 | `cookie_bot.rs:1006-1060` |
| 本地调度器/执行器 | **不存在**（需新建，复用 `browser_runner.rs`、`cdp_target.rs`、`human_*`、`cookie_*`） |
| bot 行为定义（presets） | 云端；本仓无本地定义（需自建） |

### 4.5 里程碑

- **C1（M）**：本地 schedule + runner（单机、人工"run now"+夜间定时）。
- **C2（S）**：presets/user-templates/usage 本地化 + 报告。
- **C3（M，可选）**：自托管 fleet（host agent 复用）。

### 4.6 W3 落地口径（实现于 `src-tauri/src/local_cookie_bot/`）

**预设（内置三档，静态表 `presets.rs`）**。三档不是"深浅"营销档位，而是夜间预算的三种常见回答；参数固定在代码里并由单测钉住，改数值必须先改测试。

| 档位 | 总时长 `max_minutes` | 单站停留 | 滚动步数 | 站间休息 | 抖动 |
| --- | --- | --- | --- | --- | --- |
| `gentle` | 20 | 45–90 s | 2–4 | 20–40 s | 300–600 s |
| `balanced`（默认） | 45 | 90–180 s | 4–8 | 30–60 s | 300–900 s |
| `thorough` | 60 | 150–240 s | 8–12 | 45–90 s | 300–900 s |

- 抖动只把起火时间往后推（`jittered()` 取 `0..=jitter` 的随机秒），因此 `next_run_at` 一旦写入就同时被调度 tick 与 UI 读取，两处不会对"今晚几点开始"给出不同答案。
- 预设只决定节奏；实际访问站点永远来自用户自己的站点列表（见 G1：**内置模板不做**，`get_presets().templates` 为空，本地模板 CRUD 只存用户自建列表）。

**Headless（G3）**：`CommunityServices.cookie_bot_headless` 默认 `true`（serde `default_cookie_bot_headless()`），runner 以 `LaunchOptions::automation(None, headless)` 启动 Wayfern。权衡：隐藏窗口是夜间无人值守的默认答案，但 Wayfern 的某些反检测路径在纯 headless 下与有头模式不完全一致；用户可在「社区服务」关闭该项，代价是每次运行有真实浏览器窗口留在桌面上。两种模式共用同一条导航/滚动/停留代码路径，差异只在启动参数。

**能力边界（G4）**：本地 runner 通过 CDP 驱动真实的 Wayfern 实例，因此只接受 Wayfern 配置文件；其他浏览器没有可连接的 CDP 端点，一律返回 `COOKIE_BOT_LOCAL_REQUIRES_WAYFERN`，而不是尝试降级启动。

**单用户语义（G5）**：本地没有团队与席位概念——`conflicts` 恒为空列表、team tab 不出现、`usage` 只聚合本机 `runs` 表。`billed_seconds` 仍按运行秒数记录，仅用于本地用量图（不是计费）。

**互斥与补跑**：`store::active_runs` 提供每 profile 的租约（`claim_active`/`release_active`），进程启动时 `recover_stale()` 把上个进程遗留的租约对应 run 标 `failed`/`interrupted`；tick 每 30 s 扫一次，起火时间晚到 ≤1 h 的照常补跑，超过 1 h 记 `skipped` + `missed` 并推进下一次。DST 由 `chrono-tz` + `resolve_local()` 处理：春季不存在的本地时刻顺延到第一个存在分钟，秋季重复时刻取较早一次（有单测覆盖 New York/Berlin）。

---

## 5. 能力四：团队协作（M）

### 5.1 现状（file:line）

- 团队身份/成员/角色全部来自云：`CloudUser.team_id/team_role`（`cloud_auth.rs` 的 `CloudUser`）、成员管理 `GET/POST /api/teams/{id}/members*`（`team_members.rs:61-65`）。
- 只读角色本地执行：`team_roles.rs:15-25,148-205`（`launcher` 只读；按命令/MCP 工具拒绝）。
- profile 锁：`/api/profile-locks/{profile_id}`（`team_lock.rs:101`）、列表/心跳（`:364,400`）；仅在登录且付费订阅时启用（`team_lock.rs:543-550`）。
- 团队活动流：`POST /api/teams/activity`（`team_activity.rs:124`），本地只做内存队列/批量重试。
- 团队同步：donut-sync 的 `Mode::Account` 会把设备 token 反向回源到 Donut API 解析（`donut-sync/src/accounts.rs:1-21`）；`Mode::Cloud` 依赖 Donut 签发的 JWT（`donut-sync/src/auth.rs:9-17`）。角色/组限制已在服务端实现（`auth.rs:20-31,35-46`），但"谁是谁"仍由 Donut 云决定。
- 客户端团队命名空间：`sync/engine.rs` 的 `get_team_key_prefix`、`is_team_seat` 依赖 `CLOUD_AUTH.get_user()`（约 `:838-880`）。

### 5.2 目标架构（扩 donut-sync 为团队服务）

```
                    ┌──────────────── fpbox-team（donut-sync 扩展或同进程模块） ────────────────┐
客户端(desktop) ───▶│ 身份: 本地账号(邮箱+argon2) 或 OIDC；JWT RS256（复用 jwt.rs）            │
                    │       access(15m) + refresh；设备 token；JWKS 端点                       │
                    │ 团队: teams / members / invites / roles(owner|admin|member|launcher)       │
                    │ 命名空间: users/{sub}/ 、 teams/{team}/（复用 auth.rs prefix 逻辑）         │
                    │ 数据: /v1/objects/*、/v1/transfer、/v1/objects/subscribe（已有）           │
                    │ 锁:   /v1/locks/*（已有，locks.rs）                                       │
                    │ 活动: /v1/team/activity（新增，镜像 team_activity.rs 载荷）                │
                    │ 成员: /v1/team/members*（新增，镜像 team_members 契约）                    │
                    │ 组权限: group_ids 过滤（auth.rs 已实现，接本地成员数据）                    │
                    └───────────────────────────────────────────────────────────────────────────┘
```

### 5.3 关键设计决策

1. **单一服务、两种模式**：donut-sync 已有对象/传输/订阅/锁/SSE 与角色骨架，团队功能作为同进程模块最省事；Docker 仍是一个镜像 + 一个 compose。
2. **本地身份**：新增 `AuthMode::Local`（对比现有 `SelfHosted` 单口令）：邮箱+argon2 密码、邀请制；JWT claims 携带 `sub/team/role/groups`，`auth.rs` 的 `UserContext` 直接消费。OIDC（Keycloak/Authentik）作为 M3 可选项。
3. **兼容旧模式**：`SYNC_TOKEN` 静态模式保留（单人/小团队免账号）；`Account/Cloud` 模式保留给"仍想用官方账号"的安装——但自托管独立模式完全不触碰官方 API。
4. **客户端替换点**：`team_lock` 改为可配置 base URL（同一 JWT）；`team_members`/`team_activity` 指向 `/v1/team/*`；`team_roles` 从本地 JWT claims 推导；`sync/engine.rs` 的团队前缀从本地身份读取。
5. **活动流隐私**：沿用现有原则——E2E 加密团队只上报 id；活动保留期与导出本地可配。
6. **并发**：锁已是租约式；成员/活动写入用单写 SQLite 或 S3 条件写（donut-sync 现有 S3 后端 + 内存 store 双形态，需选持久形态：建议服务端 SQLite 元数据 + S3 对象）。

### 5.4 代码缺口（file:line）

| 缺口 | 位置 |
| --- | --- |
| 团队成员云端点 | `team_members.rs:61-65` |
| 锁云端点/付费门 | `team_lock.rs:101,364,400,543-550` |
| 活动流云端点 | `team_activity.rs:124` |
| 角色来源 `CloudUser` | `team_roles.rs:148-205`；`cloud_auth.rs` `CloudUser` |
| 团队命名空间/席位判定 | `sync/engine.rs:845-865` 附近 |
| donut-sync 外部身份回源 | `donut-sync/src/accounts.rs:1-21,14-21` |
| donut-sync 本地身份模式 | 仅 `SYNC_TOKEN` 静态；**无多用户账号/邀请/成员表** |
| 团队活动服务端路由 | **不存在**（需新增） |

### 5.5 里程碑

- **T1（S–M）**：donut-sync 本地账号 + JWT + JWKS + 团队/成员/邀请表；客户端可配置 base URL。
- **T2（S）**：`/v1/team/activity` + 活动查看；锁客户端切自建端点。
- **T3（S–M）**：角色/groups 权限全链路 + 团队命名空间切换 + OIDC。
- **T4（S）**：管理 UI（成员/邀请/角色/活动），i18n。

### 5.6 实现状态（W6.1/W6.2）

W6.1/W6.2 已在 `donut-sync` 落地，以下为实际口径（与上文早期设计稿有差异处以本节为准）：

- **存储**：不引入 SQLite；单团队记录以 S3 对象存于 `_team/` 下（条件写 `If-Match`/`If-None-Match`，冲突重试后报 `409 TEAM_CONFLICT`）。`SYNC_AT_REST_KEY` 开启时同样密封。团队/角色/groups **不写入 JWT claims**，每次请求按存储中的成员记录解析（token 的 `sid`/`tv` 用于会话与 token 版本失效）。
- **本地身份**：`SYNC_AUTH_MODE=local`；密码 argon2id；access JWT 为 RS256（`kid` 为 RFC 7638 thumbprint，`GET /v1/auth/jwks` 公布），默认 access 900s / refresh 30 天（`SYNC_ACCESS_TTL_SECS`/`SYNC_REFRESH_TTL_DAYS`/`SYNC_AUTH_CACHE_SECS`），refresh `rt_` 轮换、30s grace、重放吊销；签名密钥 `SYNC_JWT_PRIVATE_KEY(_PATH)`，旧公钥 `SYNC_JWT_PREVIOUS_KEYS`（仅内联 PEM）。首个 owner 由 `POST /v1/auth/bootstrap`（非回环需 `SYNC_BOOTSTRAP_TOKEN`）或宿主机 CLI `donut-sync create-owner` 创建。登录/引导失败按**对端 IP**（不信任 `X-Forwarded-For`/`X-Real-IP`/`Forwarded` 等转发头）与邮箱双维度限流（每 IP+邮箱 10 次、每邮箱 30 次；bootstrap 每 IP 10 次）；`SYNC_BOOTSTRAP_TOKEN` 启动时拒绝已知默认值或长度 <24 的弱值。refresh 在 30s grace 内重试时返回**同一个**轮换后的新 token（不会二次轮换使首个新 token 失效）；logout/改密/移除成员会清除旧 refresh 索引与 grace 记录，后台每 24h 清理已吊销/过期会话及其 refresh 索引。
- **端点**（逐方法）：`POST /v1/auth/bootstrap`、`POST /v1/auth/register`、`POST /v1/auth/login`、`POST /v1/auth/refresh`、`POST /v1/auth/logout`、`POST /v1/auth/password`、`GET /v1/auth/me`、`GET /v1/auth/jwks`；`GET/PATCH /v1/team/info`、`GET /v1/team/members`、`PUT /v1/team/members/{id}/access`、`PATCH /v1/team/members/{id}/role`、`DELETE /v1/team/members/{id}`、`GET/POST /v1/team/invites`、`DELETE /v1/team/invites/{id}`；`GET/POST /v1/team/activity`、`GET /v1/team/activity.csv`；`GET /v1/locks`（活跃租约列表，含 `profileId/lockedBy/lockedByEmail/lockedAt/expiresAt/userId/email/deviceId/deviceName`）；`/readyz` 增 `"mode":"local"`。既有 `/v1/objects/*`、`/v1/locks/*`、`/v1/objects/subscribe` 接受本地 access token。
- **活动流**：对象键 `_team/activity/{teamId}/{inv(seq):013}-{uuid8}.json`（升序列举即最新在前；`seq` 为毫秒，单调递增）；查询参数 `cursor/limit/action/actorUserId/targetType/since`，默认 `limit=50`、上限 200；`POST` 任何成员可上报（≤50 条，`actor` 强制为调用者，`source=client`）；客户端上报的 `targetType` 白名单只有 `profile`/`proxy`/`group`/`vpn`/`extension`/`template`/`status`（且 action 前缀须与 targetType 一致），`member`/`invitation` 等敏感类型被拒绝（`400 TEAM_ACTIVITY_INVALID`，只允许服务端产生）。`GET`/CSV 仅 owner/admin（否则 `403 TEAM_ACTIVITY_FORBIDDEN`），非法查询/上报 `400 TEAM_ACTIVITY_INVALID`；CSV 忽略分页参数，并对以 `= + - @ \t \r` 开头的字段加 `'` 前缀防公式注入。服务端事件（`actor.kind="service"`、`source="server"`，客户端对服务端事件隐藏 via 行）：`member.join`、`member.login`、`member.invite`、`invitation.cancel`、`member.role_change`（`detail={"from":"<old>","to":"<new>"}`）、`member.access_change`（`detail={"groups":"all"|<number>}`）、`member.remove`。清理：`SYNC_ACTIVITY_RETENTION_DAYS` 取 `1..=36500`（0 表示关闭；超界/非法值启动时报错），服务启动后立即删除一次早于该天数的批次并每 24h 重复（错误仅记日志不退出进程）；`donut-sync prune-activity --days N` 同样只接受 `1..=36500`（`--days 0` 或溢出的超大值直接非零退出）；内部计算 cutoff 使用饱和运算，超大天数不会误删全部数据。
- **兼容与不变量**：local 模式拒绝与 `SYNC_TOKEN`/`SYNC_JWT_PUBLIC_KEY`/`BACKEND_INTERNAL_URL`/`BACKEND_INTERNAL_KEY`/`DONUT_API_URL` 混配，不构造 Backend/DonutAccounts，不调用官方 API。其他错误码：`TEAM_ROLE_READ_ONLY`(403，只读角色写操作)、`TEAM_MEMBER_NOT_FOUND`(404)、`ALREADY_BOOTSTRAPPED`(409)、`INVITE_INVALID`(400)。
- **已知事项**：Windows 本机 rclone 1.76.1 在 `--vfs-cache-mode writes` 下对既有对象的条件覆盖 PUT（`If-Match`）会确定性留下 0 字节对象；Windows 本地跑测试/验证需 `--vfs-cache-mode off`（`scripts/rclone.mjs` 在 win32 已用 `off`）。`docker-compose.yml`（Linux）保持 `writes`，未复现。
- **未做/顺延范围**：OIDC（M3 可选）；`/v1/auth/sessions` 会话列表未实现；本地锁列表 UI、邀请管理 UI、账号改密 UI 已在 W7.C5（#54）随客户端补齐（服务端端点早先已具备）；活动保留期已由内置定时（`SYNC_ACTIVITY_RETENTION_DAYS`）覆盖，手动 `prune-activity` 保留。
- **W7.7 修复（#58）**：`GET /v1/locks` 无组限制时可解析 `teams/{t}/profiles/{id}/lease.json` 形式的嵌套租约 `profileId`；调用者带 `group_ids` 限制时按资料元数据 `group-id` 过滤（不在组内/无组/元数据缺失的锁不返回）。`remove_member` 在删除成员并吊销会话后释放该邮箱的 `EmailIndex`（账号记录保留用于审计），使被移除者可以重新被邀请注册（旧账号不能再登录，返回 `401 AUTH_INVALID_CREDENTIALS`）；`create_invite` 拒绝已存在账号（`409 EMAIL_TAKEN`）与同邮箱未过期待处理邀请（`409 TEAM_CONFLICT`）；`register` 在 `start_session` 失败时回滚已写入的用户/邮箱/成员记录并清除邀请的 `acceptedAt/acceptedBy`。`put_raw` 在瞬态 Transport 错误后若对象实际已落盘，重试/末次尝试均可确认成功，不再把已成功的创建报成伪 412/500。
- **rclone 条件创建偶发 500 归因（#48）**：Windows 本机 rclone 1.76.1（`--vfs-cache-mode off`）在多桶高并发下对新建目录内的 `If-None-Match: *` 创建偶发返回 `500 InternalError`（rclone 日志 `Dir.Rename error: file does not exist`），实测该次写入未落盘、立即重试可成功；普通 PUT 与 `If-Match` 覆盖压测未复现。归因后在 `local_team::put_raw` 仅对 `If-None-Match: *` 且响应恰为 `status=500, code=InternalError, message="Internal Error"` 做最多 3 次尝试（20/40ms 间隔）；其他 500、其他错误以及重试耗尽后的该错误仍原样返回 500，不改变冲突/协议语义。复测：10 桶 × 6 并发条件创建 × 60 轮（3600 次写）0 失败，`bootstrap_is_one_time_and_exposes_jwks` 复跑通过。
- **P3-1 并发伪 412 归因（#53）**：W6 独立验证首轮的 `locks_and_subscriptions_accept_local_tokens` 在 `bootstrap` 处收到 `409 EMAIL_TAKEN`；失败现场 bucket `it-local-locks-4e06eb3d` 为空（无 `_team/` 对象），证明是 Windows rclone 1.76.1 对不存在键的 `If-None-Match: *` 创建偶发返回 `412 precondition`（`bootstrap_owner` 清理 user 记录后按冲突报 EMAIL_TAKEN），并非测试共享 bucket/邮箱。修复：`local_team::put_raw` 对 `If-None-Match: *` 的 412 先 `GET` 核实——对象不存在（NotFound）则有限重试（`CREATE_ATTEMPTS=3`）；存在且字节与本次写入相同（前次瞬态 500 实际已落盘）视为成功；存在不同内容或 GET 其他错误仍返回真实 412 冲突，不改变 `EMAIL_TAKEN`/`ALREADY_BOOTSTRAPPED` 语义。单测覆盖伪 412 重试、不同内容冲突、瞬态 500 已落盘、持久 500 有界耗尽；`local_auth` 多轮重跑通过。**#58 补充**：`put_raw` 对 `StoreError::Transport` 也纳入重试；412 分支不再受 attempt 上限守卫——先核实 `after_transient && 已落盘且字节一致 → Ok(())`，对象不存在且仍有尝试次数才重试；末次尝试的已落盘对象同样确认成功，未落盘才返回真实 412。

---

## 6. 共享身份、配置与数据层

### 6.1 建议的服务拓扑

| 组件 | 形态 | 依赖 | 说明 |
| --- | --- | --- | --- |
| `donut-sync`（扩展） | 现有 crate + 新模块 | S3/MinIO、SQLite（元数据） | 同步、团队身份、锁、活动 |
| `fpbox-relay`（新 crate） | 独立 bin/容器 | donut-sync 的 JWT 公钥/JWKS | 远程会话控制面 + CDP relay |
| `fpbox-hostd`（新 crate） | 用户机器/VM 上的 bin | 出站 WSS；`donut-proxy` sidecar | 远程/散点执行宿主（见 `src-tauri/Cargo.toml:25-27` 的 `donut-proxy` bin） |
| `fpbox-agentd`（新 crate，可选） | 桌面附带或独立守护 | SQLite | Agent/CookieBot 定时任务（关窗也跑） |
| LLM Provider | 外部（Ollama/vLLM/任意 OpenAI 兼容） | — | 仅客户端配置，不打包模型 |

### 6.2 配置落点（AppSettings，`settings_manager.rs:267+`）

新增/复用（均需兼容旧安装）：

```
services_mode: "official" | "selfhosted" | "local"   // 新
services_api_url: Option<String>                      // 替代 CLOUD_API_URL
services_sync_server_url: Option<String>              // 已有 sync_server_url
services_relay_url: Option<String>                    // 新
services_auth_url: Option<String>                     // 新（=donut-sync/identity）
agent_llm_base_url / agent_llm_model / agent_llm_api_key(钥匙串)   // 新
selfhosted_token 等沿用现有 SYNC_TOKEN 存储（钥匙串）
community_mode: bool                                   // 已有
```

要求：`services_mode == "selfhosted"` 时，客户端**统一出站守卫**拒绝 `*.donutbrowser.com`（单元测试 + 运行期断言；审计清单见附录 A）。

### 6.3 数据与隐私

- 元数据：SQLite（单文件，WAL），放 `app_dirs::data_dir()` 下的服务子目录。
- 大对象：S3/MinIO（donut-sync 现有模型）；E2E 密封沿用 `sync/encryption.rs`、`donut-sync/src/sealer.rs`。
- 日志：默认本地；远程会话与 Agent 的 prompt/页面内容不得进日志（现有 `log_redaction.rs` 规则继续适用）。
- 删除/导出：每类能力提供"清空本地数据"与"删除服务端数据"两条路径。

---

## 7. 部署形态

### 7.1 A — 单机本机（默认，零部署）

- 桌面内 in-process 运行 Agent/CookieBot 服务；LLM 指向本机 Ollama。
- 远程会话不可用（本质跨机）或仅"本机 host + 本机 controller"调试形态。
- 全部绑定 `127.0.0.1`，随机端口 + 本地 token。

### 7.2 B — 用户自托管 docker-compose（推荐团队/远程）

```yaml
services:
  minio:        # S3 兼容存储（donut-sync 已有 compose 模式）
  donut-sync:   # 同步 + 团队身份/锁/活动（扩展镜像）
  fpbox-relay:  # 远程控制面 + CDP relay
  caddy:        # TLS 反代（自动证书；WS 升级透传）
  # coturn:     # 可选，WebRTC 路径
```

- 环境变量沿用 donut-sync 现有命名（`SYNC_TOKEN`/`S3_*`/`SYNC_AT_REST_KEY`/`PORT`/`SYNC_PUBLIC_URL`），新增 `FPBOX_*`（`FPBOX_PUBLIC_URL`、`FPBOX_JWT_*`、`FPBOX_RELAY_*`）。
- 升级：镜像 tag 固定 + 数据卷迁移脚本；donut-sync 已有 `migrate-at-rest`/`verify-at-rest` 先例。

### 7.3 C — 局域网/VPS

- 必须 TLS（Caddy/Traefik），
- host agent 出站 WSS；relay 不要求入站以外的端口（仅 443）。
- 时钟同步（JWT/租约依赖）；给出 NTP 要求。

| 组件 | 默认端口 | 入站暴露 | 备注 |
| --- | --- | --- | --- |
| donut-sync | 3000(示例) | 仅反代 443 | 既有 `PORT` |
| fpbox-relay | 8080 | 仅反代 443 | WS 升级 |
| minio | 9000 | 否（内网） | 或外部 S3 |
| host agent | — | 无 | 纯出站 |

---

## 8. 安全边界与威胁模型

### 8.1 硬边界

1. 自托管模式**不调用任何 Donut 官方服务**（附录 A 全部替换）；官方登录/官方同步只作为显式可选模式保留。
2. 服务默认 loopback；非 loopback 必须 TLS + 显式配置 + 启动横幅警告。
3. token/密钥不进 URL、不落明文 JSON（钥匙串/环境变量/文件权限 0600）。
4. host agent 纯出站，relay 不持有 profile 明文（资料走 donut-sync 的 E2E 通道）。
5. 客户端工具执行（Agent）默认最小权限：页面工具白名单、域限制、危险动作二次确认（沿用 `mcp_server` 现有 capability 思路）。

### 8.2 威胁与缓解

| 威胁 | 缓解 |
| --- | --- |
| 恶意 relay 窃听 CDP/资料 | 用户自建 + TLS；E2E 密封；relay 只转发不落盘 |
| 被盗 host 设备 token | 设备级吊销、短期会话 token、绑定平台/容量、审计日志 |
| 局域网中间人 | 强制 TLS；JWT 签名校验；不允许 http 明文（loopback 例外） |
| LLM 提示注入驱动危险工具 | 工具白名单/域白名单/确认闸；run 级预算与超时 |
| 两写损坏 profile | 锁租约（`sync/lease.rs`、`/v1/locks`）+ 快照回滚 |
| 服务端漏洞泄露团队数据 | 最小数据面（S3 前缀隔离 + 服务端仅元数据）、at-rest 加密选项 |

### 8.3 AGPL 义务

新增 `fpbox-relay`/`fpbox-hostd`/donut-sync 扩展均随主仓以 AGPL-3.0 发布；Docker 镜像发布时同时提供对应源码 tag；不得加入与 AGPL 冲突的额外限制。

---

## 9. 不可行点与硬依赖（必须如实告知用户）

1. **Wayfern 引擎不可替代**：`Wayfern.agent*` CDP 域与 `WAYFERN_TOKEN` 校验（`wayfern_manager.rs:922-923,1307,2841`）是闭源浏览器内实现。本地 Agent 只能自建控制循环；**跨 OS 指纹**能力依赖官方 token，不在本设计内。
2. **官方 fleet/VM 供应闭源**：仓库内没有远程主机镜像/供应器；自托管必须由用户提供机器并运行 `fpbox-hostd`。
3. **官方身份不可伪造**：donut-sync 的 `Account/Cloud` 模式反向依赖 Donut API（`donut-sync/src/accounts.rs`）；独立模式需要本地身份体系（§5），不能"离线验证官方 token"。
4. **聊天密封云路由是私有协议**：`agent_chat_sync` 的 `/api/agent/chat-*`（`agent_tasks/chat_sync/remote.rs:122-249`）服务端不在本仓；自托管需定义自己的存储端点（客户端 crypto 层可复用）。
5. **官方计费/credits/webhook 签名**：无开源实现；本地用预算/配额配置替代，Webhook 仅用户自建 URL。
6. **远程会话的出口限制不放松**：`127.0.0.1` 代理在远端一律不可达（`remote_exit.rs`），这是安全设计而非缺陷；自托管 host 需自带公网出口。

---

## 10. 里程碑与风险

| 波次 | 内容 | 依赖 | 工作量 |
| --- | --- | --- | --- |
| W1 | 共享配置层 + endpoint 可配置化 + 出站守卫（任务 #7） | — | S |
| W2 | donut-sync 本地身份/团队（§5 T1–T2） | W1 | M |
| W3 | Cookie Bot 本地化（§4 C1–C2） | W1 | M |
| W4 | Agent 本地运行时（§2 A1–A2） | W1 | L |
| W5 | 远程会话 relay + hostd（§3 R1–R2） | W2 | L |
| W6 | Agent 守护进程/同步化（§2 A3–A4） | W4 | M |
| W7 | 自托管 fleet/WebRTC（§3 R4、§4 C3） | W5 | M（可选） |

**主要风险**：

- 协议漂移：客户端契约（`cdp-relay/1`、SSE 词汇、CBOR/JSON 帧）必须写进服务端集成测试；建议服务端仓库内维护契约测试向量（复用 `remote_session.rs:1731-1845` 的帧样本）。
- 两写损坏：任何"远端/守护进程跑同一 profile"的场景都必须接锁；缺锁不接受上线。
- LLM 工具安全：Agent 本地化后，模型可触达的工具面变大；需要与 `mcp_server` 相同的能力门（或更严）。
- Wayfern 依赖：若用户没有 Wayfern token，本地 Agent/CookieBot 只能跑 Chromium/Chrome 通道，指纹相关站点行为会不同——需在 UI 明示。
- 维护成本：新增 3 个服务端 crate 会扩大 CI/发布矩阵；建议先合并进 donut-sync（身份）并保持 relay/hostd 为单 bin。

---

## 11. 打包与发布影响

1. **仓库结构**：当前根目录不是 Cargo workspace（`src-tauri/Cargo.toml` 与 `donut-sync/Cargo.toml` 独立）。新增服务端 crate 建议放在 `donut-sync/`（身份/团队）与顶层 `services/relay`、`services/hostd`（各自 Cargo.lock 或统一 workspace——二选一，需一次性决策）。
2. **桌面安装包**：`fpbox-agentd` 若随桌面分发，作为 Tauri sidecar 会增加安装包体积（估 5–15 MB/个）；也可只在"守护模式"由用户单独安装。
3. **Docker**：donut-sync 已有 `Dockerfile`/`docker-compose.yml`；relay 追加同风格镜像与 compose；发布流程需与主仓 AGPL 源码 tag 对齐。
4. **CI**：新增 crate 必须进 `cargo clippy/test` 矩阵；Windows 构建默认不含服务端 crate（避免 MSVC/交叉编译负担），服务端在 Linux CI 构建。
5. **客户端**：enable 自托管相关 i18n（`src/i18n/locales/*` 全语言）；feature flag 默认关闭（`services_mode` 默认 `official` 保持现状），社区模式下默认 `local` 可用。
6. **版本/更新**：服务端镜像版本与应用版本解耦；协议变更需版本协商（`cdp-relay/1` 已预留 `protocol` 字段的升级拒绝路径，`remote_session.rs:595-615`）。

---

## 附录 A：官方端点替换清单（审计产物）

| # | 常量/路径 | 位置 | 替换方式 |
| --- | --- | --- | --- |
| 1 | `CLOUD_API_URL` | `src-tauri/src/cloud_auth.rs:16` | `services_api_url` |
| 2 | `CLOUD_SYNC_URL` | `src-tauri/src/cloud_auth.rs:17` | `services_sync_server_url` / 现有 `sync_server_url` |
| 3 | `/api/agent/*`（token/routines/fires/runs/credits/playbooks） | `agent_tasks/cloud.rs:228,400,414,429-592` | 本地 Agent 服务或自建 API |
| 4 | `/api/agent/chat-*`（密封聊天） | `agent_tasks/chat_sync/remote.rs:122-249` | donut-sync 新路由 |
| 5 | `/api/remote-sessions*`（CRUD/CDP/events） | `remote_session.rs:288,376,476,568,1202` | fpbox-relay |
| 6 | `/api/cookie-bot/*` | `cookie_bot.rs:849-1478` | 本地 CookieBotService |
| 7 | `/api/profile-locks*` | `team_lock.rs:101,364,400` | donut-sync `/v1/locks` |
| 8 | `/api/teams/{id}/members*` | `team_members.rs:61-65` | donut-sync `/v1/team/members` |
| 9 | `/api/teams/activity` | `team_activity.rs:124` | donut-sync `/v1/team/activity` |
| 10 | `wss://api.donutbrowser.com/api/mcp-bridge` | `mcp_remote.rs:6,70` | 自建 relay（可选） |
| 11 | `DEFAULT_DONUT_API_URL` | `donut-sync/src/accounts.rs:14` | 本地身份模式不启用 Account 回源 |
| 12 | `WAYFERN_TOKEN`（官方浏览器校验） | `wayfern_manager.rs:1307` | **不可替换**；仅用户自有 token 或改用 Chromium 通道 |

## 附录 B：门控消费点（客户端接线需同步替换）

| 位置 | 当前语义 |
| --- | --- |
| `cloud_auth.rs:1455-1632` | `entitlements()` 与 `can_use_*` 系列（cookie_bot/remote/team/cloud_backup/rate limit） |
| `agent_tasks/mod.rs:221-233` | `agent` entitlement → `AGENT_NOT_ENTITLED` |
| `remote_session.rs:1342,1358-1383` | 需登录 + 需云同步（`REMOTE_REQUIRES_CLOUD_SYNC`） |
| `cookie_bot.rs:639` | 需云同步（`COOKIE_BOT_REQUIRES_CLOUD_SYNC`） |
| `team_lock.rs:543-550` | 登录 + 付费订阅才启用团队锁 |
| `api_server.rs:1502`、`mcp_server.rs:4883` | 本地自动化限流（社区模式已有 `community` 身份，`cloud_auth.rs:1596-1602`） |
| `sync/engine.rs:755-756` | 云备份计划提示 |

## 附录 C：可直接复用的组件索引

| 组件 | 位置 | 用途 |
| --- | --- | --- |
| CDP 连接/重连/relay 拨号 | `cdp_target.rs`（`:1295-1430`） | 远程 relay 客户端、Agent 工具执行 |
| 浏览器启动/进程管理 | `browser_runner.rs`、`wayfern_manager.rs` | hostd / CookieBot runner |
| 人类化输入 | `human_typing.rs`、`human_hold.rs` | CookieBot/Agent 行为 |
| cookie 管线 | `cookie_manager.rs`、`cookie_paste.rs`、`cookie_health.rs` | CookieBot 持久化/校验 |
| 本地 REST 自动化 | `api_server.rs` + `automation_rate_limiter.rs` | CookieBot/Agent 的本地控制面 |
| MCP 工具引擎 | `mcp_server.rs`、`mcp_toolsets.rs` | Agent 工具执行 |
| 同步对象/传输/SSE/锁 | `src-tauri/src/sync/*` + `donut-sync/src/*` | 资料交接、团队数据 |
| E2E 密封 | `sync/encryption.rs`、`donut-sync/src/sealer.rs` | 聊天/资料隐私 |
| JWT/身份骨架 | `donut-sync/src/jwt.rs`、`auth.rs`、`accounts.rs` | 团队身份 |
| SSE 帧解析（客户端侧） | `remote_session.rs:908-1002` | 契约测试样本 |

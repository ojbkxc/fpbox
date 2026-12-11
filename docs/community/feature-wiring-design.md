# feature-wiring-design.md — 四类能力的客户端接线与门控替换设计

日期：2026-12-12
基线：`community` 分支（上游 DonutBrowser v0.37.3 `d1ec586f` + 社区化改造 `a55575b1`/`7eed0d2e`）
范围：**只读审计 + 客户端接线设计**。本文件是本任务唯一新增文件，不改变任何既有代码。
配套：服务端/基础设施设计见 [`selfhosted-services-design.md`](./selfhosted-services-design.md)（下称"基础设施设计"）。
非目标：跨 OS 指纹（单独立项）；不伪造、不绕过任何 Donut 官方云鉴权。

工作量分级（沿用基础设施设计）：**S** ≤2 人周 · **M** 3–6 人周 · **L** ≥7 人周。

---

## 0. 结论摘要

| 能力 | 现有门控代表点 | 替换方案（客户端侧） | 客户端工作量 | 服务端依赖 |
| --- | --- | --- | --- | --- |
| Agent 任务 + 云定时 | `entitlements.agent` → `AGENT_NOT_ENTITLED`；routines/fires/credits/playbooks/chat-sync 全在 `/api/agent/*` | 本地 Agent 运行时（LLM 循环 + 复用 `mcp_server` 工具集）+ 本地 routine/调度库；官方 `entitlements` 保持不动，另立本地能力开关与健康检查 | **L** | 无（聊天/记忆跨端可选 donut-sync，见基础设施设计 A3） |
| 远程控制（官方云驱动本机） | 登录 + `remoteControl` + `/api/mcp/status` + `wss://…/api/mcp-bridge` | 自建 relay 实现 `donut-mcp-bridge/1` + `/api/mcp`；客户端把 bridge URL/token 改为可配置 | **M** | `fpbox-relay`（基础设施设计 R4） |
| 远程交互会话（云主机跑资料） | `remoteInteractive` + `/api/remote-sessions*` + `cdp-relay/1` | 自建 control plane + `fpbox-hostd`；客户端保留现有状态机/SSE/CDP 契约，仅换 base URL 与 token 来源 | **L**（客户端 M + hostd/relay L） | `fpbox-relay` + `fpbox-hostd`（R1–R2） |
| Cookie Bot（夜间养号） | `cookieBot` + `/api/cookie-bot/*`，行为与调度全在官方云主机 | 本地调度 + 本地浏览器自动化宿主（复用 `browser_runner`、`human_*`、`cookie_*`）；同一命令面换数据源 | **M** | 无（自托管 fleet 可选 hostd，C3） |
| 团队协作 | `teamCollaboration` + `CloudUser.team_*` + `/api/profile-locks`、`/api/teams/*` | 自托管身份（donut-sync 扩展）+ `/v1/team/*`；锁复用 `/v1/locks`；客户端按身份源抽象 | **M** | donut-sync 本地身份/团队（T1–T2） |

**核心立场**：四类能力**不进入** `Entitlements` 的 14 字段契约；社区集（`community_entitlements()` / `COMMUNITY`）保持现状（四类涉及的 6 个字段 `cookieBot`/`remoteInteractive`/`remoteControl`/`teamCollaboration`/`scheduledAutomation`/`agent` 均为 false）。新增的是**独立的本地能力层**（开关 + 健康状态），与官方 entitlement 做 OR 组合；错误码与新 i18n 全部独立，避免"伪造官方能力"。

---

## 1. 与现有 community_mode 单一解析入口的共存

### 1.1 两层解析，互不覆盖

```
Layer 1（官方能力，保持现状）：
  CloudAuthManager::entitlements() → resolve_entitlements(server, community_mode)
    登录：服务端 Entitlements 原样
    未登录 + community_mode：community_entitlements()（browserAutomation/requestsPerHour 等）
    未登录 + 非 community：None（上游行为）

Layer 2（本地能力，本设计新增）：
  LocalCapabilities（独立类型/命令/事件/设置）
    仅当 community_mode == true 且 官方未登录 时生效
    每个能力三态：off / ready / needs_setup / degraded / unreachable
```

- `resolve_entitlements()`（`cloud_auth.rs:319-324`）**一字不改**；`community_entitlements()`（`cloud_auth.rs:271-292`）**不新增字段、不置 true**（四类相关的 6 个布尔字段保持 false）。
- 本地能力不写进 `Entitlements`，也不写进 `CloudUser`；前端不把本地能力塞进 `getEntitlements()`。
- 门控组合只发生在**消费点**：
  `可用 = 官方判定(entitlements, user) || 本地能力就绪(localCaps.<name>)`。
  后端等价：`ensure_available()` 分支先看官方，再看本地；两条路的错误码不同。
- **优先级**：
  1. 官方已登录 → 官方服务端结果始终优先，本地能力层关闭（与现有"登录态禁止写自托管配置"的 `SELF_HOSTED_REQUIRES_LOGOUT` 边界一致）。
  2. `community_mode == false` → 本地能力层整体关闭（逐字节等价上游，包括 `services_mode` 被忽略）。
  3. `community_mode == true` 且未登录 → 社区集 + 本地能力层可用；`services_mode` 决定本地服务位置（`local` / `selfhosted`）。

### 1.2 状态机（单能力）

```
off ──启用开关──▶ needs_setup ──配置完整──▶ (健康检查) ──▶ ready
                        ▲                                   │
                        └────────── 配置被清除 ◀────────────┤
                                                            ▼
                                     degraded(code, detail) / unreachable
```

- `needs_setup` 携带缺失项（如 `["agentLlmBaseUrl","agentLlmModel"]`），UI 直接列出待办。
- `degraded`/`unreachable` 只影响该能力，不阻塞其他能力与应用启动。
- 健康检查全部异步、可缓存；UI 首帧显示 `checking`，绝不因网络检查卡住渲染。

### 1.3 单能力开关默认值（保守）

| 开关 | 默认 | 说明 |
| --- | --- | --- |
| `community_services.cookie_bot_local` | `false` | 用户显式开启后，本地 Cookie Bot 才参与 OR 组合 |
| `community_services.agent_local` | `false` | 需先配置 LLM endpoint |
| `community_services.scheduler_local` | `false` | 本地 routine/recipe 调度 |
| `community_services.remote_control_local` | `false` | 需配置 relay URL 与本地 key |
| `community_services.remote_session_local` | `false` | 需 relay + 至少一个已注册 host |
| `community_services.team_local` | `false` | 需本地身份登录（donut-sync） |

默认全关 = 社区模式行为与 `a55575b1` 完全一致；不会因为升级悄悄改变界面上"Cloud/云端"语义。

---

## 2. 共享接线层 W0（所有能力的共同前置，S）

### 2.1 设置模型（`settings_manager.rs:267+`）

新增嵌套结构体（`#[serde(default)]`，所有字段都有默认值，旧 settings 文件无此键可读）：

```rust
#[derive(Debug, Serialize, Deserialize, Clone, Default, PartialEq)]
#[serde(default)]
pub struct CommunityServices {
  pub mode: ServiceMode,                    // official(默认)|selfhosted|local
  pub api_url: Option<String>,              // 替代 CLOUD_API_URL 的本地/自托管 API
  pub relay_url: Option<String>,            // 远程控制/会话 relay（https/wss 同源）
  pub auth_url: Option<String>,             // 本地身份（donut-sync 扩展）
  pub sync_server_url: Option<String>,      // 已有 sync_server_url 的镜像（复用也可）
  pub cookie_bot_local: bool,
  pub agent_local: bool,
  pub scheduler_local: bool,
  pub remote_control_local: bool,
  pub remote_session_local: bool,
  pub team_local: bool,
  pub agent_llm_base_url: Option<String>,   // OpenAI 兼容
  pub agent_llm_model: Option<String>,
}
```

- `agent_llm_api_key`、relay key 等秘密**不进 settings JSON**：走现有 vault/钥匙串模式（参照 `mcp_remote_key` 的"读时下发、写时丢弃"处理，`settings_manager.rs:754-766, 1016-1027`）。
- **硬规则（已踩过的坑）**：`save_app_settings` 接收前端回传的**整个** `AppSettings`（`use-autosaved-settings.ts:81-93`），前端 TS 接口（`use-autosaved-settings.ts:12-34`）没声明的字段会在每次保存时被反序列化为默认值——即"保存一次设置就清掉新开关"。**任何新字段必须同时加进前端 `AppSettings` 接口并原样回传**（`community_mode` 就是为此加在 `:19-20`）。验收必须包含"改无关设置后新字段仍在"的回归用例。

### 2.2 端点提供者（新模块 `src-tauri/src/service_endpoints.rs`）

```rust
pub enum ServiceMode { Official, SelfHosted, Local }
pub struct ServiceEndpoints { api: String, relay: Option<String>, auth: Option<String> }
pub fn current() -> ServiceEndpoints // 进程内缓存，settings 变更时 refresh
pub fn api() -> String               // 官方默认 https://api.donutbrowser.com
```

- 首批迁移点（只迁四类能力与相关桥，官方登录/更新保持原状，见基础设施设计 §1.2/附录 A）：
  `agent_tasks/cloud.rs:228`、`agent_tasks/chat_sync/remote.rs:122`、`remote_session.rs:288,376,476,490,568,1202`、`cookie_bot.rs:849,1494`、`team_lock.rs:101,364,400`、`team_activity.rs:124,318`、`team_members.rs:63`、`mcp_remote.rs:574-578`、`mcp_integrations.rs:44-46`、`agent_schedules.rs:21`、`recipes.rs:83,182`。
- `ServiceMode::Official`（默认）下 `api()` 返回原常量，行为零变化。
- 未配置 `services_api_url` 而 `services_mode != official` → 对应本地能力 `needs_setup`，不回退官方（防"静默上云"）。

### 2.3 出站守卫（`service_endpoints.rs` 内）

- `services_mode != official` 时，统一发送层拒绝 `*.donutbrowser.com` 与 `download.wayfern.com`（Wayfern 自身可选 token 除外，见基础设施设计 §9）。
- 守卫放在共享的 `cloud_api::call`、`reqwest` 客户端构造点与 `mcp_remote` dial 前；用单测 + 运行期断言双保险。
- 目标：社区/自托管模式下，四类能力**不可能**意外打到官方云（审计价值与隐私承诺）。

### 2.4 LocalCapabilities（新模块 `src-tauri/src/local_capabilities.rs`）

```rust
#[derive(Serialize, Clone, PartialEq)]
#[serde(rename_all = "camelCase", tag = "state")]
pub enum CapabilityState {
  Off,
  Ready { detail: Option<String> },
  NeedsSetup { missing: Vec<String> },
  Degraded { code: String, detail: String },
  Unreachable { detail: String },
}
pub struct LocalCapabilities {
  pub mode: ServiceMode,
  pub cookie_bot: CapabilityState,
  pub agent: CapabilityState,
  pub scheduler: CapabilityState,
  pub remote_control: CapabilityState,
  pub remote_session: CapabilityState,
  pub team: CapabilityState,
  pub checked_at: u64,
}
```

- 命令：`get_local_capabilities`（返回缓存快照，即时）与 `check_local_capabilities`（强制刷新，设置页"测试"按钮）。
- 事件：`local-capabilities-changed`（状态迁移时广播）。
- 健康检查（后台 ticker，间隔 30–60s；无配置的能力直接 `off`，不做网络）：

| 能力 | ready 判据 |
| --- | --- |
| cookie_bot | 开关开 && 本地 store 可写 && runner 可用（浏览器二进制/启动链路自检） |
| agent | 开关开 && LLM base/model 已配 && `GET {base}/models`（或兼容探测）2s 内可达 |
| scheduler | 开关开 && store 可写 && 调度线程存活 |
| remote_control | 开关开 && relay 已配 && 最近一次 bridge 握手状态为 connected |
| remote_session | 开关开 && relay `/health` 200 && 至少 1 个 host 已注册（否则 `degraded("no host")`） |
| team | 开关开 && auth_url 已配 && JWKS 可拉 && 本地身份已登录 |

### 2.5 前端接线层

| 文件 | 改动 |
| --- | --- |
| 新 `src/lib/local-capabilities.ts` | 类型镜像（与 Rust 同形）、模块级 store、`setLocalCapabilities()`、`localCapability(name)`、`localReady(name)` |
| 新 `src/hooks/use-local-capabilities.ts` | 挂载时 `invoke("get_local_capabilities")` + 订阅事件；暴露 `{ caps, refresh }` |
| 新 `src/components/ui/local-badge.tsx` | "Local/本地" 徽标（与 `ProBadge` 的社区 "Cloud/云端" 语义区分；本地能力就绪时显示） |
| 新 `src/components/local-setup-notice.tsx` | 按能力显示 `needs_setup` 缺失项 + 去设置页的 CTA；沿用 `CommunityNotice` 的排版 |
| `src/components/community-notice.tsx` | 增加可选 `capability` 属性：社区提示句 + 本地能力状态行（ready/degraded 原因），不改变现有默认渲染 |
| 新 `src/components/settings/community-services.tsx` | 设置页新分区：模式（official/selfhosted/local）、endpoint 输入、各能力开关、连接测试、健康状态 |
| `src/components/settings-dialog.tsx` | 注册新分区（仅 `community_mode` 时可见；`mode=official` 时折叠说明） |
| `src/components/settings/use-autosaved-settings.ts` | **必须**加入 `community_services` 与所有新字段的 TS 类型并回传（echo 规则） |

### 2.6 i18n（11 locale：en/de/es/fr/ja/ko/pt/ru/tr/vi/zh）

新增键（全部 11 个 locale 必须齐全，`pnpm test:i18n-parity` 门禁）：

```
community.services.title/modeOfficial/modeSelfhosted/modeLocal
community.services.apiUrl/relayUrl/authUrl/agentLlmBaseUrl/agentLlmModel
community.services.test/testOk/testFailed
community.capability.off/ready/needsSetup/degraded/unreachable
community.local.cookieBot/agent/scheduler/remoteControl/remoteSession/team   （各含 title+body）
community.local.badge
backendErrors.localCapabilityNotReady / localAgentNotReady / localCookieBotNotReady /
             localSchedulerNotReady / localRemoteControlNotReady /
             localRemoteSessionNotReady / localTeamNotReady /
             localServiceUnreachable / localLlmUnreachable / localNoHost
```

### 2.7 W0 验收点（可独立跑）

1. `mode=official` 时全部行为与 `a55575b1` 逐字节等价（含 community 集内容、既有测试全绿）。
2. 新建 settings 文件 → 默认 `official`，四类能力 `off`。
3. `mode=selfhosted` 未填 endpoint → 对应能力 `needs_setup`，不发出任何官方请求（守卫单测）。
4. 设置页保存无关开关后，`community_services` 全部字段保留（echo 回归）。
5. `get_local_capabilities` 在无网络时即时返回（不阻塞）；`check_local_capabilities` 才做网络探测。
6. i18n parity 11/11；前端 `tsrs --noEmit` 与 biome 通过。

---

## 3. 能力一：Agent 任务 + 云定时

### 3.1 前端入口与门控审计

| 消费点 | 现状 | 标注 |
| --- | --- | --- |
| `src/app/page.tsx:503-505` | `useAgentAvailability(cloudUser)` → `agent.entitled`；决定 Agent 列、首任务、收件箱、Rail 徽标 | 🎛️ 纯 UI（后端另有门控） |
| `src/app/page.tsx:1040-1056, 3245-3281, 3516-3520, 3602-3610` | 有/无 agent 两种视图、表格"问 Agent"、新聊天、首任务引导 | 🎛️ 纯 UI |
| `src/hooks/use-agent-tasks.ts:31` | `hasAgentAccess(cloudUser)`（`lib/entitlements.ts:223-226`） | 🔒 UI 门控（entitlement） |
| `src/components/agent-page.tsx:72,82,97-115,117,126-127` | 未登录 SetupPanel（含 `CommunityNotice`）、chat↔console 切换、`canSchedule`、`integrations` 开关 | 🎛️ + 🔒 |
| `src/components/agent-schedules.tsx`（整页） | 云端 schedules（`lib/schedules.ts` → `agent_schedules` 命令） | ☁️ 依赖官方云端点 |
| `src/components/connected-agents.tsx:159-161` | `automation`(browserAutomation) 与 `scheduled`(scheduledAutomation) 传给 console | 🎛️ 纯 UI |
| `src/lib/tips.ts:521` | tips 的 agent 条件 | 🎛️ 纯 UI |
| `src/components/agent-chat/*` | 仅 `agent.entitled` 时渲染 chat 工作区 | 🎛️ 纯 UI |

后端命令与 API：

| 位置 | 现状 | 标注 |
| --- | --- | --- |
| `agent_tasks/mod.rs:221-233` `ensure_entitled()` | 所有 agent 命令统一拒绝 `AGENT_NOT_ENTITLED` | 🔒 entitlement（后端） |
| `agent_tasks/mod.rs:235-244` `can_schedule()`；`:1369-1372` | 保存带 schedule 的 routine → `SCHEDULED_AUTOMATION_NOT_ENTITLED` | 🔒 entitlement |
| `agent_tasks/cloud.rs:227-229,400-598` | `/api/agent/*`：credits/token/routines/fires/runs | ☁️ 官方云端点 |
| `agent_tasks/token.rs:115-118`；`mod.rs:254-296` | 云签发短期 token；`Wayfern.agentConfigure` 下发 `apiBase+token` 给闭源引擎 | ☁️（token）+ 🟢（引擎 CDP 通路） |
| `agent_tasks/schedule.rs:102-158` | 认领到期 fire（`POST /api/agent/fires`），本机执行 | ☁️（调度权在云端） |
| `agent_tasks/integrations.rs:64-73,109-253` | `agentIntegrations` → hook/subscriptions CRUD | 🔒 + ☁️ |
| `agent_tasks/playbooks.rs:158-273` | playbooks 存云端 | ☁️ |
| `agent_tasks/chat_sync/mod.rs:180-195`；`chat_sync/remote.rs:122-255` | 密封聊天跨端同步（`/api/agent/chat-key*`, `/chats*`） | ☁️（本地 crypto/keys 层可复用） |
| `agent_tasks/host.rs:21-29` | `Wayfern.agentHostCall` 的 7 个本地 host 方法，但数据来自云 store | 🟢 分发 + ☁️ 数据 |
| `agent_schedules.rs:20-190` | 云端日历 schedules（`/api/agent/schedules`） | ☁️ |
| `recipes.rs:82-209` | 云端 recipes + replays（desktop/fleet） | ☁️ |
| `src-tauri/src/lib.rs:3822-3849` | 上述命令注册 | 🟢 注册点 |
| `api_server.rs:5529`（agent context） | REST 自动化 agent 上下文，仅 browserAutomation | 🟢 本地 + 🔒 |
| `mcp_server.rs` 工具面 | Agent 工具执行引擎本体（浏览器工具集） | 🟢 本地已有，可复用 |

### 3.2 接线方案

1. **数据源分派**：在 `agent_tasks` 边界增加 `enum AgentSource { Official, Local }`；`cloud.rs` 各函数按 source 分派到新模块 `src-tauri/src/agent_local/`（`store.rs` SQLite、`scheduler.rs`、`runtime.rs`、`tools.rs`），命令名与 DTO 保持不变，前端无需改调用。
2. **门控替换**：`ensure_entitled()` → `ensure_available()`：
   - 官方 `entitlements.agent`（且登录）→ 原路径；
   - 本地 `agent_local` 且 `local_capabilities.agent == ready` → 本地路径；
   - 否则返回新码 `LOCAL_AGENT_NOT_READY`（社区+本地模式）或原 `AGENT_NOT_ENTITLED`（官方模式）。
   `can_schedule()` 同理叠加 `scheduler_local`。
3. **运行时**：不复用 `Wayfern.agent*` 闭源引擎域；按基础设施设计 A1–A2，自建 LLM tool-calling 循环（OpenAI 兼容），工具执行复用 `mcp_server` 的页面工具与 `cdp_target` 会话管理；`agent_tasks/token.rs` 在本地模式下停止向官方取 token（不影响官方模式）。
4. **本地存储**：routines/fires/runs/playbooks 进 SQLite；`schedule.rs` 的 claim 语义单机可简化为本地 due 扫描，保留 `run_scheduled_fire` 的任务语义。
5. **聊天/记忆**：聊天本地文件与 per-profile 记忆（`chat.rs`、`memory.rs`）已在本机，直接可用；跨端密封同步在 A3 改走 donut-sync，新路由未就绪前该子功能显示 `degraded`。
6. **集成**：本地 webhook 仅允许用户显式 URL（复用现有订阅数据模型），Slack 官方托管通道不实现；`integrations` 开关 = 官方 `agentIntegrations` 或本地开关。
7. **UI**：`agent-page.tsx` 的可用判定改 `agent.entitled || localReady("agent")`；未登录且本地未就绪时显示 SetupPanel + `LocalSetupNotice`；有本地能力时用 `LocalBadge` 代替 Cloud/Pro 语义；`agent-schedules.tsx` 的数据源由 `scheduler_local` 决定（本地 schedules 列表，字段形状保持一致）。

### 3.3 文件 → 改动 → 验收点 → 服务端依赖

| 文件 | 改动 | 验收点 | 服务端依赖 |
| --- | --- | --- | --- |
| `agent_tasks/mod.rs` | `ensure_entitled`→`ensure_available`；source 分派；本地错误码 | 官方/本地/都无 三态各有稳定错误码 | 无 |
| `agent_tasks/cloud.rs` | 抽出 trait/模块边界；本地实现注入 | 本地模式零官方请求（守卫断言） | 无 |
| 新 `agent_local/{store,scheduler,runtime,tools}.rs` | LLM 循环 + 工具执行 + SQLite | 单任务：在指定 profile 完成一次导航/点击任务并产生步骤记录 | 无（LLM 外部） |
| `agent_tasks/token.rs` | 本地模式不取官方 token | 本地运行全程无 token 端点调用 | 无 |
| `agent_tasks/schedule.rs` | 本地 due 扫描/触发 | 建 routine（每 N 分钟），到时自动跑；重启后 next_fire 保留 | 无 |
| `agent_tasks/playbooks.rs` | 本地 CRUD（若启用） | 保存→新任务 prompt 携带 | 无 |
| `agent_tasks/chat_sync/*` | A3 阶段切 donut-sync 路由；未就绪时 degraded | 两设备聊天互见（A3 验收） | donut-sync 新路由（可选） |
| `agent_tasks/integrations.rs` | 本地订阅/用户 webhook；禁官方 hooks | 用户 URL 收到 run.finished；官方域零请求 | 无 |
| `src/app/page.tsx`、`agent-page.tsx`、`use-agent-tasks.ts` | OR 组合 + 本地状态提示 | 本地就绪时完整 UI 可用；未就绪显示缺失项 | 无 |
| `agent_schedules.rs`、`recipes.rs` | 本地 schedule/recipe store + 执行器（desktop target）；fleet 目标保持禁用 | 本地 recipe 定时执行成功；fleet 目标给出明确不可用提示 | 无（fleet 需 hostd，后置） |

工作量：**L**（客户端为主；A1 单任务 ≈ M，A2 调度 ≈ M，A3 同步/集成 ≈ S–M）。

---

## 4. 能力二：远程控制 / 远程会话

### 4.1 远程控制（官方云驱动本机 MCP）审计

| 消费点 | 现状 | 标注 |
| --- | --- | --- |
| `src/components/connected-agents.tsx:131-136` | `blocker = signedOut / plan`，`plan` 来自缓存 `canUseRemoteControl` | 🔒 UI 门控 |
| `src/components/integrations-dialog.tsx:174-194` | 先问服务端 `GET /api/mcp/status`，失败/未知回退缓存 entitlement | 🔒 + ☁️（服务端裁决） |
| `src-tauri/src/lib.rs:869-899` | `start_mcp_remote_bridge`：Wayfern 条款 + 官方登录 | 🔒（登录） |
| `src-tauri/src/lib.rs:924-936` → `cloud_auth.rs:1039-1042` | `fetch_remote_control_entitlement` → `/api/mcp/status` | ☁️ |
| `mcp_remote.rs:1-90,574-620` | 出站 WSS `wss://api.donutbrowser.com/api/mcp-bridge`，`Bearer` + `x-donut-*` 头，协议 `donut-mcp-bridge/1`（源内文档完整） | 🟢 客户端实现 + ☁️ 端点 |
| `cloud_auth.rs:1079-1160` | `/api/mcp/keys` 创建/删除 durable `dmk_` key | ☁️ |
| `mcp_integrations.rs:39-46` | 写进 22 个 AI 客户端的 `https://api.donutbrowser.com/api/mcp` | ☁️ |
| `mcp_server.rs` | 工具引擎本体（本地） | 🟢 可复用 |

**接线方案**

1. `bridge_url()` 改为 `service_endpoints.relay`（默认官方）；协议/帧格式不变，服务端由 `fpbox-relay` 实现（基础设施设计 R4）。
2. 认证：本地模式下用本地身份 JWT（donut-sync 签发）替代官方 access token；不伪造官方 token。本地 key（equivalent of `dmk_`）由 relay 签发/吊销，桌面存 vault，走现有 `mcp_remote_key` 存储形态。
3. 门控：`start_mcp_remote_bridge` 改为 `官方登录 || localCaps.remote_control.ready`；`get_remote_control_entitlement` 本地模式问 relay `/v1/mcp/status`（或直接返回能力状态），不触碰官方。
4. 前端：`integrations-dialog` 的 `remoteEntitled = serverEntitled(official) ?? canUseRemoteControl(user) || localReady("remote_control")`（注意括号与未知态）；`connected-agents` 的 blocker 增加 `local` 分支；就绪时显示 `LocalBadge`。
5. 降级：relay 未配置/不可达 → 能力 `needs_setup`/`unreachable`；端点面板显示原因与"测试连接"，绝不回退官方登录提示。

验收点：自建 relay 下，MCP 客户端用本地 key 连 `/api/mcp` 并成功调用一个浏览器工具；bridge 重连状态在 UI 可见；未授权 key 被 401 拒绝；官方模式行为不变。

工作量：客户端 **M**；服务端 relay M（基础设施设计 R4）。

### 4.2 远程交互会话（云主机跑资料）审计

| 消费点 | 现状 | 标注 |
| --- | --- | --- |
| `profile-info/header-actions.tsx:102-121` | `useCanRunRemote`：登录 + `remoteInteractive` + Regular sync + 无 E2E 密码 + 未运行 + 无交接 | 🔒 UI 门控 |
| `profile-info-dialog.tsx:1036,1193` | 门控通过才渲染 RunInCloud 按钮 | 🎛️ 纯 UI |
| `app/page.tsx:2626-2636,3273` | 行菜单"Run in cloud"无条件传入，错误由后端返回 | 🎛️（后端兜底） |
| `remote_session.rs:257-345` | `POST /api/remote-sessions`（返回 `provisioning`）；本地预检（sync/出口） | ☁️ + 🟢 预检 |
| `remote_session.rs:371-406,475-506,562-580` | 结束/列表/单查/CDP 描述符 | ☁️ |
| `remote_session.rs:1066-1238` | SSE 会话事件流 `GET /api/remote-sessions/events`（解析器 :908-1002 可原样复用） | ☁️（客户端实现完整） |
| `remote_session.rs:1337-1389` | `start_profile_remote_session`：官方登录 + `browserAutomation` + profile 规则 | 🔒 |
| `remote_handoff.rs:1-77`；`sync/engine.rs:4554` | 会话结束后的资料拉回门禁（本地事实） | 🟢 可复用 |
| `cdp_target.rs:1295-1430` | `cdp-relay/1` 客户端（Bearer 头、16 MiB 帧） | 🟢 可复用 |
| `api_server.rs:3788,3992-4006,4166,4296-4335,4353` | 本地 REST 暴露同一组能力 | 🟢 + ☁️ |
| `cookie_bot.rs:1491-1497` | 远程小时配额 `/api/remote-sessions/quota` | ☁️ |

**接线方案**

1. base URL 改为 `service_endpoints.relay`；`access_token_for_cdp()` 泛化为 `cdp_auth_token()`（官方 access token 或本地 JWT）；SSE 请求的鉴权同样泛化。
2. 门控：`start_profile_remote_session` 的登录/套餐检查改为 `官方登录 && browserAutomation || localCaps.remote_session.ready`；`remote_rule_code` 保留（Regular sync 仍是交接前提；本地模式用自托管 sync）。
3. 会话状态机、SSE 词汇、`cdp-relay/1`、16 MiB 帧限制**全部不动**；服务端 `fpbox-relay` 按同契约实现（基础设施设计 R1–R2）。
4. 资料交接继续走 `remote_handoff` + 同步引擎；自托管 sync 已有 `pull_profile_after_remote_session` 通路。
5. UI：`useCanRunRemote` 增加 `|| localReady("remote_session")`；无 host 时能力 `degraded("no host")`，按钮旁提示"本地 relay 无可用 host"；社区未配置时保持现有 Cloud 锁定语义。
6. 降级：relay/host 不可达 → `REMOTE_*` 本地映射码（新增 `localNoHost`/`localServiceUnreachable`），不展示原始英文。

验收点：relay + hostd 下创建会话→`provisioning→live`→CDP attach→结束→资料 pull 回本地；SSE 快照/增量与官方帧样本一致（复用 `remote_session.rs:1731-1845` 的测试向量）；无 host 时 UI 明确 degraded。

工作量：客户端 **M**（协议与状态机已存在）；服务端 relay+hostd **L**，整体 **L**。

---

## 5. 能力三：Cookie Bot

### 5.1 前端入口与门控审计

| 消费点 | 现状 | 标注 |
| --- | --- | --- |
| `src/components/cookie-bot-page.tsx:96-101` | `canUseCookieBot` 解锁；`isTeam`/`showTeamTab` 来自 `teamCollaboration` | 🔒 + 🎛️ |
| `cookie-bot-page.tsx:111-119,249-250,460-492` | 未解锁渲染 LockedState（ProBadge + `CommunityNotice` + 购卖入口）；解锁才加载 runs | 🎛️ 纯 UI |
| `src/components/cookie-bot-enrol-dialog.tsx:268` | 入队对话框同样以 `canUseCookieBot` 为 enabled | 🔒 UI |
| `src/components/profile-data-table.tsx:2486` | `cookieBotUnlocked` 决定行菜单/列行为 | 🔒 UI |
| `src/app/page.tsx:417` | `useCookieBot(canUseCookieBot(...))` 启动共享 store | 🔒 UI |
| `src/hooks/use-cookie-bot.ts:14-17,28-31,78-99` | liveSessions 依赖**远程会话 SSE**；runs 来自云端接口 | ☁️（会话面） |
| `cookie-bot-activity/overview/schedule/runs-dialog/shared` | 纯展示组件 | 🎛️ |

后端：

| 位置 | 现状 | 标注 |
| --- | --- | --- |
| `cookie_bot.rs:1-11` | 模块自我定位"纯 wire；行为与调度归云" | ☁️ |
| `cookie_bot.rs:848-1478` | `/api/cookie-bot/*`：schedules/conflicts/runs/presets/user-templates/usage | ☁️ |
| `cookie_bot.rs:615-692` `run_precondition` | 本地事实 + `COOKIE_BOT_REQUIRES_CLOUD_SYNC`（远端跑必须云同步） | 🟢 + ☁️ 前置 |
| `cookie_bot.rs:694-743,769` | profile 事实上报（sync/proxy/exit_alive） | 🟢 本地派生 |
| `cookie_bot_exit.rs:1-28` | 出口存活本地检查，结论上报云端 | 🟢（检查）+ ☁️（上报） |
| `cookie_health.rs` | 启动前 cookie key 自检 | 🟢 |
| `cookie_bot.rs:1491-1497` | 远程小时配额 `/api/remote-sessions/quota` | ☁️ |
| `api_server.rs:4383-4422+`；`mcp_server` 工具 | REST/MCP 暴露同一命令面 | 🟢 门面 + ☁️ 实现 |
| `lib.rs:3910+` | 命令注册 | 🟢 |

### 5.2 接线方案

1. 新模块 `src-tauri/src/local_cookie_bot/`：`store.rs`（SQLite：schedule/preset/user-template/run/usage）、`scheduler.rs`（与 Agent 调度共用内核，每 profile 互斥）、`runner.rs`（复用 `browser_runner`、`cdp_target`、`human_typing`/`human_hold`、`cookie_manager`/`cookie_paste`/`cookie_health`）、`presets.rs`。
2. 命令面保持同名：`get/save/delete_cookie_bot_schedule`、runs、presets、usage、user-templates 均按 `CookieBotSource { Official, Local }` 分派；REST/MCP 自动获得本地实现。
3. 前置放宽（仅本地模式）：
   - 不需要 `COOKIE_BOT_REQUIRES_CLOUD_SYNC`（本地跑不需要云同步）；远端 fleet 模式仍保留。
   - `remote_exit` 的公网可达限制仅适用于远端 host；本地跑允许本机代理（127.0.0.1）但要提示身份/出口一致性。
   - 仍要求 profile 存在、非并发运行（本地锁 `sync/lease` 或进程内锁）、cookie 健康检查通过。
4. `use-cookie-bot` 的 liveSessions 在本地模式改为轮询本地 runs（或复用同一事件通道但 source=local）；远程会话 SSE 只在 fleet 模式订阅。
5. UI：`unlocked = canUseCookieBot(user) || localReady("cookie_bot")`；团队 tab 在本地模式隐藏；远程小时表换成"本地预算/本次时长"；LockedState 在社区+本地未配置时显示 `LocalSetupNotice`。

### 5.3 文件 → 改动 → 验收点 → 服务端依赖

| 文件 | 改动 | 验收点 | 服务端依赖 |
| --- | --- | --- | --- |
| `cookie_bot.rs` | 保留官方 wire；抽出 source 分派 | 官方模式逐字节不变 | 无 |
| 新 `local_cookie_bot/*` | 本地 store/scheduler/runner/presets | 建 schedule（每日 02:00）→ 到点本地启动、完成、记录；重启保留 | 无 |
| `cookie_bot.rs::run_precondition`、`remote_exit` 使用点 | 本地模式放宽 sync/远端出口限制 | 本机代理 profile 可本地跑；fleet 仍拒绝回环代理 | 无 |
| `use-cookie-bot.ts`、`page.tsx`、`cookie-bot-page.tsx`、`profile-data-table.tsx`、`cookie-bot-enrol-dialog.tsx` | OR 组合 + 本地状态 + 本地 run 视图 | 本地就绪时页面完整可用；未配置显示缺失项 | 无 |
| `api_server.rs`/`mcp_server` 门面 | 无需改（命令分派在模块内） | REST/MCP 调用本地 schedule 成功 | 无 |
| （可选 C3）hostd 复用 | 远端执行 | 自托管 fleet 场景 | `fpbox-hostd` |

工作量：**M**（无服务端依赖，独立可验收，优先级高）。

---

## 6. 能力四：团队协作（含同步对话框）

### 6.1 前端入口与门控审计

| 消费点 | 现状 | 标注 |
| --- | --- | --- |
| `src/components/account-page.tsx:97-99,122-134,292-299,352-371,604-645` | 团队用量/活动/权限三个 tab 由 `isTeamOwner`/`canViewTeamActivity` 决定 | 🔒 UI + ☁️ 数据 |
| `src/components/sync-config-dialog.tsx:179,296-298,358-384,418-428` | 社区默认 Self-Hosted 页签；登录态禁自托管；团队姓名/角色行来自 `user` | 🎛️ + 🔒 + ☁️ |
| `src/components/profile-sync-dialog.tsx:38-43` | `cloudBackup` 或自托管配置决定同步可用；团队非 owner 禁加密 | 🔒 |
| `src/components/settings-dialog.tsx:273-277` | 团队非 owner 禁加密设置 | 🔒 |
| `src/hooks/use-tips.ts:308` | `isTeamLauncher` 影响 tips | 🎛️ |
| `src/hooks/use-team-locks.ts`（整文件） | 消费 `profile-lock-changed` 事件 | 🟢 本地事件 |
| `src/lib/entitlements.ts:261-286` | `isTeamOwner/isTeamLauncher/canViewTeamActivity` 全部依赖 `teamCollaboration` + `CloudUser.teamRole` | 🔒 纯函数 |
| `src/components/team-usage-panel.tsx`、团队活动组件 | 渲染云端 quota/activity | 🎛️ + ☁️ |

后端：

| 位置 | 现状 | 标注 |
| --- | --- | --- |
| `team_lock.rs:101,364,400,541-550` | `/api/profile-locks*` + 心跳；仅登录+付费订阅时启用 | 🔒 + ☁️ |
| `team_activity.rs:46-50,124-136,235-250,252-322` | 团队活动上报/查看/导出 `/api/teams/...`；仅 team seat + entitlement | 🔒 + ☁️ |
| `team_members.rs:61-67,93-99` | 成员/组访问 `/api/teams/{id}/members*` | ☁️ |
| `team_roles.rs:1-25,148-205` | launcher 只读的本地镜像（来源 `CloudUser`） | 🟢 本地执行 + ☁️ 身份 |
| `sync/account_server.rs:1-9,82-90,195-211` | 三种同步源；team seat 禁止共享 token 服务器；`cloud_run_refusal` 依赖云端语义 | ☁️ |
| `sync/engine.rs:838-880`（团队前缀/席位判定） | 依赖 `CLOUD_AUTH.get_user()` | ☁️ |
| `donut-sync/src/accounts.rs:1-21,125` | Account 模式反向调用官方 `/api/auth/server-sync/introspect` | ☁️（官方身份）；本地团队必须新增 Local 模式 |
| `donut-sync/src/auth.rs:16-131`、`locks.rs` | 已有 SelfHosted/Cloud/Account、TeamRole、租约锁 | 🟢 可复用 |

### 6.2 接线方案

1. **身份源抽象**：新增 `community_identity` 模块，`identity()` 返回 `Official(CloudUser)` 或 `Local(LocalUser)`（由 `services_mode == selfhosted` + `auth_url` + 本地登录态决定）。`team_roles`、`team_lock`、`team_activity`、`team_members`、`sync/engine.rs` 团队前缀全部改读这个抽象，不再直接 `CLOUD_AUTH.get_user()`。
2. **端点替换**：profile 锁 → `/v1/locks/*`（donut-sync 已有）；成员/活动 → `/v1/team/members*`、`/v1/team/activity`（服务端新增，见基础设施设计 T1–T2）。
3. **锁去重**：本地团队模式优先复用 `sync/lease.rs` 的租约（一个 profile 同时只允许一台设备跑），不再维护第二套锁；只有在需要"团队管理员查看锁"时才走 `/v1/team/locks`（可选）。
4. **门控替换**：
   - `acquire_cloud_lock`：`官方登录+付费订阅` 或 `localCaps.team.ready`；
   - `team_activity::observe`：`user.team_id && (entitlements.team_collaboration || localTeamReady)`；
   - 自带 sync 团队的命名空间/席位判定：官方身份走原逻辑，本地身份读本地 JWT claims。
5. **前端组合**：`isTeamOwner/isTeamLauncher/canViewTeamActivity` 增加可选本地身份参数（保持纯函数与现有测试），调用点改为组合：
   `isTeamOwner(user) || (localTeam && localIdentity?.teamRole === "owner")`；
   `account-page` 团队 tabs、`sync-config-dialog` 团队行、`settings-dialog` 加密限制同口径。
6. **同步对话框**：社区默认 Self-Hosted 页签已实现（`sync-config-dialog.tsx:179`）；本地团队模式下增加"Local team"登录/身份行，团队 namespace 行来自本地身份；共享 `SYNC_TOKEN` 模式不展示团队功能（与现有席位规则一致）。
7. **降级**：身份服务不可达 → `team` 能力 `unreachable`；普通同步与本地功能继续；团队 UI 显示本地原因，不回退官方账号提示。

### 6.3 文件 → 改动 → 验收点 → 服务端依赖

| 文件 | 改动 | 验收点 | 服务端依赖 |
| --- | --- | --- | --- |
| 新 `community_identity.rs` | 官方/本地身份统一读取 | 两种模式各返回正确 teamId/role/groups | donut-sync 本地身份（T1） |
| `team_lock.rs` | 门控 OR；base URL；本地模式接 `/v1/locks` | 两台设备同 profile 串行：第二台被锁拒绝 | `/v1/locks`（已有） |
| `team_activity.rs` | base URL + 本地 entitlement 判定 | 本地团队活动写入/分页/CSV 导出 | `/v1/team/activity`（新增） |
| `team_members.rs` | base URL + 本地角色校验 | 成员访问组更新生效 | `/v1/team/members*`（新增） |
| `team_roles.rs`、`sync/engine.rs`、`sync/account_server.rs` | 身份源抽象；团队前缀/席位由本地 claims 决定 | launcher 只读；团队命名空间正确 | 本地 JWT |
| `account-page.tsx`、`sync-config-dialog.tsx`、`profile-sync-dialog.tsx`、`settings-dialog.tsx`、`use-tips.ts` | OR 组合 + 本地身份行 + `LocalBadge` | 本地团队三 tab 可见且数据来自自托管服务 | 同左 |
| `donut-sync`（服务端） | `AuthMode::Local` + teams/members/invites + activity | 邀请→加入→角色生效全链路 | — |

工作量：客户端 **M**；服务端 **M**（基础设施设计 T1–T4）；整体 **M**。

---

## 7. 实施顺序（依赖最少、可独立验证优先）

| 波次 | 内容 | 依赖 | 独立验收 | 工作量 |
| --- | --- | --- | --- | --- |
| **W0** | 共享接线层：settings/endpoints/出站守卫/`LocalCapabilities`/前端 store/i18n 骨架/设置页 | 无 | `mode=official` 全量回归绿；守卫单测；设置 echo 回归 | **S** |
| **W1** | Cookie Bot 本地化（`local_cookie_bot` + 页面 OR 组合） | W0 | 单机定时跑到点执行；零官方请求；重启保留 | **M** |
| **W2** | Agent 本地单任务 + 本地 routine/调度（A1–A2） | W0（可与 W1 并行） | 本地 LLM 完成一次工具任务；routine 定时触发 | **L** |
| **W3** | 远程控制自托管 relay（客户端 + relay 服务端） | W0；relay 实现（R4） | 本地 key 连接 MCP、工具调用、key 吊销 | **M**（客户端）/ 整体 M |
| **W4** | 团队协作（身份 + 锁 + 成员/活动） | W0；donut-sync 本地身份 T1–T2 | 两设备团队命名空间 + 锁 + launcher 只读 | **M** |
| **W5** | 远程交互会话（客户端接线 + hostd/relay） | W0/W3；relay R1–R2 + hostd | 会话全生命周期 + CDP + 资料拉回 | **L** |
| W6（后置） | Agent 聊天跨端（donut-sync）、Agent 集成、Cookie Bot fleet | W2/W3/W5 | 各自场景 | M |

顺序理由：
1. **W0 是一切的前置**，且可单独上线（默认 official，行为不变）。
2. **Cookie Bot 零服务端依赖**，本仓已有全部执行原语，最容易独立验收。
3. **Agent 本地运行时**不依赖任何新服务端（LLM 为用户配置的外部服务），是第二大独立块。
4. **远程控制**依赖 relay，但客户端改动小、协议已有文档，适合作为第一个引入自建服务的波次。
5. **团队**依赖身份服务；在身份可用前，社区默认的单机自托管同步（SYNC_TOKEN）已满足单人使用。
6. **远程会话**依赖 relay + hostd 两端，放最后；期间 UI 明确"需要自建 host"。

---

## 8. i18n 清单（11 locale）

- 现有键：`community.badge`、`community.officialCloudOnly`（11 locale 已全量）。
- 新增键见 §2.6；命名统一前缀 `community.local.*` / `community.capability.*` / `community.services.*` / `backendErrors.local*`。
- 状态文案必须可解释原因：`needsSetup` 列出缺失项，`degraded/unreachable` 带简短原因与"重试/去设置"动作。
- 门禁：`pnpm test:i18n-parity`（11/11）；禁止只加 en。

---

## 9. 风险与硬边界

1. **不伪造官方能力**：`Entitlements`/`CloudUser`/Wayfern token 均不因本设计而改变；本地能力从不写进官方字段。社区集四类相关字段保持 false。
2. **设置回写陷阱**：前端 `AppSettings` 未声明的字段会被每次保存清空（`community_mode` 的先例）。新字段必须 TS 接口 + 后端 serde 双端同步，并加回归测试。
3. **协议契约**：`cdp-relay/1`、SSE 词汇、`donut-mcp-bridge/1`、同步对象路由均有客户端实现与测试样本；服务端实现必须跑同一组契约测试（复用 `remote_session.rs` 帧样本、`mcp_remote.rs` wire 文档、`donut-sync` 现有路由测试）。
4. **两写损坏**：任何"本地调度/远端 host/守护进程"跑同一 profile 的场景必须接锁（`sync/lease` 或本地互斥）；缺锁不上线。
5. **Wayfern 引擎不可替代**：`Wayfern.agent*` 与官方 token 校验在闭源浏览器内；本地 Agent 走自建循环（Chromium/Chrome 通道或无 token 的 Wayfern 行为差异需 UI 明示）。
6. **静默上云**：`services_mode != official` 必须被出站守卫硬阻断；允许列表只包含用户显式配置的 URL 与 Wayfern 下载域（可选）。
7. **UI 不阻塞**：健康检查全异步；页面首帧不等待网络；失败只降级该能力。
8. **官方登录与本地服务互斥**：官方已登录时本地能力层关闭（与 `SELF_HOSTED_REQUIRES_LOGOUT` 一致），避免同一 profile 两个控制面。
9. **跨 OS 指纹不在本设计范围**；`profileLimit`/Wayfern 引擎配额同样不由本地层放大。

---

## 附录 A：四类能力相关门控消费点全表

### A.1 前端

| # | 文件:行 | 语义 | 类别 |
| --- | --- | --- | --- |
| 1 | `src/app/page.tsx:417` | Cookie Bot store enabled | cookieBot |
| 2 | `src/app/page.tsx:503-505,1040-1056,3245-3281,3516-3520,3602` | Agent 可用性/入口/表格/首任务 | agent |
| 3 | `src/app/page.tsx:2626-2636,3273` | Run in cloud（后端兜底） | remoteInteractive |
| 4 | `src/components/agent-page.tsx:72,82,117,126-127` | Agent 视图与 schedule/integrations | agent/scheduled |
| 5 | `src/components/account-page.tsx:97-99` | 团队用量/活动 tab | team |
| 6 | `src/components/cookie-bot-page.tsx:96-101` | Cookie Bot 解锁/团队 tab | cookieBot/team |
| 7 | `src/components/cookie-bot-enrol-dialog.tsx:268` | 入队对话框 | cookieBot |
| 8 | `src/components/connected-agents.tsx:131-136,159-161` | remote control blocker / scheduled | remoteControl/scheduled |
| 9 | `src/components/integrations-dialog.tsx:178-194` | 服务端裁决 + 缓存回退 | remoteControl |
| 10 | `src/components/profile-data-table.tsx:2486` | 行内 Cookie Bot | cookieBot |
| 11 | `src/components/profile-info/header-actions.tsx:102-121` | Run in cloud 门控 | remoteInteractive |
| 12 | `src/components/sync-config-dialog.tsx:179,296-298,358-384,418-428` | 社区默认自托管/登录互斥/团队行 | team/sync |
| 13 | `src/components/profile-sync-dialog.tsx:38-43` | cloudBackup/团队加密 | team/sync |
| 14 | `src/components/settings-dialog.tsx:273-277` | 团队加密限制 | team |
| 15 | `src/hooks/use-agent-tasks.ts:31` | Agent entitlement | agent |
| 16 | `src/hooks/use-tips.ts:308` | launcher | team |
| 17 | `src/hooks/use-cookie-bot.ts:14-17,28-31` | liveSessions 依赖远程会话面 | cookieBot/remote |
| 18 | `src/lib/tips.ts:521` | agent tips | agent |
| 19 | `src/lib/entitlements.ts:212-286` | scheduled/agent/cookie/remote/team 纯函数 | 全部 |

### A.2 后端

| 能力 | 门控/端点 |
| --- | --- |
| Agent | `agent_tasks/mod.rs:221-244`；命令面 1060-1421；`cloud.rs` 全量；`schedule.rs` 全量；`integrations.rs:64-95`；`playbooks.rs`；`chat_sync/*`；`agent_schedules.rs`；`recipes.rs`；`lib.rs:3822-3849` |
| 远程控制 | `lib.rs:869-936`；`mcp_remote.rs:66-70,574-620`；`cloud_auth.rs:1039-1160`；`mcp_integrations.rs:39-46` |
| 远程会话 | `remote_session.rs:257-580,1066-1238,1337-1389`；`remote_handoff.rs`；`api_server.rs:3788,3992-4006,4166,4296-4353` |
| Cookie Bot | `cookie_bot.rs:615-743,848-1478`；`cookie_bot_exit.rs`；`api_server.rs:4383+`；`lib.rs:3910+` |
| 团队 | `team_lock.rs:101,364,400,541-550`；`team_activity.rs:46-50,124-136,235-322`；`team_members.rs:61-99`；`team_roles.rs`；`sync/account_server.rs:82-211`；`sync/engine.rs:838-880` |
| 共享解析 | `cloud_auth.rs:16-17,271-324,1462-1472,1596-1602`；`settings_manager.rs:267-311,578-580,754-766,1016-1027` |

---

## 附录 B：官方端点 → 替换映射

| # | 官方端点 | 客户端位置 | 替换 |
| --- | --- | --- | --- |
| 1 | `POST /api/agent/token`、`/credits`、`/routines*`、`/fires`、`/runs*`、`/playbooks*`、`/subscriptions*`、`/events` | `agent_tasks/cloud.rs:227-598`；`integrations.rs:118-253`；`playbooks.rs:160-273` | 本地 Agent 服务（in-process / `fpbox-agentd`） |
| 2 | `POST /api/agent/schedules*`、`/run-now`、`/runs`、`/test-notice` | `agent_schedules.rs:20-190` | 本地 scheduler store |
| 3 | `POST /api/agent/replays`、`/recipes*` | `recipes.rs:82-209` | 本地 recipe store/执行器 |
| 4 | `/api/agent/chat-key*`、`/chats*` | `chat_sync/remote.rs:122-255` | donut-sync 新路由（A3） |
| 5 | `wss://api.donutbrowser.com/api/mcp-bridge`、`/api/mcp`、`/api/mcp/keys`、`/api/mcp/status` | `mcp_remote.rs:70,574`；`mcp_integrations.rs:39-46`；`cloud_auth.rs:1039-1160` | `fpbox-relay`（R4） |
| 6 | `POST/GET/DELETE /api/remote-sessions*`、`/events`、`/{id}/cdp`、`/quota` | `remote_session.rs:288-1204`；`cookie_bot.rs:1491` | `fpbox-relay`（R1–R2） |
| 7 | `/api/cookie-bot/*` | `cookie_bot.rs:848-1478` | 本地 CookieBotService |
| 8 | `/api/profile-locks*` | `team_lock.rs:101,364,400` | donut-sync `/v1/locks` |
| 9 | `/api/teams/{id}/members*`、`/api/teams/activity`、`/activity.csv` | `team_members.rs:61-67`；`team_activity.rs:124,318` | donut-sync `/v1/team/*` |
| 10 | `DEFAULT_DONUT_API_URL`（donut-sync Account 模式回源） | `donut-sync/src/accounts.rs:14-21,125` | 本地身份模式（不启用 Account 回源） |
| 11 | `WAYFERN_TOKEN` 官方校验 | `wayfern_manager.rs:922-923,1307,2841` | **不可替换**（保留官方 token 或 Chromium 通道） |

---

## 附录 C：错误码

现有（保持不变）：`AGENT_NOT_ENTITLED`、`SCHEDULED_AUTOMATION_NOT_ENTITLED`、`AGENT_INTEGRATIONS_NOT_ENTITLED`、`RECIPES_NOT_ENTITLED`、`COOKIE_BOT_NOT_ENTITLED`、`COOKIE_BOT_REQUIRES_CLOUD_SYNC`、`REMOTE_*`、`MCP_REMOTE_REQUIRES_SIGN_IN/UNAUTHORIZED/SLOT_TAKEN`、`TEAM_*`、`NOT_TEAM_MEMBER`、`TEAM_ROLE_READ_ONLY`、`PROFILE_LOCK_UNAVAILABLE`。

新增（本地层，全部配 i18n）：

```
LOCAL_CAPABILITY_NOT_READY     // 通用：能力未就绪（detail 带状态）
LOCAL_AGENT_NOT_READY
LOCAL_COOKIE_BOT_NOT_READY
LOCAL_SCHEDULER_NOT_READY
LOCAL_REMOTE_CONTROL_NOT_READY
LOCAL_REMOTE_SESSION_NOT_READY
LOCAL_TEAM_NOT_READY
LOCAL_SERVICE_UNREACHABLE
LOCAL_LLM_UNREACHABLE
LOCAL_NO_HOST
LOCAL_SETTINGS_INCOMPLETE      // params.missing[]
```

原则：官方模式只回官方码；本地模式只回本地码；两者不混用，便于 UI 精确提示与测试断言。

# entitlement-gates.md — 能力(entitlement)门控审计与社区模式

日期:2026-12-11 · 基线:v0.37.3(d1ec586f)+ community 分支
范围:`src-tauri/src` 全部 entitlement 消费点 + `src/` 前端所有 `getEntitlements` / `canUse*` 门控。
严格边界:本方案**不伪造、不绕过 Donut 官方云鉴权**——不伪造 cloud token / entitlements,不访问官方基础设施;
只在本地解析层把"本就由本地代码实现"的能力在无云状态下放开,cloudBackup 走官方文档支持的自托管 donut-sync。

---

## 0. 结论摘要

| 项 | 结论 |
| --- | --- |
| 字段总数 | 14(`active`、8 个布尔能力、2 个 rollout 标志、3 个数值) |
| 后端门控调用点 | `api_server.rs` 9 处、`mcp_server.rs` ≈60 处(49 个 `require_capability` + 11 个扩展管理 `has_active_paid_subscription`)、`cookie_bot*.rs`、`launch_gate.rs`、`wayfern_manager.rs`、`team_lock.rs`、`agent_tasks/*`、`sync/*` 等 |
| 前端消费文件 | 15 个消费点(+ `use-cloud-auth.ts` 一个社区模式配置点) |
| 本地可解锁(社区模式放开) | `browserAutomation`(本地 REST API + MCP 自动化)、`requestsPerHour`(本地限流器) |
| 可自托管 | `cloudBackup`(资料备份 → 自托管 donut-sync,仓库含 `donut-sync/` 服务端 crate;客户端已有 SYNC_TOKEN 自托管通路) |
| 只能官方云(保持关闭) | `crossOsFingerprints`(Wayfern 引擎凭官方 token 校验)、`cookieBot`、`remoteInteractive`、`remoteControl`、`teamCollaboration`、`scheduledAutomation`、`agent`、`agentIntegrations`、`profileLimit`(引擎侧配额) |
| 回退开关 | `settings.json` → `community_mode`(默认 `true`,改 `false` 即恢复上游门控语义) |

---

## 1. 解析链(单一入口)

### 1.1 后端 — `src-tauri/src/cloud_auth.rs`

```
CloudAuthManager::entitlements()            // 唯一异步入口(全部 can_use_* 都经由它)
  └─ resolve_entitlements(server, community_mode)
       1. 已登录:state.user.entitlements()   // 服务端下发的 Entitlements 原样返回;
        │                                    // 缺该对象时按 plan 镜像 derive_entitlements()
        │                                    // —— 与上游完全一致,社区模式不修改、不增补
       2. 未登录 + community_mode:community_entitlements()   // 社区能力集
       3. 未登录 + 非社区模式:None           // 上游行为
```

- `community_mode` 来自 `settings_manager.rs` 的 `AppSettings::community_mode`
  (`#[serde(default = "default_community_mode")]`,默认 `true`;上游写出的 settings 文件无此键也读为 `true`)。
- 前端通过 `get_community_mode` 命令读取同一字段(`settings_manager.rs`)。
- `CloudUser::entitlements()`(同步版)不变:只有登录态才有用户对象,天然只走服务端数据。

### 1.2 前端 — `src/lib/entitlements.ts`

```
getEntitlements(user)                       // 前端唯一入口(全部 canUse*/hasAgent* 都经由它)
   ├─ user.entitlements 存在 → 服务端对象原样(含老后端缺键回填,与上游一致)
   ├─ user 存在            → 按 plan 的本地镜像 PLAN_CAPABILITIES 推导(与上游一致)
   └─ user == null         → communityMode ? COMMUNITY : NONE
```

- 模块开关由 `useCloudAuth()` 在挂载时调用 `get_community_mode` 后 `setCommunityMode(...)`;
  该 hook 本来就挂在几乎所有 entitlement 消费组件上,因此只有一个配置点。
- 初始值为 `false`:上游构建(后端答 `false`)永远不会闪现社区能力集。

### 1.3 回退(可逆)

任何用户/开发者把 `settings.json` 中 `"community_mode"` 改为 `false`(或删字段前显式置 `false`),
重启后后端与前端同时回到**逐字节等价的上游门控**,无需改代码、无需改构建。
(后端把该值在首次读取后缓存于进程内——它位于每次自动化请求都会经过的门控路径上,不能在热路径上解析 JSON;改键后重启生效。)

---

## 2. 字段 → 功能 → 代码位置 → 三分类

图例:✅ 本地可解锁(社区模式放开)· 🔁 可自托管 · ☁️ 只能官方云(保持关闭)
(☁️ 的共同根因:所需资源/凭据/令牌由 Donut 官方云签发或托管,本地伪造即越过红线。)

| 字段 | 功能 | 后端门控位置 | 前端门控位置 | 分类 |
| --- | --- | --- | --- | --- |
| `active` | "任何已激活套餐"总开关 | `has_active_paid_subscription`(cloud_auth.rs)、`team_lock.rs:543`(另需登录)、`mcp_server.rs` 扩展管理 11 个工具(10920–11262) | tips、account-page 订阅展示 | ✅(社区集 `active: true`,解锁本地扩展管理 MCP 工具) |
| `browserAutomation` | **本地** REST API / MCP 驱动浏览器(launch/kill/batch/page 操作);自定义启动参数;批量运行 UI | `api_server.rs`:3624(run)、3751(run remote)、4171(remote CDP)、4815(open-url)、4878(kill)、4942(batch run)、5132(batch stop)、5529(agent context);`mcp_server.rs` 41 处 `require_capability("Browser automation", …)`(7696–8611 等)+ initialize 提示(7460);`automation_rate_limiter` | `app/page.tsx:404`(批量按钮)、`wayfern-config-form.tsx:209`、`connected-agents.tsx:159`、`code-examples-dialog` | ✅ |
| `requestsPerHour` | 本地 API/MCP 每小时限流 | `cloud_auth.rs::automation_rate_limit` → `automation_rate_limiter.rs` | (无) | ✅(社区集给 100/h,保持限流器开启) |
| `profileLimit` | 云资料数展示;资料创建配额 | 仅展示(`sync-config-dialog` 云 tab);创建配额由 Wayfern 引擎 `Wayfern.getGenerationAllowance` 按 token 判定(`wayfern_manager.rs::{get_profile_creation_allowance,status_allowance}`,API 429 `PROFILE_GENERATION_LIMIT_REACHED` api_server.rs:1806–2001) | `sync-config-dialog.tsx:351` | ☁️(客户端无本地数量闸;引擎侧配额不可、也不应本地解锁) |
| `crossOsFingerprints` | 非本机 OS 指纹编辑/呈现;"启动参数编辑"之外的高级指纹区 | `cloud_auth.rs::{is_fingerprint_os_allowed,can_use_cross_os_fingerprints}`(`api_server.rs:1887`)、`launch_gate.rs:309`(未应用提示)、`wayfern_manager.rs:3197`(指纹视图)、`mcp_server.rs:7819` | `app/page.tsx:393`、`create-profile-dialog.tsx:808`(OS 选择锁定)、`import-profile-dialog`、`profile-data-table`、`wayfern-config-form`(limitedMode 蒙层) | ☁️(Wayfern 引擎凭官方 plan token 判定 `planRequired`/`WAYFERN_CROSS_OS_REQUIRES_PLAN`;本地置真反而触发 `WAYFERN_PLAN_CHECK_UNAVAILABLE` 拒启) |
| `cloudBackup` | 资料备份/同步(云) | `cloud_auth.rs::{can_use_cloud_backup,can_use_cloud_backup_sync}`;`sync/engine.rs::is_sync_configured`;`sync/account_server.rs::check`(自有服务器,需登录+套餐+官方 API 令牌) | `app/page.tsx:433`、`profile-sync-dialog.tsx:38`、`account-page.tsx:569`、`account-sync-server` | 🔁(社区模式走 `settings.sync_server_url` + SYNC_TOKEN → 自托管 donut-sync;见第 4 节) |
| `cookieBot` | 夜间养号(远程主机) | `cookie_bot.rs:1045`、`cookie_bot_exit.rs:366`、`api_server.rs:4676` | `cookie-bot-page.tsx:96`、`cookie-bot-enrol-dialog.tsx:268`、`profile-data-table.tsx:2486` | ☁️(调度与执行由云 API 持有,运行在 Donut 租用主机上;cookie_bot.rs 头注释) |
| `remoteInteractive` | 在云主机上运行资料(hands-on 远程会话) | `remote_session.rs::start_remote_session`(桌面从不自行租主机,租约由云 API 签发) | `profile-info/header-actions.tsx::useCanRunRemote`、`app/page.tsx:1060` | ☁️ |
| `remoteControl` | 官方云反向驱动本机(remote MCP bridge) | `lib.rs::start_mcp_remote_bridge`(需登录)、`cloud_auth.rs::fetch_remote_control_entitlement`(服务端裁决)、`mcp_remote.rs` relay | `integrations-dialog.tsx:190`(服务端答案优先)、`connected-agents.tsx:134` | ☁️(桥的准入由 relay 决定,本地只展示) |
| `teamCollaboration` | 团队席位/成员/活动 | `team_activity.rs:48`、`team_lock.rs`、`sync/account_server.rs`(团队席位规则) | `account-page.tsx`(team panels)、`lib/entitlements.ts::{isTeamOwner,isTeamLauncher,canViewTeamActivity}` | ☁️ |
| `scheduledAutomation` | 云端日历执行的 recipes/schedules | `agent_tasks/mod.rs::can_schedule`(云) | `agent-page.tsx:124`、`agent-schedules.tsx`、`connected-agents.tsx:161` | ☁️(desktop 目标仍受 agent 云端语义约束) |
| `agent` | 自然语言 agent(云侧运行/计费) | `agent_tasks/mod.rs::ensure_entitled`(AGENT_NOT_ENTITLED)、`agent_tasks/chat_sync/mod.rs:186`(云同步会话) | `use-agent-tasks.ts:31`、`agent-page.tsx:115` | ☁️(隐藏 rollout 标志,仅服务端授予) |
| `agentIntegrations` | agent webhooks/Slack 订阅 | `agent_tasks/integrations.rs::entitled`(云端订阅) | `agent-page.tsx:125` | ☁️ |
| `remoteBrowserHours` | 远程小时配额(只读展示) | `remote-sessions/quota` 服务端为准 | cookie-bot/account 展示 | ☁️(服务器数值) |

前端辅助门控(全部经由 `getEntitlements`,`user == null` 时都不成立,除非社区集放开对应字段):
`use-tips.ts`(tips 选择)、`profile-sync-dialog`、`settings-dialog`/`encryption-settings`(team 加密限制)、
`account-page`、`agent-page`、`cookie-bot-page`、`profile-data-table`、`profile-info/header-actions`、
`connected-agents`、`integrations-dialog`、`wayfern-config-form`、`create-profile-dialog`、`import-profile-dialog`。

### 2.1 保持不变(服务端/官方云裁决,本地不放大)

- `is_entitled_to_wayfern_token` 在社区模式下**恒为 false**(改为只看登录态服务端 active):官方 token 端点不经社区模式触碰。
- `can_use_cookie_bot` / `can_use_cross_os_fingerprints` / `can_use_cloud_backup`(异步版):社区集为 false。
- `fetch_remote_control_entitlement`、`start_mcp_remote_bridge`:要求登录,原样。
- 登录/订阅链路(设备码登录、token 刷新、subscription、sync token)零改动。

---

## 3. 社区模式能力矩阵(未登录安装)

| 功能 | 社区模式 | 依赖 |
| --- | --- | --- |
| 资料创建/启动/管理、指纹自动生成、代理/VPN、导入/扩展本地管理 | ✅ 原有免费能力 | 本地 |
| 本地 REST API(`:10108`)、MCP server、批量运行/停止、页面驱动 | ✅ 放开(原 Pro) | 本地 CDP |
| MCP 扩展管理工具(11 个) | ✅ 放开(原 active 套餐) | 本地 extension_manager |
| 资料同步/备份 | ✅ 经自托管 donut-sync(设置 `sync_server_url`+`SYNC_TOKEN`) | 自建服务器 |
| 非本机 OS 指纹(跨 OS) | ⛔ 需官方 Wayfern token | 官方云 |
| Cookie Bot(夜间养号) | ⛔ 远程主机 | 官方云 |
| 远程会话 / 远程控制 / 团队 | ⛔ | 官方云 |
| 云端定时任务 / agent / agent 集成 | ⛔ | 官方云 |
| 官方云代理、设备管理、计费 | ⛔ | 官方云 |

UI 提示:社区模式且未登录时,`ProBadge` 变为非交互 "Cloud/云端" 徽标(title=官方云提示);
`CommunityNotice` 组件出现在 Cookie Bot 锁定页、Agent 未登录页;试用到期售卖弹窗在社区模式不显示。
i18n 键:`community.badge`、`community.officialCloudOnly`(11 个 locale 全量)。

---

## 4. cloudBackup → 自托管 donut-sync(复用现有通路)

现有实现已具备完整自托管通路,**无需新增协议**:

1. 仓库自带服务端 crate `donut-sync/`(官方 README 说明可 Docker/二进制自托管,免费)。
2. 客户端配置入口:`SyncConfigDialog` 的 **Self-Hosted** tab →
   `save_sync_settings(sync_server_url, sync_token)`(`settings_manager.rs`);
   token 存于本机 vault(`get_sync_token`)。服务端自证的 `SYNC_TOKEN` 由运维在 donut-sync 侧生成。
3. 引擎:`sync/engine.rs::create_from_settings` 三分支——账号自有服务器(需登录+cloudBackup+官方 API 签发的 server-sync token,保持原样)→ Donut 云(登录态)→ **回退到 `settings.sync_server_url` + SYNC_TOKEN(未登录可用)**。
4. 调度器 `sync/scheduler.rs::sync_target_exists`、资料开关 `set_profile_sync_mode`(`engine.rs:4230+`)也已识别自托管配置。
5. 前端 `app/page.tsx::syncUnlocked = cloudBackup || selfHostedSyncConfigured`、`profile-sync-dialog` 的
   `isCloudSyncEligible || hasSelfHostedConfig` 已把自托管通路算作可用;社区模式下 `SyncConfigDialog`
   默认落在 Self-Hosted tab。
6. 边界:上游设计为"登录态下禁止写入自托管配置"(`SELF_HOSTED_REQUIRES_LOGOUT`),保持不变;
   `account_sync_server_url`(自有服务器,走官方 API 令牌校验)属于官方云链路,不改。

---

## 5. 测试与验证

| 层 | 命令 | 覆盖 |
| --- | --- | --- |
| Rust 单元 | `cd src-tauri && cargo test --lib community cloud_auth::tests settings_manager::tests` | 社区集内容、服务端优先、非社区回退、settings 默认值 |
| 前端单元 | `pnpm test:entitlements`(即 `node --test src/lib/entitlements.test.mjs`) | 前端同口径:未登录社区集、服务端原样、免费账号不放开 |
| i18n 一致性 | `pnpm test:i18n-parity` | 新增键在 11 个 locale 全量存在 |
| 类型检查 | `pnpm lint:js`(biome + tsrs --noEmit) | 新增组件/类型 |

---

## 6. 已知边界与残余

- Wayfern 引擎(闭源二进制)仍会按**官方 token** 校验引擎侧能力(跨 OS 身份、创建配额);社区模式不触碰、
  不伪造。无 token 时引擎按其默认策略工作,本地自动化/CDP 不受影响。
- `mcp_server.rs::stale_plan_token_refusal` 的文案(计划 token 过期)在社区模式极端失败路径下仍可能出现,
  仅为诊断信息,不影响放开的本地工具。
- 未登录社区安装的 `profileLimit` 展示为 0/不展示;实际配额以引擎为准。
- 官方云账户照常可用:登录后服务端下发的 entitlements 原样生效,包括其 Pro/Team 能力与计费入口。
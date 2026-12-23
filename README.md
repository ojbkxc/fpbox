# fpbox (Fingerprint Box)

fpbox 是基于 [Donut Browser](https://github.com/donutbrowser/donutbrowser) 的独立二次开发产品线，面向需要**本地 / 自托管**能力的多账号指纹浏览器场景。它在保留上游工作方式的同时，把团队协作、远程控制、自动化、Cookie Bot、Agent/Routine 等能力做成可自托管的本地实现，并默认以**社区模式**运行，不依赖 Donut 官方云服务。

- 代码仓库：<https://github.com/ojbkxc/fpbox>
- 发布与下载：<https://github.com/ojbkxc/fpbox/releases>
- 上游来源：[donutbrowser/donutbrowser](https://github.com/donutbrowser/donutbrowser)（基线 `v0.37.3` / `d1ec586f`，版权与来源声明原样保留）
- 许可证：[AGPL-3.0](LICENSE)
- 独立化说明：[docs/FORK.md](docs/FORK.md)

## 安装

从 [fpbox Releases](https://github.com/ojbkxc/fpbox/releases) 下载最新安装包（Windows 为 `Donut_<version>_x64-setup.exe`，同页附 `SHA256SUMS.txt`），校验 SHA-256 后安装。

```powershell
Get-FileHash .\Donut_<version>_x64-setup.exe -Algorithm SHA256
```

当前维护与验证以 Windows 构建为主；Linux/macOS 的既有构建配置保留在上游基线中，未经本产品线独立验证。安装包目前**未签名**，Windows SmartScreen 可能提示未知发布者。

## 社区模式

`settings.json` 中的 `community_mode` 默认 `true`。未登录官方账号时，社区模式开放**本地已实现**的能力，同时**不伪造任何官方云鉴权**：

- 本地 REST API 与 MCP 自动化（含本地限流）
- 本地 Cookie Bot 宿主
- 本地 Agent 任务与 Routine 调度
- 本地远程控制：自托管 `fpbox-relay` + `fpbox-hostd` 与本地 MCP bridge
- 自托管同步与本地团队身份（`donut-sync`，见下）
- 社区模式应用更新：只检查 fpbox 自己的 GitHub Releases

必须由 Donut 官方云签发的资源（官方云主机、官方云代理、官方套餐能力、Wayfern 引擎的官方跨 OS 指纹校验等）保持关闭；已登录官方账号时仍按官方服务端下发的 entitlements 原样运行。将 `community_mode` 设为 `false` 并重启即可回退到上游门控语义。

## 自托管服务

### donut-sync：同步与本地团队

`donut-sync/` 提供对象同步服务，并支持 `SYNC_AUTH_MODE=local` 的**单团队本地身份**模式（不调用 Donut API）：

- 邮箱 + Argon2id 密码；`POST /v1/auth/bootstrap` 或宿主机 `donut-sync create-owner` 创建首个 owner；邀请注册
- RS256 access JWT（`GET /v1/auth/jwks`）与旋转 refresh token（30 秒 grace、重放吊销）
- `owner/admin/member/launcher` 角色、组访问控制、成员/邀请管理
- 团队活动流 `GET/POST /v1/team/activity`、`GET /v1/team/activity.csv`；支持 `SYNC_ACTIVITY_RETENTION_DAYS` 定时清理或 `donut-sync prune-activity --days N`
- 活跃资料锁列表 `GET /v1/locks`；`/readyz` 报告 `"mode": "local"`
- 团队记录存放在 bucket 的 `_team/` 前缀下（条件写）；设置 `SYNC_AT_REST_KEY` 时同样密封

变量、端点和行为详见 [`donut-sync/README.md`](donut-sync/README.md) 与 [`donut-sync/.env.example`](donut-sync/.env.example)。

### fpbox-relay 与 fpbox-hostd：本地远程控制 / MCP 桥

`services/` 下是三个独立 crate：`relay-protocol`（协议与帧向量）、`fpbox-relay`（控制面，REST/SSE、配对与 SQLite 持久化）和 `fpbox-hostd`（出站宿主，注册及 CDP 中继）。它们让本地团队在没有官方云主机的情况下，使用一次性配对码把本机或自建主机接入远程会话与 MCP 桥。各 crate 的 README 与 `docs/community/selfhosted-services-design.md` 有部署与协议说明。

## 应用更新器

- **社区模式**：手动与周期检查都只访问 fpbox 的 GitHub Releases API（`https://api.github.com/repos/ojbkxc/fpbox`），不访问 `api.donutbrowser.com/api/app-releases`，也不拉取 `donutbrowser/donutbrowser` 的 release。更新包仍要求 `SHA256SUMS.txt`（并交叉校验 GitHub 资产 digest）后才安装。
- **官方模式**（`community_mode=false`）：沿用上游行为（GitHub 仓库 + Donut 发布副本）。

## 构建

完整环境与步骤见 [`BUILD.md`](BUILD.md)。常用入口（仓库根目录）：

```bash
pnpm install
pnpm build            # 前端产物 dist/
pnpm tauri build      # 完整桌面安装包（Windows 为 NSIS）
cd src-tauri && cargo build   # 仅编译 Rust 后端
```

`donut-sync/` 与 `services/*` 各自有独立 `Cargo.toml`；本机测试 `donut-sync` 时，集成测试需要 `127.0.0.1:8987` 的 rclone S3 服务；Windows 本地须加 `--vfs-cache-mode off`（见 `donut-sync/README.md`）。

**官方云路径默认不编译**：默认构建（无 `official-cloud` Cargo feature）不包含 Donut 官方云客户端路径（官方账户登录、云端 routine 的在线调用与调度、官方加密聊天同步、官方云中继/同步分支），相关调用在运行期返回 `OFFICIAL_CLOUD_DISABLED`，命令与前端契约不变。需要官方云客户端时加 `--features official-cloud`（如 `pnpm tauri build --features official-cloud`）。详见 [`docs/FORK.md`](docs/FORK.md) §7.0。

**字体包默认精简**：在已验证的 Windows 宿主上，Wayfern 字体包会自动简化为只保留 Windows 包（安装包内约 3.4GB 的多 OS 字体多为冗余），设置里的 `wayfern_auto_slim`（默认开）可关闭；不满足安全条件或未验证时一律不删。详见 [`docs/FORK.md`](docs/FORK.md) §7.2。

## 已知限制与外部网络依赖

- **Wayfern 引擎**：版本清单 `https://donutbrowser.com/wayfern.json` 与浏览器下载 `https://download.wayfern.com/` 仍来自上游，是下载/更新 Wayfern 的功能必需依赖（已安装的 Wayfern 可离线启动）；社区模式未镜像该清单。Wayfern 的官方跨 OS 指纹仍受官方 token 限制。
- **GeoIP 数据库**：通过 GitHub Releases 从 `P3TERX/GeoLite.mmdb` 获取（代理定位与地理检查的功能必需依赖）。
- **DNS 屏蔽列表**：来源为 `raw.githubusercontent.com` 的 `hagezi/dns-blocklists-legacy`。应用**启动时不下载**；运行满 12 小时后，后台每 12 小时刷新一次缓存（与是否使用屏蔽列表无关，缓存已过期则会下载）。
- **扩展安装/更新**：仅在用户操作时访问 Chrome Web Store（`clients2.google.com`）。
- **社区模式应用更新**：只查 `ojbkxc/fpbox` 的 GitHub Releases；未鉴权 GitHub API 有每 IP 每小时 60 次的限制，且没有 Donut 云副本兜底；Release 缺少 `SHA256SUMS.txt` 时更新会按设计拒绝。
- **社区模式反馈**：社区模式下应用内反馈不会发送到 Donut 云（返回 `FEEDBACK_COMMUNITY_MODE`，界面提供 "Open fpbox Issues" 按钮），请到 [fpbox GitHub Issues](https://github.com/ojbkxc/fpbox/issues) 提交；MCP 的 `send_feedback` 同样被拒绝并提示该 Issues 地址，`get_diagnostics` 的排障指引（playbook）指向 fpbox 仓库。将 `community_mode` 设为 `false` 才会恢复上游发送行为。
- **官方云功能**：社区模式不提供官方云主机、官方云代理、官方套餐与官方云备份；跨 OS 官方指纹校验依赖 Wayfern 上游。详见 [`docs/entitlement-gates.md`](docs/entitlement-gates.md)。
- **远程宿主**：`fpbox-hostd` 不携带 Wayfern 引擎身份文档，远程主机中的指纹保真度受限；relay/hostd 为单进程单实例实现。
- **donut-sync 本地团队**：每个服务一个团队；未实现 OIDC 与 `/v1/auth/sessions` 列表；本地锁列表、邀请管理与账号改密 UI 已随团队协作补齐。
- **安装包**：未代码签名；Windows 上安装前请校验 SHA-256。

## 文档索引

- [`BUILD.md`](BUILD.md)：构建、工具链与打包
- [`docs/FORK.md`](docs/FORK.md)：独立化说明、分支约定与 AGPL 义务
- [`docs/entitlement-gates.md`](docs/entitlement-gates.md)：社区模式门控清单
- [`docs/community/selfhosted-services-design.md`](docs/community/selfhosted-services-design.md)：自托管服务设计与实现状态
- [`donut-sync/README.md`](donut-sync/README.md)：同步服务与本地团队
- [`services/hostd/README.md`](services/hostd/README.md)：宿主端部署与限制
- 各阶段独立验证记录（`W3-VERIFICATION.md` ~ `W6-VERIFICATION.md`、`VERIFICATION.md`、`RELEASE-VERIFICATION.md`）随发布归档，不随源码仓库提交

## 许可与来源

本项目以 **GNU Affero General Public License v3.0** 发布，见 [`LICENSE`](LICENSE)。上游 Donut Browser 的版权声明（`Copyright (C) 2025 zhom@github`）与来源链接保留；二次开发与再分发须遵守 AGPL-3.0 义务（详见 [`docs/FORK.md`](docs/FORK.md)）。

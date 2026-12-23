# FORK.md — 独立二次开发产品线说明

本仓库（[ojbkxc/fpbox](https://github.com/ojbkxc/fpbox)）是 [donutbrowser/donutbrowser](https://github.com/donutbrowser/donutbrowser)（上游）的 fork，自 2026-12-11 起从上游脱离，转为**独立二次开发产品线**（fpbox / Fingerprint Box），不再跟随上游发版节奏。

- 上游基线：`v0.37.3`（commit `d1ec586f`）；其后全部改动在本仓自主演进（社区模式 W0–W6、本地/自托管服务、文档与发布流程）
- 开发基线分支：**单一 `main`**（原 `community` 分支已删除，历史提交已并入 `main`）
- 当前版本线与发布：见 `main` 上的版本提交与 [Releases](https://github.com/ojbkxc/fpbox/releases)（校验和由 `.github/scripts/release-checksums.sh` 生成并测试于 `release-checksums.test.mjs`；本地构建与打包步骤见根目录 `BUILD.md`，更新器只查本仓 Releases 的 `SHA256SUMS.txt` 与资产 digest）
- 许可证：AGPL-3.0（见仓库根目录 `LICENSE`，版权声明 `Copyright (C) 2025 zhom@github` 原样保留）

## 1. 定位

- 本仓库是独立产品线，不向上游提交 PR，也不以"同步上游"为日常目标。
- 所有新功能、修复、构建配置均在本仓自主演进；上游只作为历史来源与可选参考。
- 产品名称对外使用 fpbox；包名与标识暂保持 `donutbrowser` / `com.donutbrowser`，以避免既有数据目录迁移。

## 2. AGPL-3.0 义务（必须遵守）

DonutBrowser 以 GNU Affero General Public License v3.0 发布，二次开发与再分发必须满足：

1. **保留 `LICENSE` 文件**，不得删除或替换；保留源码文件中的版权与来源声明（包括上游版权头）。
2. 本仓及衍生作品**继续以 AGPL-3.0 授权**对外提供，新增源文件同样适用 AGPL-3.0。
3. 向用户分发安装包（二进制）时，**必须同时提供对应完整源码**（本仓库即为源码出口），
   且不得附加与 AGPL 冲突的额外限制。
4. 通过网络向用户提供服务（AGPL 第 13 条）时，应向使用者提供获取对应源码的方式
   （例如在"关于/设置"页或官网放置源码仓库链接）。
5. 修改文件时建议在提交信息中说明改动来源；不要移除上游版权声明以规避义务。

## 3. 不再自动同步上游的决定

- `upstream` remote 已移除；本仓**不自动合并/变基上游分支**。
- 如确需参考上游某次改动（临时、只读）：

  ```bash
  # 临时添加只读上游（fetch 后立刻删除，避免误推到上游）
  git remote add upstream https://github.com/donutbrowser/donutbrowser.git
  git fetch upstream --no-tags
  # 查看/摘取需要的提交（cherry-pick 或 git show 手工移植）
  git log --oneline upstream/main -20
  git remote remove upstream        # 用完立即移除
  ```

- **禁止**向 `upstream` push（包括 `git push upstream ...`）；`origin` 指向本产品线仓库。
- 上游 CI/发布流水线在本仓已禁用自动触发（见第 6 节），不要随意恢复。

## 4. 分支与提交约定

| 分支 | 用途 |
| --- | --- |
| `main` | 唯一主线；本地/自托管能力与发布均从 `main` 演进 |
| `feature/*` / `fix/*` | 可选短生命周期分支，从 `main` 切出，完成后合并回 `main` 并删除 |

> 旧文档中的 `community` 分支已删除；`main` 同时承担开发与发布，不再保留长期平行分支。

提交约定：

- 提交信息用祈使句（`feat: ...` / `fix: ...` / `docs: ...` / `chore: ...`），说明"为什么"。
- 只提交自己任务的改动：多人共用工作树时用 `git add <具体路径>`（逐文件 pathspec），
  **禁止** `git add -A` 扫入他人改动。
- **禁止** `git reset --hard` / `git checkout --` / `git restore` / `git clean` / 强推；
  这些命令会破坏同树其他成员的未提交工作。
- 提交前与共享工作树的其他成员互发暂停窗口，避免共享 index / 钩子并发。
- 不提交构建产物：`node_modules/`、`dist/`、`src-tauri/target/`、`.flatpak-builder/` 等（已在 `.gitignore`）。
- 版本号单一事实源：`package.json`、`src-tauri/tauri.conf.json`、`src-tauri/Cargo.toml`、`src-tauri/Cargo.lock`（仅 `donutbrowser` 包）与 `CHANGELOG.md` 同步更新，由独立发布流程处理。

## 5. 构建入口

前置依赖与完整步骤见仓库根目录 [`BUILD.md`](../BUILD.md)。常用命令（仓库根目录）：

```bash
pnpm install            # 安装前端依赖（pnpm workspace）
pnpm build              # 前端产物 dist/（vite）
pnpm tauri build        # 完整桌面安装包（Windows: NSIS，产物 Donut_<version>_x64-setup.exe）
cd src-tauri && cargo build   # 仅编译 Rust 后端
```

- 工具链基准：Node 26（`.node-version`，24 可用作退路）、pnpm 12.26.0（`package.json#packageManager`）、
  Rust stable、Tauri CLI 2.12.x（`@tauri-apps/cli` 由 pnpm 提供，无需全局安装）。
- Windows 需要 MSVC 工具链（`stable-x86_64-pc-windows-msvc`）与 WebView2 Runtime；
  安装包目标由 `src-tauri/tauri.conf.json` 的 `bundle.targets` 决定（Windows 为 `nsis`）。
- 本机可通过 `/e/tools/xwin-env.sh` 注入 MSVC 交叉环境；详见 `BUILD.md`。

## 6. 已禁用自动触发的上游发布流水线

以下 workflow 文件保留（便于将来独立发版参考），但自动触发已改为仅手动
`workflow_dispatch`（或保留 CI 校验触发），避免误发布到上游的发布通道
（GitHub Release / R2 `download.wayfern.com` / Snap / Flatpak / Docker Hub / Telegram 公告）：

| 文件 | 原自动触发 | 处理 |
| --- | --- | --- |
| `.github/workflows/release.yml` | push tag `v*` | 仅手动 dispatch |
| `.github/workflows/rolling-release.yml` | push `main`（nightly 滚动发布） | 仅手动 dispatch |
| `.github/workflows/publish-repos.yml` | `workflow_run: Release`（Linux 仓库发布到 R2） | 仅手动 dispatch |
| `.github/workflows/publish-snap.yml` | `workflow_run: Release`（Snap 发布） | 仅手动 dispatch |
| `.github/workflows/publish-sidecars.yml` | push `main`（sidecar 发布到 R2） | 仅手动 dispatch |
| `.github/workflows/release-notes-generator.yml` | `workflow_run: Release` | 仅手动 dispatch |
| `.github/workflows/notify-telegram.yml` | `workflow_run: Release`（Telegram 公告） | 仅手动 dispatch |
| `.github/workflows/docker-sync.yml` | push `main`（Docker Hub 镜像发布） | 仅 workflow_call / 手动 |
| `.github/workflows/linux-packages.yml` | push `main`（flatpak/snap/deb 构建，`release-tag` 时上传发布） | 取消 push 自动触发，保留 PR 校验与手动；发布仅由显式 `release-tag` 调用 |

这些 workflow 内部仍有 `github.repository == 'donutbrowser/donutbrowser'` 的 job 级守卫，
在新独立仓中即使手动触发也不会向错误仓库发布（守卫会跳过 job）；将来搭建独立发布流程时，
需整体替换为新仓库的目标与凭据，而不是简单删除守卫。

> 注意：fork 仓库默认不运行 workflow；若在 GitHub 上手动启用 Actions，请先确认上述禁用未被撤销。

## 7. 社区/自托管能力模式（当前状态）

### 7.0 官方云路径的编译期裁剪（`official-cloud` Cargo feature）

本 fork 的默认构建（`pnpm tauri build` / `cargo build`）**不编译官方云客户端路径**：`src-tauri/Cargo.toml` 的
`default = ["custom-protocol"]` 不含 `official-cloud`，该 feature 默认关闭。被裁掉的是"只对 Donut 官方云根
`api.donutbrowser.com` 说话"的代码：

- `cloud_auth.rs`（官方账户/登录/设备码/额度/官方 Wayfern token/官方云代理/官方云备份与同步 token，3125 行）→ feature off
  时由同模块的 `cloud_auth_community.rs` stub 接管（548 行）：类型与命令面不变，本地能力仍工作，凡触达官方云的调用返回
  `OFFICIAL_CLOUD_DISABLED`；
- `agent_tasks/cloud.rs`（843 行）仍参与编译（Routine 等类型与本地调度共用），但 `call_with` 的云端 wire 调用、`report_run`
  的上报体、`claim_fires` 等只在 `official-cloud` 下启用；`agent_tasks/schedule.rs` 的云调度 loop 在 feature off 下为 no-op
  （本地 routine 由 `local_agent::scheduler` 调度）；
- `agent_tasks/chat_sync/*`（官方加密聊天同步，非测试/非 e2e 生产构建 1869 行）→ feature off 由 `agent_tasks/chat_sync_stub.rs`
  （68 行）接管（本地安装返回未锁定，其余返回 `OFFICIAL_CLOUD_DISABLED`）；
- `cookie_bot.rs` 的官方云中继段、`sync/engine.rs` 的官方云同步分支，以及若干仅官方云使用的辅助函数（社区构建下以
  `allow(dead_code)` 标注）。

命令面、REST、MCP 注册与前端契约不变：社区构建下这些命令仍然注册，只是对官方云调用返回 `OFFICIAL_CLOUD_DISABLED`，
前端据此走本地/自托管分支，不会因命令缺失而崩。`mcp_only_commands` 中 `cloud_get_wayfern_token` / `cloud_refresh_wayfern_token`
的社区门控逻辑保留（见 `entitlement-gates.md` §4-5）。

**恢复官方云客户端**：`cargo build --features official-cloud`（或 `pnpm tauri build --features official-cloud`）；e2e 应用
`e2e/app/Cargo.toml` 主动启用 `["e2e", "official-cloud"]`，以便官方聊天同步/云调度用例继续覆盖原路径。裁剪后社区生产构建
净少编译约 4.4k 行客户端代码（`cloud_auth.rs` 3125 → stub 548 净 2577；`agent_tasks/chat_sync/*` 1869 → stub 68 净 1801）；
安装包体积主要由 Wayfern 内核与字体包决定，feature 裁剪对二进制体积影响较小，主要节省编译时间与依赖面。

### 7.1 社区/自托管能力模式

本 fork 构建默认启用**社区模式**（`settings.json` → `community_mode`，默认 `true`）：未登录/无云状态不再把
本地已实现的能力锁在官方云套餐后面，同时**不伪造任何官方云鉴权**。

- 单一入口：后端 `cloud_auth.rs::entitlements()`（feature off 时为 `cloud_auth_community.rs`）/ 前端 `src/lib/entitlements.ts::getEntitlements()`。
  已登录时服务端下发的 entitlements 永远原样生效（社区模式不修改、不增补）；只有未登录安装拿到社区能力集。
- 已落地的本地/自托管能力：
  - 本地 REST API / MCP 自动化与其限流；
  - 本地 Cookie Bot 宿主（W3）；
  - 本地 Agent 任务与 Routine 调度（W4）；
  - 自托管远程控制与会话：`services/{relay-protocol,relay,hostd}`（W5）；
  - 自托管同步与**本地团队身份/成员/角色/活动/锁**（W6，`donut-sync` `SYNC_AUTH_MODE=local`）；
  - 社区模式应用更新只查 fpbox GitHub Releases（W7）。
- 保持关闭（只能由上游/官方云提供或官方 token 校验）：官方跨 OS 指纹（Wayfern 引擎 `planRequired` 校验）、官方云租用主机、官方云代理、官方云备份与官方云账户功能等。完整门控清单见 [`entitlement-gates.md`](entitlement-gates.md)（其中部分"只能官方云"项已在 W3–W6 落地本地/自托管替代，以代码与 `W*-VERIFICATION.md` 为准）。
- 回退：把 `community_mode` 置 `false` 并重启即恢复上游门控，无需改代码。
- 启动后台请求审计（W7）：社区模式下应用更新不再访问 `api.donutbrowser.com/api/app-releases` 或上游 GitHub 仓库；Wayfern 版本清单（`donutbrowser.com/wayfern.json`）与下载（`download.wayfern.com`）、GeoIP（GitHub `P3TERX/GeoLite.mmdb`）、DNS 屏蔽列表（`raw.githubusercontent.com/hagezi/...`）与 Chrome 扩展更新（Chrome Web Store）属功能依赖或在用户使用/定时任务时访问，保留并在根目录 `README.md` 已知限制中列明。

### 7.2 Wayfern 字体包默认精简（自动 slim）

在**已验证的 Windows 宿主**上（Wayfern `158.0.8127.39`，`windows -> win11` 映射已实测字体度量与 canvas 哈希一致），应用会在安全触发点把 `wayfern_fonts/` 精简为只保留 Windows 包：启动后一次、打开字体包设置页时、以及 Wayfern 内核下载完成后。省下下载内 3.4GB 左右字体包中的多 OS 部分。

- 只在全部条件满足时才删：宿主 Windows、绑定版本已验证、Wayfern 未运行、所有 profile 指纹 OS 为 windows/未设、所需包存在；任一不满足则记录 `blocked reason`（`wayfern_running` / `version_unverified` / `host_unverified` / `unverified_os_in_use` / `required_pack_missing`）并**不删任何包**。
- 设置开关 `wayfern_auto_slim`（默认 `true`，`app_settings.json`）关掉后完全不自动精简，所有包保留。
- 幂等：已 slim 的安装再次检查是空操作；不会动 Wayfern 运行时；不会自动删新下载内核。恢复仍用手动的 "restore"（重下完整包）。缺包时按 `WAYFERN_FONT_PACK_MISSING` 在创建/编辑/启动处拒绝，前端给恢复指引。

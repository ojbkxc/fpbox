# FORK.md — 独立二次开发产品线说明

本仓库是 [donutbrowser/donutbrowser](https://github.com/donutbrowser/donutbrowser)（上游）的
fork，自 2026-12-11 起从上游脱离，转为**独立二次开发产品线**，不再跟随上游发版节奏。

- 上游基线：`v0.37.3`（commit `d1ec586f`）
- 开发基线分支：`community`（从 `main` 创建）
- 许可证：AGPL-3.0（见仓库根目录 `LICENSE`，版权声明 `Copyright (C) 2025 zhom@github` 原样保留）

## 1. 定位

- 本仓库是独立产品线，不向上游提交 PR，也不以"同步上游"为日常目标。
- 所有新功能、修复、构建配置均在本仓自主演进；上游只作为历史来源与可选参考。
- 产品名称、包标识等是否更名由产品决策；在更名前，保持 `com.donutbrowser` 标识以避免数据目录迁移。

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
  # 临时添加只读上游（fetchtopic 后立刻删除，避免误推到上游）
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
| `main` | 与上游 `v0.37.3` 对齐的历史基线，保持只读参照 |
| `community` | 本产品线开发基线；日常开发从此拉分支、合入此分支 |
| `feature/*` / `fix/*` | 特性/修复分支，从 `community` 切出，完成后合并回 `community` |

提交约定：

- 提交信息用祈使句（`feat: ...` / `fix: ...` / `docs: ...` / `chore: ...`），说明"为什么"。
- 只提交自己任务的改动：多人共用工作树时用 `git add <具体路径>`（逐文件 pathspec），
  **禁止** `git add -A` 扫入他人改动。
- **禁止** `git reset --hard` / `git checkout --` / `git restore` / `git clean` / 强推；
  这些命令会破坏同树其他成员的未提交工作。
- 不提交构建产物：`node_modules/`、`dist/`、`src-tauri/target/`、`.flatpak-builder/` 等（已在 `.gitignore`）。
- 发版 tag 与 `package.json` / `src-tauri/tauri.conf.json` / `src-tauri/Cargo.toml` 版本号保持单一事实源，
  由独立发布流程处理（当前上游 Release 流水线已禁用自动触发）。

## 5. 构建入口

前置依赖与完整步骤见仓库根目录 [`BUILD.md`](../BUILD.md)。常用命令（仓库根目录）：

```bash
pnpm install            # 安装前端依赖（pnpm workspace）
pnpm build              # 前端产物 dist/（vite）
pnpm tauri build        # 完整桌面安装包（Windows: NSIS）
cd src-tauri && cargo build   # 仅编译 Rust 后端
```

- 工具链基准：Node 26（`.node-version`，24 可用作退路）、pnpm 12.26.0（`package.json#packageManager`）、
  Rust stable、Tauri CLI 2.12.x（`@tauri-apps/cli` 由 pnpm 提供，无需全局安装）。
- Windows 需要 MSVC 工具链（`stable-x86_64-pc-windows-msvc`）与 WebView2 Runtime；
  安装包目标由 `src-tauri/tauri.conf.json` 的 `bundle.targets` 决定（Windows 为 `nsis`）。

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

## 7. 社区/自托管能力模式（entitlement 门控）

本 fork 构建默认启用**社区模式**（`settings.json` → `community_mode`，默认 `true`）：未登录/无云状态不再把
本地已实现的能力锁在官方云套餐后面，同时**不伪造任何官方云鉴权**。

- 单一入口：后端 `cloud_auth.rs::entitlements()` / 前端 `src/lib/entitlements.ts::getEntitlements()`。
  已登录时服务端下发的 entitlements 永远原样生效（社区模式不修改、不增补）；只有未登录安装拿到社区能力集。
- 放开（本地实现）：本地 REST API / MCP 自动化（`browserAutomation`）与其限流（100 次/小时）。
- 自托管：资料备份走官方支持自助部署的 `donut-sync/`（配置入口：同步设置 → Self-Hosted，
  `sync_server_url` + `SYNC_TOKEN`），未登录即可用。
- 保持关闭（只能官方云）：跨 OS 指纹（Wayfern 引擎凭官方 token 校验）、Cookie Bot、远程会话/远程控制、
  团队、云端定时任务、agent 及其集成、云代理与设备管理。相关 UI 给出中英文提示（`community.*` i18n 键）。
- 回退：把 `community_mode` 置 `false` 并重启即逐字节恢复上游门控，无需改代码。

完整门控清单与三分类（本地可解锁 / 可自托管 / 只能官方云）见 [`docs/entitlement-gates.md`](entitlement-gates.md)。

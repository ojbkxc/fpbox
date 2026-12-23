# BUILD.md — Windows 构建指南（独立产品线）

本文件记录在 **Windows x64、无管理员权限、无 Visual Studio** 的机器上，从源码构建
DonutBrowser（本 fork）并产出 NSIS 安装包的完整方法。方案与上游 CI（`windows-latest` +
`--target x86_64-pc-windows-msvc`）保持相同的 MSVC ABI，仅链接器/编译器来源不同
（便携 LLVM `clang-cl` + `lld-link` + xwin 提供的 MSVC CRT/SDK，而非 VS Build Tools）。

## 0. 工具链基准（从 CI 配置提取）

| 组件 | 版本 | 来源 |
| --- | --- | --- |
| Node.js | **26**（本机 26.15.0） | `.node-version` / `.nvmrc`、`flake.nix`（26 无包时回退 24）、CI `node-version-file: .node-version` |
| pnpm | **12.26.0** | `package.json#packageManager`、CI `pnpm/action-setup`（读取 packageManager） |
| Rust | stable（本机 1.100.0） | CI `dtolnay/rust-toolchain@stable` |
| Rust host/target | `x86_64-pc-windows-msvc` | CI release 矩阵 `args: "--target x86_64-pc-windows-msvc"` |
| Tauri CLI | `@tauri-apps/cli` 2.12.6（由 pnpm 提供，无需全局安装） | `package.json#devDependencies` |
| Bundler | NSIS（`tauri.conf.json` → `bundle.targets` 含 `nsis`） | `src-tauri/tauri.conf.json` |
| WebView2 | Runtime 已随系统（本机 158.x） | Windows 10/11 通常预装；缺失时安装 Evergreen Runtime |

> 上游 CI 使用 MSVC 自带的 `link.exe`；本机没有 VS Build Tools 且无管理员权限，
> 因此采用 **cargo-xwin + 便携 LLVM** 提供等价 MSVC 工具链（见第 3、4 节）。

## 1. 本机一次性准备（无管理员权限可行）

安装路径可自定，以下为本机实测路径（`E:\tools`）：

1. **Node 26 + pnpm 12.26.0**
   ```bash
   # 下载 https://nodejs.org/dist/v26.15.0/node-v26.15.0-win-x64.zip 解压到 E:\tools\node-v26.15.0-win-x64
   cd /e/tools/node-v26.15.0-win-x64 && ./npm.cmd install -g pnpm@12.26.0
   ```
2. **Rust MSVC 工具链**（已有 GNU 默认也不影响，构建时用 `RUSTUP_TOOLCHAIN` 切换）：
   ```bash
   rustup toolchain install stable-x86_64-pc-windows-msvc
   ```
3. **LLVM 23.1.7 便携版**（clang-cl / lld-link / llvm-lib / llvm-rc / libclang.dll）：
   - 来源：`https://github.com/llvm/llvm-project/releases/download/llvmorg-23.1.7/clang+llvm-23.1.7-x86_64-pc-windows-msvc.tar.zst`（约 275 MB）
   - 解压后放在 `E:\tools\clang+llvm-23.1.7-x86_64-pc-windows-msvc`（解压约 4.3 GB）
   - 用途：MSVC 目标编译（clang-cl）、链接（lld-link）、`libclang.dll`（winfsp-sys 的 bindgen 需要）
4. **cargo-xwin 0.24.2**（下载 MSVC CRT/SDK 并提供 `cargo xwin` 环境）：
   ```bash
   # 用宿主 GNU 工具链编译安装它自身即可（需要 C 编译器，见下面的 w64devkit 说明）
   PATH="/e/tools/w64devkit/bin:$PATH" CC=gcc CXX=g++ AR=ar cargo install cargo-xwin --locked
   ```
5. **w64devkit**（可选，仅用于编译/修补本地 Rust 工具，例如 cargo-xwin 本身的 GNU 宿主构建）：
   - 来源：`https://github.com/skeeto/w64devkit/releases`（v2.12.0，自解压 7z），解压到 `E:\tools\w64devkit`
   - 注意：w64devkit 的 GCC 16 缺 `libgcc_eh.a`，若用它做 Rust GNU 宿主构建（如编译 cargo-xwin），
     需从 rustup sysroot 复制一份：
     ```bash
     SYSROOT="$(rustc --print sysroot)"
     cp "$SYSROOT/lib/rustlib/x86_64-pc-windows-gnu/lib/self-contained/libgcc_eh.a" \
        /e/tools/w64devkit/lib/gcc/x86_64-w64-mingw32/16.2.0/libgcc_eh.a
     ```
   - 项目本身构建（MSVC 路径）不需要它。

### 非管理员可行性证据

- 本机 `where link.exe` 只有 Git 的 coreutils `link`，无 MSVC 链接器；`C:\Program Files (x86)\Windows Kits` 不存在；
  `vswhere.exe` 不存在；`vs_buildtools.exe --quiet` 需要 UAC 提权，普通会话不可行。
- 本机 `net session` 返回“拒绝访问”（非管理员），但以上方案全程无需提权：
  - LLVM 为绿色解压包；
  - xwin 的 CRT/SDK 是下载到用户缓存的普通文件；
  - 唯一涉及特权的是“创建符号链接”，已用 **NTFS junction（目录联接，普通用户可建）** 与 copy 模式绕过（见第 4 节）。

## 2. 构建前的环境（Git-Bash 逐字执行）

在**仓库根目录**（`E:\github\donutbrowser`）执行（一次性把下面的内容落盘为
`E:\tools\xwin-env.sh` 亦可，之后每次 `source /e/tools/xwin-env.sh` 即可）：

```bash
export PATH="/e/tools/node-v26.15.0-win-x64:/e/tools/clang+llvm-23.1.7-x86_64-pc-windows-msvc/bin:/e/tools/w64devkit/bin:$PATH"
export LIBCLANG_PATH='E:\tools\clang+llvm-23.1.7-x86_64-pc-windows-msvc\bin'
export RUSTUP_TOOLCHAIN=stable-x86_64-pc-windows-msvc   # 关键：host 必须是 MSVC，见“已知坑”1
CYGPATH=$(command -v cygpath)
eval "$(cargo xwin env --target x86_64-pc-windows-msvc | grep -E '^(export|unset) ')"
export PATH="$("$CYGPATH" -pu "$PATH")"                 # xwin 输出的是 Windows 分号 PATH，转回 bash 冒号格式
unset CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUNNER WINEDEBUG   # 否则 cargo test 会尝试用 wine 跑测试
export CARGO_BUILD_TARGET=x86_64-pc-windows-msvc        # plain cargo 默认走 MSVC 目标
```

说明：
- 首次执行 `cargo xwin env` 会下载 MSVC CRT/SDK（合计约 1.3 GB 下载、缓存约 2.2 GB），之后离线复用；
  命中缓存时仍会打印 `Downloading MSVC CRT...` 横幅并做校验，属正常现象。
- 本环境同样适用于 **pre-commit 钩子**：lint-staged 里的 `cargo clippy --all-targets --all-features -- -D warnings`
  与 `cargo test --lib` 会继承当前 shell 环境，因此提交前必须先在执行 `git commit` 的同一 shell 里跑完上面这段。
- 如果 `cargo xwin env` 输出的前几行夹带 `为 ... 创建的联接`（junction 创建成功提示）或
  `warning: skipping versioned SDK link ...`（链接已存在，跳过；无影响），用上面的
  `grep -E '^(export|unset) '` 过滤即可。
- 已实测：在全新 shell 里 source 上述环境后，`rustc` 的 host 为 `x86_64-pc-windows-msvc`，
  `clang-cl`/`lld-link` 可见，MSVC hello world 可完成真实链接并运行。

## 3. 构建步骤

```bash
cd /e/github/donutbrowser

# 1) 前端依赖（CI 同款冻结锁文件）
pnpm install --frozen-lockfile

# 2) 冒烟：Rust 后端类型检查（跑全部 build script：winfsp bindgen、tauri-build、aws-lc 等）
cd src-tauri && cargo check --lib && cd ..

# 3) 前端产物（可单独验证；pnpm tauri build 也会自动跑）
pnpm build          # → dist/

# 4) 完整安装包（beforeBuildCommand 会自动：编译 donut-proxy 后端 sidecar(xray 下载)、pnpm build）
#    注意：beforeBuildCommand 里的 `cargo build --bin donut-proxy` 不带 --target（TARGET=host 时脚本不追加），
#    产物落在 target/release；而 tauri 主构建带 --target，落在 target/<triple>/release。
#    若 shell 里设置了 CARGO_BUILD_TARGET，会把前者的产物也重定向到 target/<triple>/release，
#    导致 copy-proxy-binary.mjs 找不到文件——因此打包前必须 unset：
unset CARGO_BUILD_TARGET
export TARGET=x86_64-pc-windows-msvc   # copy-proxy-binary.mjs 通过该 env 选择目标三元组
# 发版构建必须带 STABLE_RELEASE（与 CI release.yml 一致）：build.rs 据此把版本戳写成
# `v<package.json 版本>`（例如 v0.38.0），更新器才会按稳定通道工作。不要设置 BUILD_TAG /
# GITHUB_SHA（会变成 nightly-*）。release profile 下即使未设置也会回退为 `v<版本>`，
# 但显式导出可保证行为与 CI 相同：
export STABLE_RELEASE=true
pnpm tauri build --target x86_64-pc-windows-msvc
```

`pnpm tauri build` 的 `beforeBuildCommand`（见 `src-tauri/tauri.conf.json`）依次执行：

1. `pnpm copy-proxy-binary:release` → `cargo build --release --bin donut-proxy --target $TARGET`，
   把 `donut-proxy.exe` 复制到 `src-tauri/binaries/donut-proxy-x86_64-pc-windows-msvc.exe`；
   并通过 `src-tauri/download-xray.mjs` 下载 **Xray-core v26.3.27**（GitHub Releases，SHA256 校验，
   缓存到 `src-tauri/binaries/xray-x86_64-pc-windows-msvc.exe` + `.source.json`，命中缓存不联网）；
2. `pnpm build` → `dist/`。

随后 Tauri CLI 以 release 配置编译应用并调用 NSIS bundler。

> **Cargo feature `official-cloud`（默认关闭）**：社区/发布构建不编译 Donut 官方云客户端路径（`cloud_auth.rs` 换成社区 stub、
> 官方加密聊天同步换成 stub、云端 routine 的在线调用/调度与官方云中继/同步分支被 cfg 门控），凡触达官方云的调用在运行期
> 返回错误码 `OFFICIAL_CLOUD_DISABLED`；命令/REST/MCP 注册面与前端契约不变。默认 `cargo check --lib`、`cargo test --lib`、
> `pnpm tauri build` 均按 feature off 构建。需要官方云客户端时显式加 `--features official-cloud`（例如
> `cargo build --features official-cloud`、`pnpm tauri build --features official-cloud`）；e2e 应用在 `e2e/app/Cargo.toml` 主动启用
> `["e2e", "official-cloud"]`。详见 `docs/FORK.md` §7.0。pre-commit 钩子的 `cargo clippy --all-targets --all-features` 会同时
> 覆盖两种 feature 组合。

## 4. 本机必需的工具链补丁（机器级，不入库）

非管理员 Windows 无法创建符号链接（`os error 1314`：客户端没有所需的特权）。cargo-xwin 0.24.2
（内含 xwin 0.10.0）默认用符号链接拼装 CRT/SDK，本机对**已安装的 cargo-xwin 源码**打了两处本地补丁，
再 `cargo install --path` 重装：

1. `cargo-xwin-0.24.2/src/compiler/clang_cl.rs`
   - `SplatConfig { enable_symlinks: false, copy: true }`（由“符号链接拼装”改为“复制拼装”）；
   - Windows 上 `cache/clang-cl.exe` 由符号链接改为 `fs::copy`（一次复制，之后复用）。
2. `xwin-0.10.0/src/lib.rs` 的 `symlink_on_windows_too`
   - SDK 版本化目录（`sdk/include/10.0.26100 -> .`、`sdk/lib/10.0.26100 -> .`）在符号链接失败时
     回退为 `cmd /C mklink /J`（NTFS junction，普通用户可建）；junction 也失败才跳过并告警
     （构建不引用版本化目录时无影响）。

补丁位置：
- `%USERPROFILE%\.cargo\registry\src\index.crates.io-*\cargo-xwin-0.24.2\src\compiler\clang_cl.rs`
- `%USERPROFILE%\.cargo\registry\src\index.crates.io-*\xwin-0.10.0\src\lib.rs`

重装命令：
```bash
cd ~/.cargo/registry/src/index.crates.io-*/cargo-xwin-0.24.2
PATH="/e/tools/w64devkit/bin:$PATH" CC=gcc CXX=g++ AR=ar cargo install --path . --locked --force
```

**这些补丁属于机器环境，不得提交进仓库代码**；换机/重装 cargo-xwin 后需要重新打。

### 已知坑：xwin 缓存“半成品”与 DONE 标记

多轮下载失败/中断后，`%LOCALAPPDATA%\cargo-xwin\xwin` 可能处于半成品状态：`sdk/lib/um/x86_64`
缺 `kernel32.lib` / `synchronization.lib` 等核心导入库（store_libs 载荷未拼装）、`sdk/lib/ucrt/x86_64`
为空（ucrt.msi 未拼装），而旧的 `DONE` 标记会让 cargo-xwin 直接提前返回、不再补齐。

本机实测的修复方法（无需重新下载全部内容时也请按此顺序）：

```bash
# 1) 删除完成标记，强制重新校验/下载/拼装（缓存 dl 会被重建，约 1.3 GB）
rm -f "$LOCALAPPDATA/cargo-xwin/xwin/DONE"
# 2) 重新生成环境（当次会打印 Downloading MSVC CRT...，实测约 2 分钟完成拼装）
cd src-tauri && cargo xwin env --target x86_64-pc-windows-msvc >/dev/null
# 3) 验收：两个目录必须齐全
ls "$LOCALAPPDATA/cargo-xwin/xwin/sdk/lib/um/x86_64/kernel32.lib"
ls "$LOCALAPPDATA/cargo-xwin/xwin/sdk/lib/ucrt/x86_64/ucrt.lib"
```

若拼接时看到 `warning: skipping versioned SDK link ... (junction fallback failed)`（版本化目录
链接已存在时 `mklink /J` 报“文件已存在”，被补丁当作可跳过处理），不影响构建。

### 补充：资源编译器（RC）与 manifest 兼容

- `tauri-winres` / `embed-resource` 需要资源编译器 `rc.exe`：上游 CI 用 MSVC 自带 `rc.exe`，
  本机用 LLVM 的 `llvm-rc.exe`（rc 参数兼容）。环境文件中已设置：
  ```bash
  export RC='E:\tools\clang+llvm-23.1.7-x86_64-pc-windows-msvc\bin\llvm-rc.exe'
  export RC_x86_64_pc_windows_msvc="$RC"
  ```
  缺它时的报错：`Failed("Are you sure you have RC.EXE in your $PATH or ${RC_$TARGET} or $RC is set?")`。
- `src-tauri/build.rs`（上游代码）会同时发出 `/MANIFESTINPUT:app.manifest` 与
  `/MANIFEST:NO`（MSVC `link.exe` 容忍；`lld-link` 直接报
  `/manifestinput: requires /manifest:embed`）。环境变量把链接器指到本地小包装器：
  ```bash
  export CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER='E:\tools\lld-link-wrap.exe'
  ```
  包装器（源码 `E:\tools\lld-link-wrap.rs`，机器级、不入库）会展开 rustc 的
  `@linker-arguments` 响应文件（UTF-16LE）；**仅当 `/MANIFESTINPUT:` 与 `/MANIFEST:NO` 同时存在时**
  （bin 场景）去掉冲突的 `/MANIFEST:EMBED`、`/MANIFESTINPUT:*`、`/MANIFEST:NO` 后转发给真正的
  `lld-link`，bin 的清单仍由 tauri-winres 生成的 `resource.lib` 携带，与上游 `/MANIFEST:NO` 的意图一致。
  测试二进制只有 `/MANIFESTINPUT:`（无 `/MANIFEST:NO`），必须**保留**清单：否则 `cargo test --lib`
  会以 `STATUS_ENTRYPOINT_NOT_FOUND (0xc0000139)` 崩溃（comctl32 v6 manifest 缺失）。

## 5. 官方网络资源与规避方式

| 资源 | 何时需要 | 本机处理 |
| --- | --- | --- |
| crates.io / npm registry | `cargo`系 与 `pnpm install` | 走 `HTTPS_PROXY`（本机 `http://127.0.0.1:65178`），慢网会重试 |
| MSVC CRT/SDK（xwin） | 首次 `cargo xwin env` | 缓存于 `D:\Users\ex_mazy16\AppData\Local\cargo-xwin`（约 2.2 GB）；重试可能清缓存重下，网络差时多跑几次即可 |
| LLVM 便携包 | 一次性 | GitHub Releases 275 MB；用 `curl -C -` 断点续传（本机网络中途多次超时，续传完成） |
| Xray-core v26.3.27 | `copy-proxy-binary` 首次 | GitHub Releases，SHA256 固定；下载后缓存在 `src-tauri/binaries/`，重复构建不联网 |
| NSIS + 插件 | 首次 bundle | tauri-bundler 自动下载到 `%LOCALAPPDATA%\tauri` |
| **Wayfern 内核** | **构建不需要** | 内核由应用**运行期**按需下载；构建/打包只编译 Rust/前端与 sidecar，无需访问 wayfern.com |
| WinFsp | **构建不需要安装** | `winfsp-sys` crate 自带 `winfsp/inc` 头与 `winfsp-x64.lib` 导入库；`build.rs` 用 bindgen 现场生成绑定（仅需 libclang，由 LLVM 提供）；`delayimp.lib` 来自 xwin CRT，`/DELAYLOAD` 由 lld-link 处理。上游 CI 也没有安装 WinFsp 的步骤 |

慢网避坑：
- 大文件先 `curl -sL --retry 3 -C -` 断点续传到本地，再解压（LLVM 包即如此）。
- `cargo-xwin` 的 CRT 下载是串行多包，失败会重试 4 次且可能重置缓存；直接反复执行 `cargo xwin env` 直到成功，
  已下载包在 `...\cargo-xwin\xwin\dl` 下会部分复用。

## 5.5 已知坑汇总

1. **不能用 GNU 目标**：`winfsp-sys 0.12` 的 `build.rs` 对 `x86_64-pc-windows-gnu` 直接
   `panic!("unsupported triple x86_64-pc-windows-gnu")`；且其 bindgen 绑定生成需要 `libclang`。
   必须使用 `x86_64-pc-windows-msvc`。
2. **宿主（host）也必须是 MSVC**：`winfsp` 同时是 `donutbrowser` 的 **build-dependency**
   （`src-tauri/Cargo.toml` 的 `[build-dependencies]`，供 `build.rs` 调 `winfsp_link_delayload()`），
   而 build-dependency 永远按 **host** 编译。因此即使 `--target` 是 msvc，只要 rustup 默认 toolchain
   是 GNU，build script 仍会以 GNU 三元组 panic。`RUSTUP_TOOLCHAIN=stable-x86_64-pc-windows-msvc`
   必须设置。
3. **非管理员无法建符号链接**：cargo-xwin 默认用 symlink 拼装 CRT/SDK，非管理员报
   `os error 1314（客户端没有所需的特权）`。本机补丁改为 copy 模式 + 版本化目录 junction 回退
   （见第 4 节）；换机需重打补丁。
4. **`cargo xwin env` 的 wine runner**：它会导出 `CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUNNER=wine`
   （面向 Linux/mac 交叉编译）。本机是 Windows 宿主，必须 `unset`，否则 `cargo test` 试图用 wine
   运行测试二进制而失败。
5. **PATH 格式**：cargo-xwin 导出的 PATH 是 Windows 分号格式；在 Git-Bash 中 `eval` 后必须用
   `cygpath -pu` 转回冒号格式，否则 shell 找不到 cargo/clang-cl。
6. **xwin 缓存半成品 + 旧 DONE 标记**：表现为 `lld-link: could not open 'synchronization.lib'`
   或 `'ucrt.lib'`。按第 4 节末尾的修复步骤删除 `DONE` 并重跑一次 `cargo xwin env`。
7. **慢网**：LLVM 包用 `curl -C -` 断点续传；xwin 载荷下载失败会自动重试 4 次（每次会重置
   `dl`/`unpack`），网络很差时分多次重跑直到成功；成功后 `dl`/`unpack` 会被删除，只保留拼装结果。
8. **`copy-proxy-binary.mjs` 依赖 `TARGET` 环境变量**选择目标三元组；且当 `TARGET == rustc host`
   时它**不会**给 cargo 追加 `--target`，产物在 `target/release`。打包前务必 `unset CARGO_BUILD_TARGET`
   （否则产物被重定向到 `target/<triple>/release` 而脚本找不到），见第 3 节第 4 步。
9. **`pnpm build` 会改写 `src/generated/licenses.json`、`src/generated/xray-source.json`**
   （生成物；本机实测仅在 EOL 属性上有差异）。多成员共用工作树时，注意提交窗口内不要并行跑
   `pnpm build`/`pnpm tauri build`。
10. **资源编译器 `RC` 未设置**：`tauri-winres`（应用编译阶段）会 panic
    `Are you sure you have RC.EXE in your $PATH or ${RC_$TARGET} or $RC is set?`。用环境文件里的
    `RC=…\llvm-rc.exe` 解决。
11. **manifest 参数与 lld-link 不兼容**：`/MANIFESTINPUT` + `/MANIFEST:NO` 组合在 lld-link 下报
    `/manifestinput: requires /manifest:embed`。必须把
    `CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER` 指向 `E:\tools\lld-link-wrap.exe`（见第 4 节补充）。
12. **NSIS 工具下载可能被代理断开**（`failed to bundle project: Peer disconnected`）：应用已经编译完成，
    直接重跑 `pnpm tauri build` 即可；下载成功后缓存在 `%LOCALAPPDATA%\tauri\NSIS`，后续打包秒过。

## 6. 产物路径

本机实测（`E:\github\donutbrowser`）：

- 应用 exe：`src-tauri/target/x86_64-pc-windows-msvc/release/donutbrowser.exe`
- NSIS 安装包：`src-tauri/target/x86_64-pc-windows-msvc/release/bundle/nsis/Donut_0.37.3_x64-setup.exe`
- 前端产物：`dist/`
- sidecar 缓存：`src-tauri/binaries/donut-proxy-x86_64-pc-windows-msvc.exe`、
  `src-tauri/binaries/xray-x86_64-pc-windows-msvc.exe`（均被 `.gitignore` 忽略）

> 具体构建耗时与产物校验记录见第 8 节。

## 7. 复现验证

```bash
# 前端产物
ls -la dist/index.html

# 后端冒烟（类型检查，无需链接）
cd src-tauri && cargo check --lib

# 安装包存在且为 PE 文件
ls -la src-tauri/target/x86_64-pc-windows-msvc/release/bundle/nsis/Donut_*.exe
file src-tauri/target/x86_64-pc-windows-msvc/release/donutbrowser.exe 2>/dev/null || true

# 可选：直接运行 release exe 验证能启动（会写 %LOCALAPPDATA%\DonutBrowser\）
# src-tauri/target/x86_64-pc-windows-msvc/release/donutbrowser.exe
```

### 发版前版本戳校验（必做）

安装包里的版本戳必须是 `v<版本>`（例如 `v0.38.0`）而不是 `dev-<版本>` 或 `nightly-*`：
更新器只对带 `v` 前缀的版本按稳定通道比较，带 `dev-` 的包会一直提示"已是最新"或拒绝更新。

```bash
# 1) 二进制里内嵌的 BUILD_VERSION：应出现 v0.38.x，且不应出现 dev-0.38.x
strings src-tauri/target/x86_64-pc-windows-msvc/release/donutbrowser.exe | grep -E '^v?0\.38\.[0-9]+|^dev-0\.38|^nightly-' | sort -u

# 2) Windows 文件版本（来自 Cargo/tauri 配置）：应为 0.38.x
powershell -NoProfile -Command "(Get-Item 'src-tauri\target\x86_64-pc-windows-msvc\release\donutbrowser.exe').VersionInfo.FileVersion"
```

判定：`BUILD_VERSION` 形如 `v0.38.x`，更新器判定为非 nightly（稳定通道）；若看到 `dev-0.38.x`
说明打包 shell 里残留了 `BUILD_TAG`/`GITHUB_SHA` 或构建是在旧 build.rs 产物上增量完成的——
清掉相关环境变量、`touch src-tauri/build.rs` 后重新打包。

## 8. 构建耗时记录（本机实测，2026-12-11）

| 步骤 | 耗时（实测） |
| --- | --- |
| pnpm install --frozen-lockfile | 1m57s |
| pnpm build（含 licenses 生成） | ~6s（vite 5.01s） |
| cargo check --lib（首次，全依赖；增量 26.44s） | 5m45s |
| cargo build --release --bin donut-proxy（首次） | 16m48s |
| pnpm tauri build（完整首次；应用自身 release 编译 22m54s） | 30m46s，仅在最后 NSIS 工具下载因代理 `Peer disconnected` 失败 |
| pnpm tauri build（重跑，成功） | 11m06s（含 sidecar 重链接 7m21s、NSIS 下载/解压、打包） |

产物（实测）：

- 安装包：`E:\github\donutbrowser\src-tauri\target\x86_64-pc-windows-msvc\release\bundle\nsis\Donut_0.37.3_x64-setup.exe`
  （42,327,207 字节，约 40.37 MiB，sha256 前缀 `04f1a45f13981d8e…`）
- 应用 exe：`…\target\x86_64-pc-windows-msvc\release\donutbrowser.exe`（79,323,648 字节）
- sidecar：`src-tauri/binaries/donut-proxy-x86_64-pc-windows-msvc.exe`（8,548,352 字节）、
  `src-tauri/binaries/xray-x86_64-pc-windows-msvc.exe`（35,613,696 字节）
- 前端：`dist/`（index.html 463 字节入口）

说明：首次完整构建（干净 target）总耗时约等于“check + proxy release + 应用 release + 打包”，
本机约 45–55 分钟（无 LTO 缓存时以实测为准）；增量重跑（仅改前端）约数分钟。

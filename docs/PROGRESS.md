# GuideSense 进度记录（PROGRESS）

| 项目 | 内容 |
| --- | --- |
| 文档版本 | v0.3 |
| 更新日期 | 2026-12-23 |
| 关联文档 | `docs/ROADMAP.md`、`docs/ARCHITECTURE.md`、`README.md`、`docs/decisions/ADR-0005-stage0-gnu-toolchain-fallback.md` |

---

## 2026-12-22 工具链安装（阶段 0 前置）

### 已完成

- **Rust（stable，`x86_64-pc-windows-msvc`）安装完成**
  - 版本：rustup 1.29.4 (373310ae7 2026-12-15)；rustc 1.100.1 (20ddd0171 2026-11-25)；cargo 1.100.1 (3acc79c0c 2026-11-05)
  - `rustc -vV` 确认 host 为 `x86_64-pc-windows-msvc`
  - 安装位置：`RUSTUP_HOME=D:\DevTools\Rust\rustup`、`CARGO_HOME=D:\DevTools\Rust\cargo`，可执行文件在 `D:\DevTools\Rust\cargo\bin`
  - 已安装组件：cargo、clippy、rust-docs、rust-std、rustc、rustfmt
  - 用户级环境变量已持久化：`RUSTUP_HOME`、`CARGO_HOME`，User Path 末尾追加 `D:\DevTools\Rust\cargo\bin`（未修改 Machine 级环境变量）
  - 安装时临时使用 USTC 镜像（`RUSTUP_DIST_SERVER=https://mirrors.ustc.edu.cn/rust-static`、`RUSTUP_UPDATE_ROOT=https://mirrors.ustc.edu.cn/rust-static/rustup`），因直连 rust-lang 下载慢且连接被重置；镜像仅用于本次安装的进程级环境变量，未写入持久配置
  - `D:\DevTools\Rust` 占用约 1.5 GB
- **VS 2022 Build Tools bootstrapper 已下载**
  - 文件：`D:\DevTools\VS2022\vs_BuildTools.exe`（4,472,384 字节，版本 17.14.38010.16，Microsoft 数字签名有效）

### 未完成 / 阻塞

- **VS 2022 Build Tools（C++ workload）尚未安装**，计划实例路径 `D:\DevTools\VS2022\BuildTools`
  - 阻塞原因：`download.visualstudio.microsoft.com`（本机解析到金山云 CDN 节点）下载速度约 2–3 KB/s 且频繁断连；直连与走系统代理（`127.0.0.1:7890`）速度一致，并行分段测试无改善，个别节点（`120.226.15.5`）约 10 KB/s
  - 计划安装命令（需管理员 UAC）：
    `vs_BuildTools.exe --quiet --wait --norestart --nocache --installPath "D:\DevTools\VS2022\BuildTools" --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended`
- **最小 Rust 编译链接 smoke 验证未执行**（依赖 MSVC Build Tools 与 Windows SDK）
- 未安装 Node/Electron 依赖，未改任何业务代码（按计划暂不做）

### 下一步

1. 网络恢复或切换更快的代理节点后，以管理员身份运行 `D:\DevTools\VS2022\vs_BuildTools.exe` 安装 C++ workload（成功退出码 0/3010/1641）
2. 验证：`vswhere.exe -all -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath` 应返回 `D:\DevTools\VS2022\BuildTools`；确认 `link.exe` 位于 `VC\Tools\MSVC\*\bin\Hostx64\x64\link.exe`；确认 Windows SDK 在 `C:\Program Files (x86)\Windows Kits\10\Include` 与 `Lib` 下存在版本目录
3. 在 `D:\DevTools\Rust\smoke` 写入 `fn main() { println!("guidesense-rust-ok"); }`，执行 `rustc smoke.rs -o smoke.exe` 并运行，确认输出 `guidesense-rust-ok`（可选再跑 `cargo new --bin` + `cargo run`）
4. 进入阶段 0 技术 spike（见 `docs/ROADMAP.md`）

### 环境备注

- 磁盘剩余（2026-12-22）：C 约 34 GB、D 约 83 GB、E 约 71 GB；`D:\DevTools` 当前占用约 1.5 GB
- Windows SDK 保持默认位置 `C:\Program Files (x86)\Windows Kits\10`（当前 `Include` / `Lib` 为空，随 VS Build Tools 安装），不做注册表/路径迁移
- 当前 Orca 进程不继承新写入的用户级环境变量；后续验证与新终端会自动生效，当前会话需显式设置 `RUSTUP_HOME` / `CARGO_HOME` 或 PATH

---

## 2026-12-23 GNU 工具链回退与 MSVC 阻塞复测

> 本节状态取代 2026-12-22 的「未完成 / 阻塞」与「下一步」部分：MSVC Build Tools 仍未安装，但阶段 0 不再等待 MSVC（决策见 `docs/decisions/ADR-0005-stage0-gnu-toolchain-fallback.md`）。

### MSVC 阻塞复测

- `download.visualstudio.microsoft.com` 在本机解析到金山云 CDN（`ksyuncdn.com`）国内节点，延迟约 42ms，但吞吐仅约 3–9.5 KB/s；2026-12-23 复测约 3.2 KB/s
- 响应头显示 `X-Cache: MISS, MISS`、`X-Served-By: cache-ams-...-AMS, cache-mnl...-MNL`、`Server: Default-server-KS-CLOUD-GZ-CT`
- 直连、并行分段与多个 CDN 节点均无改善；当前系统代理 `ProxyEnable=0`，`127.0.0.1:7890` 未监听
- 同期 USTC Rust 镜像约 788 KB/s
- 结论：微软 CDN 跨境回源链路极慢，非本机带宽或 DNS 延迟问题；VS 2022 Build Tools 暂无法通过在线安装完成

### 已完成（按 owner 批准的替代方案）

- **GNU 工具链安装**
  - 通过 USTC 镜像安装 `stable-x86_64-pc-windows-gnu`，命令：`rustup toolchain install stable-x86_64-pc-windows-gnu --profile minimal`（安装时进程级设置 `RUSTUP_DIST_SERVER=https://mirrors.ustc.edu.cn/rust-static`、`RUSTUP_UPDATE_ROOT=https://mirrors.ustc.edu.cn/rust-static/rustup`）
  - 版本：rustc 1.100.1、rustup 1.29.4；安装在 `D:\DevTools\Rust`（与 MSVC 工具链共用 `RUSTUP_HOME` / `CARGO_HOME`）
  - 默认工具链仍是 `stable-x86_64-pc-windows-msvc`（`rustup default` 未改动）
- **Cargo 国内镜像**
  - `D:\DevTools\Rust\cargo\config.toml` 使用 USTC sparse index：`sparse+https://mirrors.ustc.edu.cn/crates.io-index/`
  - 环境坑：Cargo 在本机会自动走已失效的 `127.0.0.1` 代理，需要设置 `NO_PROXY=mirrors.ustc.edu.cn`（或恢复可用代理 / 清除错误代理设置）才能拉取依赖
- **smoke 验证通过**
  - `rustc +stable-x86_64-pc-windows-gnu` 编译运行 `smoke.rs`，输出 `guidesense-rust-ok`
  - `cargo +stable-x86_64-pc-windows-gnu` 构建含 `windows = "0.61.3"`（`Win32_UI_WindowsAndMessaging`）的 smoke 项目，运行输出 `guidesense-windows-ok width=1536`
- **决策**：阶段 0 技术 spike 与早期开发临时使用 GNU 工具链，不等待 MSVC；MSVC 仍为最终发布基线（见 ADR-0005）

### 仍未完成 / 风险

- MSVC 的 `rustc` 最小链接验证仍待 VS Build Tools + Windows SDK 安装后进行；`C:\Program Files (x86)\Windows Kits\10` 当前无 Include/Lib 版本目录
- GNU 工具链（MinGW-w64 链接器/CRT）下需避免引入依赖 MSVC/C++ 构建脚本的 crate；若引入 C/C++ 依赖或出现兼容问题，记录并评估切换

### 磁盘

- `D:\DevTools` 当前占用约 2.6 GB（2026-12-22 约 1.5 GB，安装 GNU 工具链与 Cargo 依赖后增加）
- 剩余：C 约 34 GB、D 约 82 GB、E 约 70 GB

### 下一步

1. 在 GNU 工具链下开始阶段 0 技术 spike（见 `docs/ROADMAP.md`）；构建时使用 `cargo +stable-x86_64-pc-windows-gnu` 或设置 `RUSTUP_TOOLCHAIN=stable-x86_64-pc-windows-gnu`
2. 网络恢复或代理可用后，以管理员身份运行 `D:\DevTools\VS2022\vs_BuildTools.exe` 安装 VS 2022 Build Tools 到 `D:\DevTools\VS2022\BuildTools`
3. 安装后验证 `vswhere.exe`、`link.exe` 与 Windows SDK Include/Lib 目录，执行 MSVC `rustc` 最小链接 smoke；通过后切回 MSVC 工具链并更新本文件与 ADR-0005

---

## 2026-12-23 阶段 0 spike 启动与暂停

### 已创建 / 已产出（本地草稿，未推送）

- 已创建本地分支 `spike/stage0`（不推送），从 `main` 的 `5653801` 切出
- 在 `spikes/stage0/` 建立 Cargo 草稿项目 `guidesense-stage0-spike`
  - `Cargo.toml` 依赖 `windows = "0.101.0"`，并启用相关 Win32/WinRT features（`Win32_Foundation`、`Win32_System_Registry`、`Win32_System_LibraryLoader`、`Win32_System_SystemInformation`、`Win32_System_Threading`、`Win32_System_WinRT`、`Win32_System_WinRT_Direct3D11`、`Win32_System_WinRT_Graphics_Capture`、`Win32_UI_HiDpi`、`Win32_UI_Input_KeyboardAndMouse`、`Win32_UI_Magnification`、`Win32_UI_WindowsAndMessaging`、`Win32_Graphics_Gdi`、`Win32_Graphics_Dwm`、`Win32_Graphics_Dxgi`、`Win32_Graphics_Dxgi_Common`、`Win32_Graphics_Direct3D`、`Win32_Graphics_Direct3D11`、`Graphics_Capture`、`Foundation`）
  - `src/main.rs` 仅有空 `main` 函数
  - 已通过 USTC 镜像拉取依赖并生成 `Cargo.lock`（含 `windows 0.101.0`）
  - WIP 提交：`bdbc2a4 spike: scaffold stage0 spike project (wip)`（仅在本地 `spike/stage0` 分支，未推送）
- 尚未实现 `info`、`capture-probe`、`lens-demo`、`overlay-demo` 子命令
- 尚未生成 `RESULTS.md` 或任何实测数据；阶段 0 结果：未开始验证

### 暂停原因

- 在 S-1 能力探测 API 调研中发现：`windows 0.101.0` 生成的绑定与 windows-rs master 源码中均未找到 `IGraphicsCaptureSession7` / `SetWindowExclusionList`
- 本机系统 WinMD（build 26100.6725）中也未找到 `IGraphicsCaptureSession7`
- 该 API 预期需要 Windows 11 24H2 build ≥ 26100.8038 或 26H1；当前系统 build 26100.6725 低于要求
- 接口命名/签名与可用系统版本仍需进一步确认（调研中提到 `IDisplayGraphicsCaptureSession.SetWindowExclusionList` / `IGraphicsCaptureSession7` 的命名差异，需按官方文档核对）
- 已按 owner 指示暂停，当前没有运行中的 worker

### 恢复条件 / 下一步

1. 核对官方文档，确认准确的 API 名称/签名与最低系统版本（以及对应 WinMD/绑定）
2. 系统升级到 Windows 11 24H2 build ≥ 26100.8038 或 26H1 后，验证 S-1 排除列表能力（能力探测与排除自身窗口）
3. 或先完成不依赖该 API 的 `info`、WGC `capture-probe`、`lens-demo`、`overlay-demo` 探测

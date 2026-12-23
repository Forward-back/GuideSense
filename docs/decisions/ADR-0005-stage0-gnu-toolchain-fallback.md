# ADR-0005：阶段 0 工具链回退——临时使用 GNU 工具链

## Status

Accepted（2026-12-23）

## Context

ADR-0003 决定热路径采用 Rust sidecar，并约定发布基线为 Windows MSVC 工具链（`stable-x86_64-pc-windows-msvc` + VS Build Tools）。2026-12-22 已安装 `stable-x86_64-pc-windows-msvc` 1.100.1 并下载、验签 VS 2022 Build Tools bootstrapper，但 MSVC Build Tools 的在线安装被网络阻塞：

- `download.visualstudio.microsoft.com` 在本机解析到金山云 CDN（`ksyuncdn.com`）国内节点，延迟约 42ms，但吞吐仅约 3–9.5 KB/s；2026-12-23 复测约 3.2 KB/s。
- 响应头显示 `X-Cache: MISS, MISS`、`X-Served-By: cache-ams-...-AMS, cache-mnl...-MNL`、`Server: Default-server-KS-CLOUD-GZ-CT`。
- 直连、并行分段与多个 CDN 节点均无改善；当前系统代理 `ProxyEnable=0`，`127.0.0.1:7890` 未监听；同期 USTC Rust 镜像约 788 KB/s。
- 结论：微软 CDN 跨境回源链路极慢，不是本机带宽或 DNS 延迟问题。

因此，MSVC Build Tools（以及依赖它的 Windows SDK）在 VCTools 安装完成前不可用，MSVC 的最小 Rust 链接 smoke 也无法执行。阶段 0 技术 spike 是后续实现的前置门槛，不能无限期等待网络恢复。

经 owner 批准，已通过 USTC 镜像安装 `stable-x86_64-pc-windows-gnu`（rustc 1.100.1、rustup 1.29.4，`--profile minimal`）到同一 `D:\DevTools\Rust`，默认工具链保持 `stable-x86_64-pc-windows-msvc`。GNU 工具链使用 MinGW-w64 链接器与运行时库，无需 MSVC Build Tools 即可完成基础 Rust 链接；已用 `rustc +stable-x86_64-pc-windows-gnu` 编译运行 `smoke.rs`（输出 `guidesense-rust-ok`），并用 Cargo + GNU 构建含 `windows = "0.61.3"`（`Win32_UI_WindowsAndMessaging`）的 smoke 项目（输出 `guidesense-windows-ok width=1536`）。Cargo 配置了 USTC sparse 镜像（`D:\DevTools\Rust\cargo\config.toml`），本机需设置 `NO_PROXY=mirrors.ustc.edu.cn` 绕过失效的 `127.0.0.1` 代理。

## Decision

1. **阶段 0 技术 spike 与早期开发临时使用 `stable-x86_64-pc-windows-gnu`**，不等待 MSVC Build Tools 安装；构建时显式使用 `cargo +stable-x86_64-pc-windows-gnu` 或设置 `RUSTUP_TOOLCHAIN=stable-x86_64-pc-windows-gnu`。默认工具链保持 `stable-x86_64-pc-windows-msvc` 不变。
2. **MSVC 仍是最终发布基线**。阶段 0 的核心结论需在 MSVC 工具链可用后复验；阶段 1 的正式构建与发布产物必须使用 `stable-x86_64-pc-windows-msvc`。
3. **回切条件**：VS 2022 Build Tools 与 Windows SDK 安装完成（计划路径 `D:\DevTools\VS2022\BuildTools`）、`vswhere.exe`/`link.exe`/Windows SDK Include 与 Lib 目录验证通过，并且 MSVC 下 `rustc` 最小链接 smoke 通过。满足后切回 MSVC 作为默认开发工具链，更新 `docs/PROGRESS.md` 并将本 ADR 标记为 Superseded。
4. **GNU 阶段的依赖约束**：避免引入依赖 MSVC 或 C/C++ 构建脚本的 crate；若必须引入 C/C++ 依赖或出现构建/运行兼容问题，记录下来并评估切回时机或替代方案，不隐瞒差异。
5. **Cargo 镜像**：开发期使用 USTC sparse 镜像；在代理配置修复前，拉取依赖需设置 `NO_PROXY=mirrors.ustc.edu.cn`。

## Consequences

### 正面

- 解除 MSVC CDN 阻塞，阶段 0 spike 可以立即开始。
- 已验证 GNU 工具链下基础 Rust 链接与 `windows` crate 可编译运行，足以支撑早期原型。
- 两套工具链共用同一 rustup 安装与 `RUSTUP_HOME`/`CARGO_HOME`，切换只需指定工具链，回切成本低；默认工具链未改变。

### 负面与约束

- **链接器与 CRT 差异**：GNU 目标使用 MinGW-w64 链接器与运行时库，而发布基线为 MSVC 链接器与 MSVC CRT；链接行为、符号、C/C++ 互操作与运行库细节可能不同。
- **C/C++ 依赖风险**：部分 crate 的 `build.rs` 或 `cc` 构建假定 MSVC 工具链；在 GNU 下可能需要额外工具链（如 MinGW gcc）或直接构建失败。
- **验证范围有限**：已完成的 smoke 仅覆盖 `rustc` 基础链接与 `windows` crate 的 `Win32_UI_WindowsAndMessaging` 调用，尚未证明 D3D11、DirectComposition、Windows.Graphics.Capture、Magnification API 等在 GNU 下全部可用；spike 中需留意链接与运行时差异。
- **发布前必须回切**：阶段 0/早期开发在 GNU 下的结论与构建配置需在 MSVC 下复验，避免 GNU 特有问题带入发布构建。

## Alternatives considered

| 备选方案 | 结论 | 理由 |
| --- | --- | --- |
| 等待网络恢复或代理可用后再安装 VS Build Tools | 不作为唯一方案（转为后续事项） | 等待时间不可控；已复测吞吐仅约 3.2 KB/s，阶段 0 会被无限期阻塞。网络恢复后仍按回切条件安装并切回 MSVC |
| 继续直连/并行分段/更换 CDN 节点重试 | 已尝试，无改善 | 多个节点与分段测试均无改善，瓶颈在微软 CDN 跨境回源链路，不是本机问题 |
| 非官方 MSVC 镜像、绿色包或第三方离线包 | 拒绝 | 来源不可信，存在篡改与恶意代码风险；且 Build Tools 的第三方再分发受 Microsoft 许可条款约束，不符合许可与供应链安全要求 |
| 仅用局部放大镜等不涉及 Rust 的方案 | 不相关 | 不解决 Rust sidecar 的工具链问题，也不属于本 ADR 的决策范围 |
| 改用其他语言/技术栈 | 拒绝 | 违背 ADR-0003 的技术路线，牵涉面大且无必要 |
| 长期以 GNU 工具链替代 MSVC | 拒绝 | MSVC 为既定发布基线；GNU 仅用于临时解阻，避免发布产物与验证结果引入工具链差异 |

## References

- `docs/PROGRESS.md`（2026-12-22 与 2026-12-23 章节：工具链安装、阻塞复测、GNU 回退与 smoke 验证）
- `docs/decisions/ADR-0003-tech-framework-electron-rust-sidecar.md`（Rust sidecar 技术选型与 spike 门槛）
- `docs/ARCHITECTURE.md` 第 15 节（技术 spike 清单与前置条件）
- `docs/ROADMAP.md` 阶段 0（前置准备与出口条件）
- rustup 文档 — 工具链安装与 `rustup toolchain` / `RUSTUP_TOOLCHAIN` 指定方式
- Microsoft Learn — Visual Studio Build Tools 与 Windows SDK

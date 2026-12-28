# M1 开工引导（Bootstrap）

| 项目 | 内容 |
| --- | --- |
| 文档版本 | v0.2（第二轮边界对齐后修订：命令由 agent 直接执行、pnpm 需 corepack、测试分层入骨架） |
| 日期 | 2026-12-28 |
| 用途 | 把仓库从"只有文档"推进到"M1 骨架可编译、可启动、协议可生成"的命令与文件清单 |
| 执行者 | **agent**（2026-12-28 第二轮修订，见 ADR-0007 决策 5）：本会话 `pwsh` 可用、工作区可写，`git` / `cargo` / `pnpm` / `npm` 由 agent 直接执行并自行核对输出。自我约束：不 `git push`、不 `reset --hard`、不 `clean`、不写仓库外路径；MSVC Build Tools 这类系统级安装与不可逆动作仍需 owner 点头 |
| 关联 | `docs/ROADMAP.md` 前置准备、`docs/decisions/ADR-0005`（工具链）、`ADR-0006`（第一轮 5+1 项）、`ADR-0007`（第二轮 8 项边界对齐）、`docs/PROGRESS.md` 2026-12-28 |
| 版本基线（已定，2026-12-28 问答卡） | Electron `33.2.0`、`windows` crate `0.101.0`；升级 Electron 与重跑 `overlay-window`/`ime-spike` 列为 M4 发布前显式任务。**支持面**：Windows 11 x64 |

## 0. 使用方式与约定

1. 按节顺序执行，**每节末尾的验证命令必须通过再进下一节**。任何一节失败，先查第 10 节排查表。
2. 所有路径以仓库根 `E:\Self_Projects\GuideSense` 为工作目录，PowerShell 中先 `cd E:\Self_Projects\GuideSense`。
3. 代码块内以 `$ ` 开头的是命令；不带 `$ ` 的是需要创建的**文件内容**。
4. 版本号写死的只有 Electron `33.2.0` 与 `windows` `0.101.0`（本仓库实测过）。其余依赖用 `cargo search` / `npm view` 现场取值后写进 manifest，取值结果由 agent 记入第 11 节，避免凭记忆猜版本。
5. npm 侧若走镜像（ADR-0005），保持既有 `NO_PROXY` 配置不变；本文件不重复镜像设置。

## 1. 环境基线检查

```powershell
$ git -C E:\Self_Projects\GuideSense status --short --branch
$ git -C E:\Self_Projects\GuideSense log --oneline --decorate -4
$ node -v ; pnpm -v ; rustc -vV ; cargo -V ; rustup show
$ rustup target list --installed
```

预期：

- `pnpm -v` 有输出。若命令不存在（本机此前只验过 npm 11.11.0），先 `corepack enable`（Node 24 自带 corepack）；corepack 取不到 pnpm 再退回 `npm install -g pnpm@<稳定版>`，并把版本号贴回以便记进本节。

- `git status` 分支为 `main`，未提交改动为本轮文档同步涉及的文件（`README.md`、`native/README.md`、`spikes/stage0/README.md`、`docs/PRD.md`、`docs/ARCHITECTURE.md`、`docs/ROADMAP.md`、`docs/PROGRESS.md`、`docs/decisions/ADR-0001` ~ `ADR-0004`、新增 `ADR-0006`、新增 `ADR-0007`、新增 `docs/M1-bootstrap.md`）。
- `git log` 顶部为 `f02e637 (HEAD -> main, origin/main) docs: align MVP UX and interaction decisions`，其父为 `2f16877`；`spike/stage0` 指向 `2593ac6`。
- `rustup show` 同时列出 `stable-x86_64-pc-windows-msvc`（default）与 `stable-x86_64-pc-windows-gnu`；`rustup target list --installed` 含 `x86_64-pc-windows-gnu`。

agent 自己核对以上输出（尤其确认两个 toolchain 都在）后再进第 2 节。**已知缺口**：本机 `pnpm` 尚未安装（2026-12-28 实测 `pnpm: The term 'pnpm' is not recognized`），先跑 `corepack enable pnpm`，成功后把 `pnpm -v` 填进根 `package.json` 的 `packageManager`。

## 2. 提交本轮文档改动

```powershell
$ git add -A
$ git status --short
$ git commit -m "docs: sync MVP decisions across docs, add ADR-0006 and M1 bootstrap"
```

预期：`git status --short` 只列出文档与 `README` 类文件，**不应出现** `spikes/stage0/**` 的新增代码（那些在 `spike/stage0` 分支上）。若出现意料之外的二进制或临时文件，先 `git restore --staged` 再看 `.gitignore`。

## 3. 并回 `spike/stage0`

`main`（`f02e637`）与 `spike/stage0`（`2593ac6`）自 `2f16877` 起分叉，`merge --ff-only` 必然失败（详见 `docs/PROGRESS.md` 2026-12-28）。采用 `--no-ff`：

```powershell
$ git merge --no-ff spike/stage0 -m "merge: bring stage0 round 2 spike into main"
```

- 顺利时输出含 `Merge made by the 'ort' strategy.`，改动文件集中在 `spikes/stage0/**`。
- **预期冲突面**（2026-12-28 实测）：不是 `RESULTS.md`（它自动合并成功），而是 `docs/PROGRESS.md` 与 `spikes/stage0/README.md`——两边各自追加了第二轮 spike 记录。处理原则：**正文修订取更完整的一侧、spike 记录取并集**，别把任何一侧的实验数据丢掉。手工编辑后：

  ```powershell
  $ git add spikes/stage0/RESULTS.md
  $ git commit --no-edit
  ```

- 若冲突面扩大到 `docs/**`：文档以 **main 侧**（本轮同步结果）为准，`git checkout --ours docs/<file>` 后 `git add`，再把分支侧确有的新增段落手工补回。

验证：

```powershell
$ git log --oneline --decorate -6
$ git ls-files spikes/stage0 | Measure-Object -Line
$ Select-String -Path spikes/stage0/RESULTS.md -Pattern "^## " | Select-Object -ExpandProperty Line
```

预期：`HEAD -> main` 指向新 merge 提交；`spikes/stage0` 下能看到 `src/bin/zoom-math.rs`、`track-probe.rs`、`ipc-bench.rs`、`overlay-window.rs` 与 `ime-spike/`；`RESULTS.md` 标题列表包含第 9 节。

## 4. 清理旁支并开工作分支

```powershell
$ git branch -d spike/stage0
$ git push origin main
$ git push origin --delete spike/stage0
$ git switch -c m1/skeleton
```

预期：`branch 'spike/stage0' deleted`（若报 "not fully merged" 说明第 3 节没并干净，停手贴回报错）。

## 5. pnpm workspace 骨架（控制面）

决策：单根 pnpm workspace（ADR-0006 决策 5）。需要创建的文件：

`pnpm-workspace.yaml`

```yaml
packages:
  - "src/main"
  - "src/preload"
  - "src/renderer/toolbar"
  - "src/renderer/settings"
  - "src/shared"
```

根 `package.json`（**覆盖**现有 7 行占位）：

```json
{
  "name": "guidesense",
  "private": true,
  "version": "0.0.0",
  "packageManager": "pnpm@<填 pnpm -v 输出>",
  "scripts": {
    "dev": "node scripts/dev.mjs",
    "build:sidecar": "cargo build -p gs-sidecar --target x86_64-pc-windows-gnu",
    "gen:protocol": "cargo run -p gs-protocol --bin gen-ts",
    "check:protocol": "node scripts/check-protocol.ts",
    "typecheck": "tsc -b",
    "test": "vitest run",
    "test:watch": "vitest"
  },
  "devDependencies": {
    "electron": "33.2.0",
    "vitest": "<现场取值>"
  }
}
```

各子包 `package.json` 最小形态（`@guidesense/main`、`@guidesense/preload`、`@guidesense/toolbar`、`@guidesense/settings`、`@guidesense/shared`）：`name` / `private: true` / `version: "0.0.0"` / `type`，main 与 preload 用 `"type": "commonjs"`（Electron 33 主进程最省事），renderer 包由 Vite 构建走 ESM。子包依赖用 `workspace:*` 指向 `@guidesense/shared`。

安装与验证：

```powershell
$ pnpm install
$ pnpm list --depth -1 electron
```

预期：`pnpm list` 显示 `electron 33.2.0`。首次安装会下载 Electron 二进制，若卡在 GitHub 释放地址超时 → 排查表第 10.1 条。

TypeScript：根 `tsconfig.base.json`（`strict`、`moduleResolution`、`target: ES2022`）+ 每个子包一个 `tsconfig.json` 用 `extends`，根 `tsconfig.json` 用 `references` 串起来供 `tsc -b` 增量。**M1 不引入打包器给 main/preload**，直接 `tsc` 输出到 `out/`；renderer 用 Vite（版本现场取）。

**测试骨架同步落地**（ADR-0007 决策 7）：M1 就把 `vitest`（TS 单元：设置 schema、标注对象模型与撤销栈）与 `cargo test`（Rust 纯函数：视图变换、坐标/DPI 换算、弹簧、状态机）接进根脚本，并留一个进程级集成用例位（拉起 sidecar 子进程做握手/心跳/重连与 `config.update` 全量快照往返）。golden 图像、会议可见性、真实中文 IME、双屏 DPI、帧时间回归**不进自动化门**，作为手工清单记在 `docs/PROGRESS.md`。

## 6. Cargo workspace 骨架（sidecar）

`native/Cargo.toml`

```toml
[workspace]
resolver = "2"
members = ["crates/gs-sidecar", "crates/gs-protocol", "crates/gs-win"]

[workspace.package]
version = "0.1.0"
edition = "2021"
publish = false
license = "MIT"

[workspace.dependencies]
windows = { version = "0.101.0", features = [
    "Win32_Foundation",
    "Win32_Graphics_Gdi",
    "Win32_UI_HiDpi",
    "Win32_UI_Input_KeyboardAndMouse",
    "Win32_UI_Magnification",
    "Win32_UI_WindowsAndMessaging",
    "Win32_System_LibraryLoader",
    "Win32_System_Threading",
    "Win32_System_SystemInformation",
    "Win32_System_Com",
    "Win32_System_WinRT",
    "Win32_System_WinRT_Graphics_Capture",
    "Win32_Media",
] }
```

feature 集取自 `spikes/stage0/Cargo.toml` 中 M1 用得到的子集；`Win32_Graphics_Dwm`、`Dxgi`、`Direct3D*`、`Graphics_Capture` 等留到 M3 舞台/捕获实现时再加（每加一个都记进本文件第 11 节，避免无依据扩面）。

三个 crate 的职责（对齐 `docs/ARCHITECTURE.md` §16）：

- `gs-win`：Win32 封装（钩子、捕获、舞台、放大镜、锚点跟踪），只在这里出现 `windows` 依赖。
- `gs-protocol`：GSIP/v1 消息定义 + `#[derive(TS)]` 导出 + 帧编解码 + 共享常量；**不含** Windows 依赖。
- `gs-sidecar`：可执行体，管道服务、心跳、状态机、与 `gs-win` 编排。

建骨架并验证：

```powershell
$ cargo new native/crates/gs-win --lib
$ cargo new native/crates/gs-protocol --lib
$ cargo new native/crates/gs-sidecar
$ cargo build -p gs-sidecar
$ cargo test --workspace
```

预期：`Finished dev profile` 与 `test result: ok`（此时只有空 crate 的默认测试）。**实测坑**（见 10.2.1）：不要写 `--target x86_64-pc-windows-gnu` —— rustup 的 default host 是 msvc 而该 target 在 msvc 工具链里没装，加上它只会让产物换目录（`native/target/x86_64-pc-windows-gnu/`）并与 `scripts/dev.mjs` 写死的 `native/target/debug/` 脱节。走 GNU 的正确做法是仓库根的 `rust-toolchain.toml`（本轮已建），所以上面两条命令裸跑即走 GNU。若仍报 `link.exe not found`，说明该文件被删了或没生效，用 `rustup show` 确认 active toolchain。

## 7. 协议生成链（ts-rs）

`gs-protocol/Cargo.toml` 增加依赖：先取版本再写死。

```powershell
$ cargo search ts-rs --limit 3
```

把输出贴回，选一个稳定版本写入 `gs-protocol`（`[dependencies] ts-rs = "<选定>"`），并在 `native/Cargo.toml` 的 `[workspace.dependencies]` 里集中管理。生成物落盘目录固定为 `src/shared/src/protocol/generated/`（shared 包源码根是 `src/shared/src/`）且**入库**。

约定（ADR-0006 决策 2）：

- 导出命令：`cargo run -p gs-protocol --bin gen-ts`
- 陈旧检查：`pnpm check:protocol` 重新生成到临时目录并与入库文件 diff，不一致即非零退出；M1 起接入根脚本。
- 二进制热路径记录：`#[repr(C)]` + 编译期 `size_of`/`align_of` 断言，偏移常量与 TS 侧 `DataView` 读取同源于生成物，禁止在 `src/shared` 手写第二份偏移表。
- 生成目录顶部由脚本写一行"自动生成，勿手改"注释。

## 8. MSVC 并行安装（不阻塞 GNU 开发）

先装 Build Tools，再验最小链接（ADR-0005/0006 决策 5）：

```powershell
$ Start-Process -FilePath "https://aka.ms/vs/17/release/vs_buildtools.exe" -ArgumentList `
  "--quiet","--wait","--norestart","--nocache",
  "--add","Microsoft.VisualStudio.Workload.VCTools",
  "--includeRecommended",
  "--installPath","D:\DevTools\VS2022\BuildTools"
```

安装完成后（需重启终端）：

```powershell
$ rustup target add x86_64-pc-windows-msvc
$ cargo build -p gs-sidecar --target x86_64-pc-windows-msvc
```

预期：msvc 目标 `Finished`。两者都通过后，记录一条事实：GNU 产物运行依赖 `D:\DevTools\Rust\mingw64\bin` 的 `libgcc_s_seh-1.dll`、`libstdc++-6.dll`、`libwinpthread-1.dll`；在切到 MSVC 产物之前，任何打包/便携运行都必须显式拷贝这三个 DLL 进 `dist`。

## 9. 一次性验证清单

```powershell
$ git log --oneline --decorate -3
$ pnpm install --frozen-lockfile
$ pnpm build:sidecar          # = cargo build --manifest-path native/Cargo.toml -p gs-sidecar（不带 --target，见 10.2.1）
$ pnpm gen:protocol
$ pnpm check:protocol
$ pnpm typecheck
$ pnpm test
$ cargo test --manifest-path native/Cargo.toml
$ pnpm dev
```

全绿的判定：`check:protocol` 与 `typecheck` 退出码 0；`pnpm test` 与 `cargo test` 全绿（此时用例很少，但通道必须已通）；`pnpm dev` 拉起覆盖层 + 工具条窗口（设置窗口按需懒建），sidecar 子进程完成握手（帧头 `GS` + version 1，见 11 节末）并有心跳（此时 M1 骨架的端到端最小环成立）。

集成用例（拉起真实 `gs-sidecar.exe` 做握手/心跳/关闭）默认跳过，显式开启：`$env:GS_RUN_INTEGRATION = "1"; pnpm test`。

**本轮实测结果（2026-12-28 收尾，分支 `m1/skeleton`）**：判定**部分达成**——

- 通过：`pnpm install --frozen-lockfile`、`pnpm build:sidecar`、`pnpm gen:protocol`、`pnpm check:protocol`、`pnpm typecheck`、`pnpm test`（42 passed / 3 skipped）、`cargo build --workspace`、`cargo test --workspace`（`gs-protocol` 15、`gs-sidecar` lib 2 + 集成 1、`gs-win` 24，各含 1 条 `#[ignore]`）。
- 未通过：`$env:GS_RUN_INTEGRATION = "1"; pnpm test` = 3 failed（`sidecar 未应答（closed before ack）`）。根因是命名管道同一实例上同步 `ReadFile` 与同步 `WriteFile` 互卡（实测见 `native/crates/gs-win/src/pipe.rs` 的 `concurrent_read_write_same_pipe`），**不是**骨架接线错误：`spawn_heartbeat` / driver 线程抢下写锁后卡进 `WriteFile`，`hello_ack` 因此发不出去。约束与改造方案见 `ARCHITECTURE.md` §9.2.0。
- 未跑：`pnpm dev` 端到端最小环（在上述互卡修好前跑它只会复现 ack 卡死，没有信息量）。
- 两条 `#[ignore]` 用例随时可复现根因（命令见 `tests/README.md`）；overlapped 泵落地后必须解除 ignore 并让活体集成转绿。

## 10. 失败排查表

| 症状 | 判断 | 处理 |
| --- | --- | --- |
| 10.1 Electron 下载超时 | 释放地址走 GitHub，受代理/镜像影响 | 用既有镜像环境变量重试；确认 `NO_PROXY` 未被覆盖。不要改成 `npm`，保持 pnpm 单一锁文件 |
| 10.2 `link.exe not found` / `GNU toolchain not found` | 目标三元组与已装工具链不匹配 | 见 10.2.1 的实测修正：由仓库根 `rust-toolchain.toml` 钉 GNU，**不要**手写 `--target`；MSVC 未装好前不要改 default host |
| 10.2.1 实测修正（2026-12-28，二次纠正） | 先前一行写反了：`rustup show` 的 **Default host = `x86_64-pc-windows-msvc`（active, default）**，而 MSVC 的 `link.exe` 尚未安装，所以不带覆盖的 `cargo build` 直接 `error: linker 'link.exe' not found`、退出码 101（`serde`/`proc-macro2` 等 build script 全挂）。已安装的 `stable-x86_64-pc-windows-gnu` 才是能用的那条工具链 | 仓库根加 `rust-toolchain.toml`：`channel = "stable-x86_64-pc-windows-gnu"`。这样任何目录下 `cargo --manifest-path native/Cargo.toml …` 都走 GNU、产物落在 `native/target/debug/`（与 `scripts/dev.mjs` 写死的 exe 路径一致），不需要每次手写 `+stable-x86_64-pc-windows-gnu`，也**不要**用 `--target x86_64-pc-windows-gnu`（msvc 工具链里没装这个 target，且产物会挪到 `native/target/x86_64-pc-windows-gnu/`）。第 8 节 MSVC 装好后删掉本文件并复测 |
| 10.3 `git branch -d` 报 not fully merged | 第 3 节合并未真正包含分支尖端 | 停手，贴 `git log --oneline --graph -8`，不要 `-D` 强删 |
| 10.3.1 实测修正（2026-12-28） | 本轮 `--no-ff` 合并后 `git branch -d spike/stage0` 一次通过（"Deleted branch spike/stage0 (was 2593ac6)"）；旧文档第 3 节写的 `--ff-only` 前提不成立（分叉） | 按第 3 节修订走 `--no-ff` + 解冲突 + 跑一遍 spike 冒烟，再删 |
| 10.4 `RESULTS.md` 冲突解完仍报 unmerged | 只改了工作树没 `git add` | `git status` 确认后 `git add spikes/stage0/RESULTS.md && git commit --no-edit` |
| 10.4.1 实测修正（2026-12-28） | 真正的冲突点不是 `RESULTS.md`（它自动合并成功，§0–§9 完整保留），而是 `docs/PROGRESS.md` 与 `spikes/stage0/README.md`——两边都追加了第二轮 spike 记录 | 逐文件看 `<<<<<<<` 区间再决定去留：本轮 `PROGRESS.md` 取 `main` 侧（主干那份更完整），`spikes/stage0/README.md` 取并集并把"尚未并回 `main`"改成已并回 |
| 10.5 `cargo search` 无网络 | 终端受本机代理影响 | 按 ADR-0005 的镜像与 `NO_PROXY` 设置重跑；版本不确定时宁可先不引入新依赖 |
| 10.5.1 实测修正（2026-12-28） | `cargo search` 被本机镜像配置挡住：先报 `crates-io is replaced with non-remote-registry source registry 'ustc'`，加 `--registry crates-io` 后又 `failed to retrieve search results from the registry at https://crates.io` | 取版本不靠搜索：用 `cargo add <crate> --dry-run` 读 `Adding <crate> v<ver>` 行（已验证拿到 `ts-rs v12.0.1`），或在临时 crate 里试 |
| 10.6 `check:protocol` 恒失败 | 生成物排序/时间戳抖动 | 生成脚本须稳定排序、不带时间戳；确认 `generated/` 已入库且未被 `.gitignore` 排除 |
| 10.7 exe 拷到别的机器报缺 DLL | GNU 运行时未随附 | 见第 8 节末尾，或改交 MSVC 产物 |
| 10.8 `pnpm: command not found` | 本机未装 pnpm（只验过 npm） | `corepack enable`；仍失败则 `npm i -g pnpm`。不要用 npm 安装依赖，否则会出现第二份锁文件 |
| 10.8.1 `corepack enable` 报 `EPERM: operation not permitted, open 'C:\Program Files\nodejs\pnpm'` | 写全局 Node 安装目录需要管理员权限，受限环境拿不到 | 用**用户目录 shim**：`corepack enable pnpm --install-directory "$env:LOCALAPPDATA\pnpm-shim"`，再把该目录前置到本次会话 `PATH`（实测 `pnpm -v` = 12.31.0）。不写全局、不动 `Program Files` |
| 10.9 `ERR_PNPM_IGNORED_BUILDS` / `Ignored build scripts: electron@33.2.0`，装完没有 `dist/electron.exe` | pnpm 12 默认不跑依赖的安装脚本 | 在 `pnpm-workspace.yaml` 声明 `allowBuilds: { electron: true, esbuild: true }`（`pnpm approve-builds electron esbuild` 会写这个键；pnpm 10 的 `onlyBuiltDependencies` 列表 pnpm 12 已不识别） |

## 11. 待补记（执行时填写）

- 现场取定的依赖版本（2026-12-28 实测）：
  | 依赖 | 取值 | 取法与理由 |
  | --- | --- | --- |
  | pnpm | **12.31.0** | `corepack pnpm -v`；根 `package.json` 用 `packageManager` 钉住 |
  | Electron | **33.2.0**（钉死，与 spike 一致；`node_modules/electron/dist/version` 回读确认。内置 Node 20.18，所以主进程必须 `tsc` 预编译，不能指望 Node 直接跑 `.ts`） | ADR-0003 |
  | typescript | **5.9.3**（npm 当时最新线是 7.1.2，另有 6.0.3；不追 7.x——原生端口与本仓库 `verbatimModuleSyntax` + project references 的组合未经实战验证） | `npm view typescript versions` |
  | vite / `@vitejs/plugin-react` | **8.4.6 / 6.4.0** | `npm view <pkg> version` |
  | react / react-dom | **19.3.1**（manifest 写 `^19.0.0` 以免小版本抖动） | 同上 |
  | vitest | **5.1.2** | 同上；单元测试分层入口（`ADR-0003` 决策 9） |
  | `@types/node` / `@types/react` / `@types/react-dom` | **^24.0.0 / 19.3.4 / 19.3.0** | `@types/node` 最新 26.x，但运行时取 Node 24 与 Electron 内置 20 的交集，钉在 24 线 |
  | ts-rs | **12.0.1** | `cargo add ts-rs --dry-run`（搜索 API 不通，见 10.5.1） |
  | windows | **0.101.0**（钉死，spike 实战验证） | ADR-0003 / `spikes/stage0/Cargo.toml` |
  | `@electron/rebuild` / `electron-builder` | 推迟到 M4（骨架期不引打包工具） | — |
- 帧格式定稿与 spike 的差异：`ARCHITECTURE.md` 9.2 的示意头是 `magic(2) | version(1) | flags(2) | seq(4) | payloadLen(4)` = **14 字节**，而 spike S-7 用 4 字节 `"GSIP"` 魔数 + 9 字节帧头 + 18/11 字节裸握手包。M1 骨架按**文档**实现（`GS` + 14 字节头；握手的管道/令牌/版本语义搬进 `hello`/`hello_ack` 的 JSON 负载），spike 的管道建立、超时、子进程回收实战经验照搬——这正是 `ADR-0007` 决策 4 所说的"迁移改造"。两侧常量由 `scripts/check-protocol.mjs` 与 `cargo test -p gs-protocol` 双向断言。
- git 属性实测：`core.autocrlf=true`、`core.symlinks=false`（第 1 节预期成立）。新增 `.gitattributes`（`* text=auto eol=lf` + 二进制声明）消除 CRLF diff 噪音；`core.symlinks=false` 只影响仓库内符号链接，pnpm 的 `node_modules` 链接在文件系统层面，不受影响。
- M3 起需要新增的 `windows` features：______
- 舞台窗口样式（有边框/无边框）：**已确认推迟到 M3**，届时出对比截图目视定案（`docs/ROADMAP.md` 待评估表）。
- Electron / `windows` 升级重测：M4 发布前显式任务，需重跑 `spikes/stage0` 的 `overlay-window` 与 `ime-spike`。
- spike 代码迁移（ADR-0007 决策 4）：M2/M3 开工时把 `lens-demo` → `gs-win` 放大镜、`track-probe` → `gs-win` 跟踪与测试夹具、`overlay-window`/`ime-spike` → 窗口层与覆盖层、`zoom-math` → 视图状态机、`ipc-bench` → `gs-protocol` 基准；迁移后删除 spike 内重复实现入口，`spikes/stage0/` 冻结为结论存档。

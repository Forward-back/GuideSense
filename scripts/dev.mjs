// 开发入口（docs/归档/M1开工引导.md 6/7）：起 sidecar（debug 构建）+ Vite 渲染层 + Electron 控制面。
// 注意：渲染层由 Vite dev server 提供，Electron 主进程按 GS_RENDERER 环境变量决定加载 localhost 还是文件。
import { spawn, spawnSync } from "node:child_process";
import { randomBytes } from "node:crypto";
import { existsSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const repoRoot = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const args = process.argv.slice(2);
const skipBuild = args.includes("--no-build");
// 热路径像素循环（放大镜绘制、聚光遮罩、光标特效）对构建档位极其敏感：
// 实测 1920×1080 一帧遮罩 debug 76.7ms、release 1.55ms（50 倍，见
// `docs/04-进度记录.md` 2027-01-02 性能条目）。dev 是**给 owner 做真机观感验收**的入口，
// 用 debug 会把「卡顿」误判成产品问题，故默认 release；只有要断点调试 sidecar 本身时
// 才 `GS_SIDECAR_DEBUG=1`（首编约 1–2 分钟，增量快）。
const sidecarDebug = process.env.GS_SIDECAR_DEBUG === "1";
const sidecarProfile = sidecarDebug ? "debug" : "release";
// 报数时对账用的一行：卡顿类反馈若没先确认档位，结论可能整体作废（见上面注释与
// `docs/04-进度记录.md` 2027-01-02 性能条目——debug 与 release 差约 50 倍）。
console.log(
  `[dev] sidecar 档位：${sidecarProfile}` +
    (sidecarDebug ? "（GS_SIDECAR_DEBUG=1，性能数值不得用于判门槛）" : "")
);
const RENDERERS = { overlay: 5173, toolbar: 5174, settings: 5175 };
const children = [];
let closing = false;

function run(cmd, cmdArgs, opts = {}) {
  console.log(`$ ${cmd} ${cmdArgs.join(" ")}`);
  const res = spawnSync(cmd, cmdArgs, { cwd: repoRoot, stdio: "inherit", shell: false, ...opts });
  if (res.status !== 0) throw new Error(`${cmd} ${cmdArgs.join(" ")} 失败（退出码 ${res.status}）`);
}

function start(name, cmd, cmdArgs, env = {}) {
  const childEnv = { ...process.env, ...env };
  // pnpm 生命周期注入 ELECTRON_RUN_AS_NODE=1：被 electron.exe 继承会退化为纯 node 进程，
  // require("electron").app 变 undefined（主进程首行即崩）。GUI 子进程一律剔除。
  delete childEnv.ELECTRON_RUN_AS_NODE;
  const child = spawn(cmd, cmdArgs, { cwd: repoRoot, stdio: "inherit", shell: false, env: childEnv });
  child.on("exit", (code, signal) => {
    console.log(`[${name}] 退出 code=${code} signal=${signal}`);
    if (!closing) shutdown(code ?? 1);
  });
  children.push({ name, child });
  return child;
}

function shutdown(code = 0) {
  if (closing) return;
  closing = true;
  for (const { name, child } of children) {
    if (child.exitCode === null && child.signalCode === null) {
      console.log(`关闭 ${name}`);
      // Windows 下 SIGTERM 只杀 Electron 自身；用 taskkill /T 连子进程树一起收。
      spawnSync("taskkill", ["/PID", String(child.pid), "/T", "/F"], { stdio: "ignore", shell: false });
    }
  }
  setTimeout(() => process.exit(code), 300);
}

process.on("SIGINT", () => shutdown(130));
process.on("SIGTERM", () => shutdown(143));

// pnpm 解析链：GS_PNPM 显式指定 > PATH 上的 pnpm(.exe) > 用 node 直启 corepack dist
// （corepack.js）代理。Windows 下 spawn(shell:false) 无法执行 .cmd 垫片（pnpm.cmd/
// corepack.cmd 一律 status=null/EINVAL，Node ≥20 的 shell 注入防护），所以既不能
// 裸调 "pnpm" 也不能裸调 "corepack"——回退路线必须落到 node.exe + 纯 .js 入口。
function resolvePnpm() {
  if (process.env.GS_PNPM) return { cmd: process.env.GS_PNPM, prefix: [] };
  const probe = spawnSync("pnpm", ["-v"], { stdio: "ignore", shell: false });
  if (!probe.error && probe.status === 0) return { cmd: "pnpm", prefix: [] };
  const corepackJs = join(
    dirname(process.execPath),
    "node_modules",
    "corepack",
    "dist",
    "corepack.js"
  );
  if (existsSync(corepackJs)) return { cmd: process.execPath, prefix: [corepackJs, "pnpm"] };
  console.error(
    "找不到可用的 pnpm：请安装 pnpm（PATH 上有 pnpm.exe）或设置 GS_PNPM 指向可执行文件"
  );
  process.exit(1);
}
const { cmd: pnpmCmd, prefix: pnpmPrefix } = resolvePnpm();
const pa = (a) => [...pnpmPrefix, ...a];
const cargo = process.env.GS_CARGO ?? "cargo";
const electronBin = join(repoRoot, "node_modules", "electron", "dist", "electron.exe");

if (!skipBuild) {
  run(cargo, [
    "build",
    "--manifest-path",
    join("native", "Cargo.toml"),
    "-p",
    "gs-sidecar",
    ...(sidecarDebug ? [] : ["--release"]),
  ]);
  run(pnpmCmd, pa(["gen:protocol"]));
  run(pnpmCmd, pa(["exec", "tsc", "-b"]));
  // tsc 出的是 per-file preload（含 require("./channels.js")），sandbox:true 下加载即崩；
  // 必须再跑 esbuild 单文件打包，让 require.resolve("@guidesense/preload") 解析到单文件产物。
  run(pnpmCmd, pa(["build:preload"]));
}

if (!existsSync(electronBin)) {
  console.error("缺少 node_modules/electron/dist/electron.exe，先跑 pnpm install（必要时 pnpm approve-builds electron）");
  process.exit(1);
}

const sidecarExe = join(repoRoot, "native", "target", sidecarProfile, "gs-sidecar.exe");
if (!existsSync(sidecarExe)) {
  console.error(`缺少 sidecar 可执行文件: ${sidecarExe}`);
  process.exit(1);
}

// pipe 名与 token 由控制面生成，经环境变量传给 sidecar（ARCHITECTURE.md 9.1）。
const token = randomBytes(16).toString("hex");
const pipeName = `guidesense-${process.pid}-${token.slice(0, 8)}`;

for (const [name, port] of Object.entries(RENDERERS)) {
  start(
    `vite:${name}`,
    pnpmCmd,
    pa(["--filter", `@guidesense/renderer-${name}`, "exec", "vite", "--port", String(port), "--strictPort"]),
    { GS_RENDERER: name }
  );
}

const env = {
  GS_PIPE_NAME: pipeName,
  GS_SESSION_TOKEN: token,
  GS_SIDECAR_EXE: sidecarExe,
  GS_RENDERER_OVERLAY: `http://localhost:${RENDERERS.overlay}`,
  GS_RENDERER_TOOLBAR: `http://localhost:${RENDERERS.toolbar}`,
  GS_RENDERER_SETTINGS: `http://localhost:${RENDERERS.settings}`
};

start("electron", electronBin, [join(repoRoot, "src", "main", "out", "index.js")], env);
console.log(`dev 已启动：pipe=${pipeName} renderers=${Object.values(RENDERERS).join(", ")}`);

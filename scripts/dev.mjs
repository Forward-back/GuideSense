// 开发入口（docs/M1-bootstrap.md 6/7）：起 sidecar（debug 构建）+ Vite 渲染层 + Electron 控制面。
// 注意：渲染层由 Vite dev server 提供，Electron 主进程按 GS_RENDERER 环境变量决定加载 localhost 还是文件。
import { spawn, spawnSync } from "node:child_process";
import { randomBytes } from "node:crypto";
import { existsSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const repoRoot = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const args = process.argv.slice(2);
const skipBuild = args.includes("--no-build");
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

// pnpm 解析链：GS_PNPM 显式指定 > PATH 上的 pnpm > corepack 代理（`corepack pnpm …`）。
// 本机常态只有 corepack 而无 pnpm shim（spawn shell:false 不解析 .cmd，找不到就是
// status=null），此前 `pnpm gen:protocol` 直接崩在这里。
let pnpm = process.env.GS_PNPM ?? "pnpm";
let pnpmPrefix = [];
if (!process.env.GS_PNPM) {
  const probe = spawnSync("pnpm", ["-v"], { stdio: "ignore", shell: false });
  if (probe.error || probe.status !== 0) {
    pnpm = "corepack";
    pnpmPrefix = ["pnpm"];
  }
}
const pa = (a) => [...pnpmPrefix, ...a];
const cargo = process.env.GS_CARGO ?? "cargo";
const electronBin = join(repoRoot, "node_modules", "electron", "dist", "electron.exe");

if (!skipBuild) {
  run(cargo, ["build", "--manifest-path", join("native", "Cargo.toml"), "-p", "gs-sidecar"]);
  run(pnpm, pa(["gen:protocol"]));
  run(pnpm, pa(["exec", "tsc", "-b"]));
}

if (!existsSync(electronBin)) {
  console.error("缺少 node_modules/electron/dist/electron.exe，先跑 pnpm install（必要时 pnpm approve-builds electron）");
  process.exit(1);
}

const sidecarExe = join(repoRoot, "native", "target", "debug", "gs-sidecar.exe");
if (!existsSync(sidecarExe)) {
  console.error(`缺少 sidecar 可执行文件: ${sidecarExe}`);
  process.exit(1);
}

// pipe 名与 token 由控制面生成，经环境变量传给 sidecar（ARCHITECTURE.md 9.1）。
const token = randomBytes(16).toString("hex");
const pipeName = `guidesense-${process.pid}-${token.slice(0, 8)}`;

for (const [name, port] of Object.entries(RENDERERS)) {
  start(`vite:${name}`, pnpm, pa(["--filter", `@guidesense/renderer-${name}`, "exec", "vite", "--port", String(port), "--strictPort"]), { GS_RENDERER: name });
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

// 生成 TS 协议类型：跑 native 的 gen-ts，把产物落到 src/shared/src/protocol/generated/。
// 注意必须与 `src/shared/src/protocol/index.ts` 里 re-export 的 `./generated/index.js` 同一路径，
// 也与 scripts/check-protocol.mjs 的 genDir 一致；两处路径不一致会让陈旧检查形同虚设。
// 用相对 native/ 的路径调用，避免依赖调用方的 shell 语义（见 docs/M1-bootstrap.md 5）。
import { spawnSync } from "node:child_process";
import { mkdirSync, existsSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const repoRoot = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const outDir = join(repoRoot, "src", "shared", "src", "protocol", "generated");
mkdirSync(outDir, { recursive: true });

const cargo = process.env.GS_CARGO ?? "cargo";
const res = spawnSync(
  cargo,
  ["run", "--manifest-path", join("native", "Cargo.toml"), "-p", "gs-protocol", "--bin", "gen-ts", "--", outDir],
  { cwd: repoRoot, stdio: "inherit", shell: false }
);

if (res.error) {
  console.error(`gen-ts 启动失败: ${res.error.message}`);
  process.exit(1);
}
if (res.status !== 0) {
  console.error(`gen-ts 退出码 ${res.status}`);
  process.exit(res.status ?? 1);
}
if (!existsSync(join(outDir, "index.ts"))) {
  console.error(`缺少生成入口: ${join(outDir, "index.ts")}`);
  process.exit(1);
}
console.log(`protocol types -> ${outDir}`);

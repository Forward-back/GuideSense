// 跨语言协议一致性检查（无构建依赖，可直接跑）：
// 1) native 侧常量 <-> src/shared 常量；2) 生成物是否过期（重跑 gen-ts 到临时目录做 diff）；3) 生成物完整性。
import { spawnSync } from "node:child_process";
import { mkdtempSync, readFileSync, readdirSync, existsSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const repoRoot = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const genDir = join(repoRoot, "src", "shared", "src", "protocol", "generated");
const failures = [];
const note = (msg) => failures.push(msg);

function readText(rel) {
  return readFileSync(join(repoRoot, rel), "utf8");
}

// --- 1. 常量对齐 ---
const ts = readText(join("src", "shared", "src", "constants.ts"));
const tsConst = (name) => {
  const m = ts.match(new RegExp(`export const ${name}\\s*(:[^=]+)?=\\s*(.+?);\\s*(?:\\r?\\n|$)`));
  if (!m) return undefined;
  // 先去掉 `as const` 后缀，再剥引号（顺序反了会留下带引号的值，比对必然失败）。
  return m[2].trim().replace(/ as const$/, "").replace(/^"(.*)"$/, "$1");
};
const tsMagic = tsConst("PROTOCOL_MAGIC");
const tsVersion = tsConst("PROTOCOL_VERSION");
const tsHeader = tsConst("HEADER_BYTES");

// native 侧常量落在 consts.rs（MAGIC/PROTOCOL_VERSION/HEADER_SIZE/MAX_PAYLOAD）与 codec.rs（帧头编解码）。
const protoSrc = [
  "native/crates/gs-protocol/src/consts.rs",
  "native/crates/gs-protocol/src/codec.rs",
  "native/crates/gs-protocol/src/frame.rs",
  "native/crates/gs-protocol/src/constants.rs",
  "native/crates/gs-protocol/src/lib.rs",
]
  .filter((p) => existsSync(join(repoRoot, p)))
  .map(readText)
  .join("\n");

const rsConst = (name) => {
  const m = protoSrc.match(new RegExp(`const ${name}[^=]*=\\s*([^;]+);`));
  return m ? m[1].trim() : undefined;
};
const rsMagicBytes = protoSrc.match(/MAGIC[^=]*=\s*\*?b"([^"]+)"/)?.[1];
const rsVersion = protoSrc.match(/(?:PROTOCOL_)?VERSION\s*:\s*u8\s*=\s*(\d+)/)?.[1] ?? rsConst("PROTOCOL_VERSION");
const rsHeader = protoSrc.match(/HEADER_(?:BYTES|LEN|SIZE)[^=]*=\s*([^;]+);/)?.[1]?.trim();

if (rsMagicBytes === undefined) note("native 侧未找到 magic 常量");
else if (rsMagicBytes !== tsMagic) note(`magic 不一致: native=${rsMagicBytes} shared=${tsMagic}`);
if (rsVersion !== undefined && tsVersion !== undefined && String(rsVersion) !== String(tsVersion)) {
  note(`version 不一致: native=${rsVersion} shared=${tsVersion}`);
}
if (rsHeader !== undefined && tsHeader !== undefined && !/^[0-9]+$/.test(rsHeader)) {
  note(`native header 长度不是字面量，无法比对: ${rsHeader}`);
} else if (rsHeader !== undefined && String(rsHeader) !== String(tsHeader)) {
  note(`header 长度不一致: native=${rsHeader} shared=${tsHeader}`);
}

// --- 2. 生成物存在性与标记 ---
if (!existsSync(genDir)) {
  note(`缺少生成目录 ${genDir}，先跑 pnpm gen:protocol`);
} else {
  const files = readdirSync(genDir).filter((f) => f.endsWith(".ts"));
  if (files.length === 0) note("生成目录为空");
  if (!files.includes("index.ts")) note("生成目录缺少 index.ts");
  const marked = files.filter((f) => /it generated|do not edit|自动生成/i.test(readFileSync(join(genDir, f), "utf8")));
  if (marked.length !== files.length) note(`${files.length - marked.length}/${files.length} 个生成文件缺少 do-not-edit 标记`);
  const combined = files.map((f) => readFileSync(join(genDir, f), "utf8")).join("\n");
  for (const want of ["Hello", "HelloAck", "ViewFrame", "ConfigUpdate", "AnnotationRenderSync"]) {
    if (!new RegExp(`\\b${want}\\b`).test(combined)) note(`生成物缺少类型 ${want}`);
  }
}

// --- 3. 生成物是否过期 ---
const cargo = process.env.GS_CARGO ?? "cargo";
const tmp = mkdtempSync(join(tmpdir(), "gs-proto-"));
const res = spawnSync(
  cargo,
  ["run", "--manifest-path", join("native", "Cargo.toml"), "-p", "gs-protocol", "--bin", "gen-ts", "--", tmp],
  { cwd: repoRoot, stdio: "inherit", shell: false }
);
if (res.status !== 0) {
  note(`重新生成失败（cargo 退出码 ${res.status}）`);
} else {
  const norm = (dir) =>
    readdirSync(dir)
      .filter((f) => f.endsWith(".ts"))
      .map((f) => [f, readFileSync(join(dir, f), "utf8").replace(/\r\n/g, "\n").trim()])
      .sort(([a], [b]) => a.localeCompare(b));
  const a = norm(tmp);
  const b = existsSync(genDir) ? norm(genDir) : [];
  if (JSON.stringify(a.map(([n]) => n)) !== JSON.stringify(b.map(([n]) => n))) {
    note("生成物文件名清单与 native 定义不一致，需要重跑 pnpm gen:protocol");
  } else {
    for (const [name, text] of a) {
      const other = b.find(([n]) => n === name);
      if (other && other[1] !== text) note(`${name} 已过期，需要重跑 pnpm gen:protocol`);
    }
  }
}
rmSync(tmp, { recursive: true, force: true });

if (failures.length) {
  console.error("协议一致性检查失败:");
  for (const f of failures) console.error(" - " + f);
  process.exit(1);
}
console.log("协议一致性检查通过");

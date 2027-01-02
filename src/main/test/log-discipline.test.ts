/**
 * 日志纪律回归测（批 6G，钉住 ADR-0009 决策补充 6）
 *
 * 为什么是静态源扫描：窗口标题唯一会经过的可观测点是主进程日志，而那几行落在
 * `src/main/src/index.ts` 的订阅回调里——它要 Electron 运行时（`app`/`BrowserWindow`/
 * 真实 sidecar 进程），vitest 里起不来，跑不了行为测。所以这里改扫源码：规则一旦破
 * （后人顺手写 `console.log(entry.title)` 或把整帧 `JSON.stringify` 进日志），本测立刻红。
 *
 * 规则出处：`docs/决策记录/ADR-0009-PlanB舞台源显式选择演示窗口.md` 决策补充 6——
 * 「窗口标题一律不落日志（属屏幕内容范畴），只落 HWND 数值 / 进程名 / 字节数」。
 * 允许落：hwnd、进程名（`process`）、条目计数、seq、失效原因枚举。禁止落：title。
 */

import { readFileSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..", "..", "..");

/** 读源码；CRLF/LF 都行，按行返回 { n, text }。 */
function lines(rel: string): { n: number; text: string }[] {
  return readFileSync(path.join(ROOT, rel), "utf8")
    .replace(/^\uFEFF/, "")
    .split(/\r?\n/)
    .map((text, i) => ({ n: i + 1, text }));
}

/** 标题可能出现的形态：`title` 标识符、`.title` 取值、`title:` 构造、模板里的 `${...title...}`。 */
const TITLE_RE = /\btitle\b/i;
/** 一条日志调用：console.log/warn/error/info/debug，或注入了的 logger.*( 同形)。 */
const LOG_CALL_RE = /\b(?:console\.\w+|logger\.\w+)\s*\(/;

/** 命中 = 某行既在打日志又提到 title。跨行的日志调用不在本规则覆盖面内（现有代码没有这种写法）。 */
function logLinesMentioningTitle(rel: string): string[] {
  return lines(rel)
    .filter(({ text }) => LOG_CALL_RE.test(text) && TITLE_RE.test(text))
    .map(({ n, text }) => `${rel}:${n}: ${text.trim()}`);
}

/** 与窗口列表/失效相关的文件——标题只可能从这两条消息流进来。 */
const WINDOW_FILES = [
  "src/main/src/index.ts",
  "src/main/src/state.ts",
  "src/main/src/ipc.ts",
  "src/main/src/sidecar/frames.ts",
  "src/main/src/sidecar/supervisor.ts",
  "src/main/src/sidecar/outbox.ts",
  "src/main/src/sidecar/status.ts",
  "src/preload/src/index.ts",
];

describe("日志纪律：窗口标题不落日志（ADR-0009 补充 6）", () => {
  it.each(WINDOW_FILES)("主进程与控制面 %s 的日志调用不引用 title", (rel) => {
    expect(logLinesMentioningTitle(rel)).toEqual([]);
  });

  it("index.ts 不把整帧 JSON.stringify 进日志（帧里带 title）", () => {
    // 反向兜底：即便有人不写 title 字样，把 list/entries/frame 整个序列化也会漏标题。
    const offenders = lines("src/main/src/index.ts")
      .filter(({ text }) => LOG_CALL_RE.test(text) && /JSON\.stringify\s*\([^)]*(?:list|entries|frame|info|msg)/i.test(text))
      .map(({ n, text }) => `index.ts:${n}: ${text.trim()}`);
    expect(offenders).toEqual([]);
  });

  it("supervisor.ts 序列化的是 fatal 帧本身，不含窗口列表负载", () => {
    const offenders = lines("src/main/src/sidecar/supervisor.ts")
      .filter(({ text }) => /JSON\.stringify\s*\([^)]*(?:list|entries|window)/i.test(text))
      .map(({ n, text }) => `supervisor.ts:${n}: ${text.trim()}`);
    expect(offenders).toEqual([]);
  });

  it("设置页「演示窗口」组件内零日志（UI 层不打任何 console）", () => {
    const hits = lines("src/renderer/settings/src/window-picker.tsx").filter(({ text }) => LOG_CALL_RE.test(text));
    expect(hits.map(({ n, text }) => `window-picker.tsx:${n}: ${text.trim()}`)).toEqual([]);
  });
});

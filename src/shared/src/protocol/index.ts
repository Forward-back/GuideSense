/**
 * 协议类型的唯一对外入口：只 re-export 生成物（勿在此重复定义消息结构，ARCHITECTURE.md 9.2.1）。
 * 生成物路径 `./generated/` 由 `pnpm gen:protocol` 产出并入库；`pnpm check:protocol` 校验其非空且包含断言的标记串。
 */
export * from "./generated/index.js";

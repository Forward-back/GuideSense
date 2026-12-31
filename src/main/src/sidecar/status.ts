/**
 * 侧车监管的对外类型面（从 supervisor.ts 拆出，supervisor 保持精简）。
 * 渲染进程用的是 preload/out/channels.ts 的 SidecarSnapshotDto——两者结构同形，
 * status 事件经 index.ts 直接 broadcast，不做字段映射。
 */

import type { SidecarStatusWire } from "@guidesense/shared";
import type { Capabilities, DegradeInfo, RenderAnnotation, RegisteredWindow } from "./types.js";

/**
 * 状态清单的真相源在 shared（`SIDECAR_STATUSES` 运行时数组）：渲染层要给每个状态配文案，
 * 而联合类型在运行时不存在，写漏一个状态无人察觉（批 1 OCR）。此处派生，不再手写第二份。
 */
export type SidecarStatus = SidecarStatusWire;

export interface SidecarSnapshot {
	status: SidecarStatus;
	detail: string;
	capabilities: Capabilities | null;
	/** hello_ack.appVersion / windowsEdition（native 回报，替代旧草案的 systemVersion）。 */
	appVersion: string | null;
	windowsEdition: string | null;
	degraded: DegradeInfo[];
}

export interface SupervisorDeps {
	exePath: string;
	pipeName: string;
	/** GS_SESSION_TOKEN 原值（十六进制或十进制字符串）；GSIP 层换算为 u64。 */
	token: string;
	appVersion: string;
	/** hello 载荷易变部分：每次连接现取（设置可能已变）。 */
	buildHelloSettings: () => Record<string, unknown>;
	/** 当前应注册的窗口集（hwnd 数值化；显示器变化时由 index 触发 registerWindows）。 */
	buildWindows: () => RegisteredWindow[];
}

export interface SupervisorEvents {
	status: [SidecarSnapshot];
	renderSync: [annotations: RenderAnnotation[]];
	degrade: [feature: string, reason: string];
}

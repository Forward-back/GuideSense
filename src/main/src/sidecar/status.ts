/**
 * 侧车监管的对外类型面（从 supervisor.ts 拆出，supervisor 保持精简）。
 * 渲染进程用的是 preload/out/channels.ts 的 SidecarSnapshotDto——两者结构同形，
 * status 事件经 index.ts 直接 broadcast，不做字段映射。
 */

import type { Capabilities, DegradeInfo, RenderAnnotation, RegisteredWindow } from "./types.js";

export type SidecarStatus = "stopped" | "starting" | "online" | "restarting" | "offline" | "rejected";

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

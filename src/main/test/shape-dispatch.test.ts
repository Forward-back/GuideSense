/**
 * 批 5C C4：设置 → 形状帧 / 样式帧的下发口径。
 *
 * 钉住三条容易漂的行为：
 * - 形状只在选项变化时发（`onSettingsChanged` 每次提交都会跑，滑杆拖动会连发几十次）；
 * - 「圆角矩形」发的是 `null`（清除自定义，跟随 sidecar 默认），不是重抄一份 roundRect；
 * - 聚光参数并进**同一条** `fx.style` 的 `spotlight` 子对象（样式槽单槽覆盖，拆两条会互相冲掉）。
 *
 * 同 script-dispatch.test.ts：`state.ts` 经 `ipc.ts` 顶部 import electron，本文件只 mock 模块本身。
 */
import { beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("electron", () => ({ ipcMain: { handle: vi.fn(), removeHandler: vi.fn() } }));

import { SETTING_DEFAULTS, type Settings } from "@guidesense/shared";
import {
	appState,
	onSettingsChanged,
	resetShapeDispatchState,
	resetScriptDispatchState,
} from "../src/state.js";
import type { SidecarSupervisor } from "../src/sidecar/supervisor.js";
import type { ShapeSetBody } from "../src/sidecar/types.js";
import type { WindowsManager } from "../src/windows.js";

const shapes: ShapeSetBody[] = [];
const styles: Record<string, unknown>[] = [];

function settingsWith(patch: Partial<Settings>): Settings {
	return { ...SETTING_DEFAULTS, ...patch } as Settings;
}

beforeEach(() => {
	shapes.length = 0;
	styles.length = 0;
	appState.windows = { applySettings: () => {}, broadcast: () => {} } as unknown as WindowsManager;
	appState.sidecar = {
		sendConfigUpdate: () => {},
		sendMaster: () => {},
		sendZoomEnabled: () => {},
		sendMagnifier: () => {},
		sendFx: () => {},
		sendFxStyle: (params: Record<string, unknown>) => {
			styles.push(params);
		},
		sendShape: (target: ShapeSetBody["target"], shape: ShapeSetBody["shape"]) => {
			shapes.push({ target, shape });
		},
		sendScript: () => false,
		getSnapshot: () => ({
			status: "online",
			detail: "",
			capabilities: null,
			appVersion: "0",
			windowsEdition: null,
			degraded: [],
			scriptStatus: null,
		}),
	} as unknown as SidecarSupervisor;
	// 两个变化门都是模块级状态，用例之间必须清干净
	resetShapeDispatchState();
	resetScriptDispatchState();
});

describe("magnifier.shape → shape.set", () => {
	it("首次提交发一条 magnifier 形状帧，圆角矩形是 null", () => {
		onSettingsChanged(settingsWith({ "magnifier.shape": "rounded-rect" }));
		expect(shapes).toEqual([{ target: "magnifier", shape: null }]);
	});

	it("换成圆形发显式 kind，再换回圆角矩形又发 null", () => {
		onSettingsChanged(settingsWith({ "magnifier.shape": "circle" }));
		expect(shapes[0]?.shape?.kind).toBe("circle");
		onSettingsChanged(settingsWith({ "magnifier.shape": "rounded-rect" }));
		expect(shapes.length).toBe(2);
		expect(shapes[1]).toEqual({ target: "magnifier", shape: null });
	});

	it("形状没变时不补发：拖聚光滑杆几十次不该产生几十条形状帧", () => {
		onSettingsChanged(settingsWith({ "magnifier.shape": "rect" }));
		expect(shapes.length).toBe(1);
		for (const dim of [0.1, 0.2, 0.3, 0.4]) {
			onSettingsChanged(settingsWith({ "magnifier.shape": "rect", "fx.spotParams": { ...SETTING_DEFAULTS["fx.spotParams"], dim } }));
		}
		expect(shapes.length, "形状帧必须被变化门挡住").toBe(1);
	});
});

describe("fx.spotParams → fx.style.params.spotlight", () => {
	it("与光环参数同一条消息，键名对齐 fxstyle.rs", () => {
		onSettingsChanged(settingsWith({ "fx.spotParams": { dim: 0.4, radiusLogicalPx: 220, featherLogicalPx: 12 } }));
		expect(styles.length).toBe(1);
		const spot = styles[0]!.spotlight as Record<string, number>;
		expect(spot).toEqual({ radiusLogicalPx: 220, dim: 0.4, featherLogicalPx: 12 });
		// 光环参数仍在同一条里（拆两条 = 后一条把样式槽覆盖掉）
		expect(styles[0]!.innerRadiusLogicalPx).toBe(SETTING_DEFAULTS["fx.ringParams"].innerRadiusLogicalPx);
	});
});

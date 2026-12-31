/**
 * 工具条可见性裁决（批 1）：最终显示 = 总开关 enabled && 用户意图 toolbarUserVisible。
 *
 * 单独成模块的原因：state.ts（IPC 路径）与 index.ts（托盘路径）必须用同一份裁决，
 * 而两者都 import electron，纯函数放它们里面就进不了 src/main/test 的快测面。
 */
export function resolveToolbarVisibility(enabled: boolean, userWants: boolean): boolean {
	return enabled && userWants;
}

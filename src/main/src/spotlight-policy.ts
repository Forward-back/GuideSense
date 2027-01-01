/**
 * 聚光打开后本进程置顶带的重排判定（批 5C C2）。
 *
 * 为什么需要：聚光压暗层是 sidecar 特效线程后建出来的置顶窗，上屏即落在置顶带顶部，
 * 会把标注覆盖层与工具条一起压暗——而 `docs/02-架构设计.md` §4.2 要求压暗在标注层**之下**。
 * 带内次序只能「后抬者胜出」：`SetWindowPos(HWND_BOTTOM)` 那条路已被真机探针证伪
 * （实测会清掉本层的 `WS_EX_TOPMOST`，压暗直接掉出置顶带、被讲解内容盖住；见
 * `native/crates/gs-win/src/spotlayer.rs` 模块头与 `spotlayer_tests::probe_hwnd_bottom_*`）。
 * 环层与压暗层同在特效线程，由 sidecar 自己 `place_below` 解决；标注层/工具条属 Electron，
 * 只能由本进程用 `setAlwaysOnTop` 重排（`WindowsManager.reassertTopmostBand`）。
 */

/** 重排的延时（ms）。特效线程最长 33ms 一拍（`fxspot.rs` 的 `SPOT_MIN_SUBMIT`），
 * 压暗层要等下一拍才建出来；立即重排会跑在建层之前而白做，故留两拍以上余量。
 * 只做一次性延时、不周期运行——关掉聚光时压暗层已销毁，层序自然回来。
 * 定时器由 `state.ts` 的 `scheduleBandReassert` 持有并合并连发（每次设置提交都会判一次）。
 *
 * 批 5C C2.5 起这是**兜底**而非唯一触发：真触发源是 sidecar 的 `fx.spot.shown` 边沿
 * （`state.onSpotShownEdge`）。设置提交那一刻层还没建起来，且建层失败会退避重试，
 * 单靠延时要么排早（压暗层随后又站到顶部）要么白排；两条路都留着，谁先到都只重排一次。 */
export const SPOT_BAND_REASSERT_MS = 120;

/**
 * 是否需要重排本进程置顶带。总开关与聚光**同时**为真才需要：
 * sidecar 在 `master.set` 处合成总开关（`server.rs` 的 `fx_effective`），
 * `enabled=false` 时压暗层根本不会上屏，此时动层序只是白做一次窗口位置调用。
 */
export function needsTopmostBandReassert(enabled: boolean, spotlight: boolean): boolean {
	return enabled && spotlight;
}

/**
 * `fx.spot.shown` 边沿的去重键（批 5C C2.5）。
 *
 * 键 = `shown:gen`，判据是**相等即重复**，不是「代际小即迟到」：`gen` 只在 sidecar 进程内
 * 单调递增，sidecar 重启后归 1，按大小过滤会把重启之后所有真边沿全部丢掉（层序从此再不重排）。
 */
export function spotEdgeKey(shown: boolean, gen: number): string {
	return `${shown}:${gen}`;
}

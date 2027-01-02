/** 文案键：zh-CN 与 en 必须同时齐全，缺失由单元测试挡住（tests/unit/i18n.test.ts）。 */

import type { SidecarStatusWire } from "./constants.js";
import type { CapabilityId, WindowInvalidReason } from "./protocol/index.js";

export const MESSAGES = {
  "zh-CN": {
    "app.name": "GuideSense",
    "tray.title": "GuideSense 演示增强",
    "tray.toggleMaster": "启用/停用所有功能",
    "tray.openSettings": "打开设置",
    "tray.quit": "退出",
    "tray.retrySidecar": "重试连接渲染服务",
    "toolbar.togglePen": "画笔",
    "toolbar.toggleEraser": "橡皮",
    "toolbar.toggleText": "文字",
    "toolbar.toggleHighlighter": "荧光笔",
    "toolbar.hide": "隐藏工具条（托盘可再开）",
    "toolbar.drag": "拖动",
    "toolbar.undo": "撤销",
    "toolbar.redo": "重做",
    "toolbar.clearLayer": "清除本层",
    "toolbar.toggleMagnifier": "局部放大镜",
    "toolbar.toggleMirrorZoom": "整屏放大",
    "toolbar.cycleHighlightMode": "切换高亮模式",
    // 批 6E：工具条「舞台源」标签（ADR-0009 补充 1/3：工具条只显示当前舞台源与原因，不做下拉）。
    // 状态区是整条唯一的弹性项，860×76 下实际只剩约 141px（算账见 toolbar/src/styles.css 末段注释），
    // 所以可见文案一律最短口径，完整说明进 title/aria（note.*）。`invalid.*` 键名与生成物
    // WindowInvalidReason 字面量一一对应（同步约束口径同上 window.unfit/invalid 注释）。
    // 与设置页的分工：这里能省则省——acquisitionFailed 用「采不到画面」而不是设置页的
    // 「该窗口采不到画面」，差的 4 个字正是工具条放不下的预算；标题一律不显示（补充 6）。
    "toolbar.source.auto": "自动：当前前台",
    "toolbar.source.locked": "已锁定",
    "toolbar.source.invalid.closed": "窗口已关闭",
    "toolbar.source.invalid.minimized": "已暂停",
    "toolbar.source.invalid.acquisitionFailed": "采不到画面",
    "toolbar.source.note.reverted": "已回到跟随前台",
    "toolbar.source.note.settings": "设置页「演示窗口」可改",
    "status.sidecar.online": "渲染服务已连接",
    "status.sidecar.stopped": "渲染服务未启动",
    "status.sidecar.starting": "正在连接渲染服务…",
    "status.sidecar.restarting": "渲染服务离线，正在重连…",
    "status.sidecar.offline": "渲染服务离线，可在托盘重试",
    "status.sidecar.rejected": "渲染服务拒绝了连接（协议版本不匹配）",
    "status.degraded.planB": "整屏放大已切换为单窗口模式",
    "status.degraded.mirrorZoom": "整屏放大不可用",
    "status.degraded.magnifier": "放大镜不可用",
    "status.degraded.capture": "屏幕捕获不可用",
    "status.degraded.tracking": "锚点跟踪不可用",
    "status.degraded.overlay": "标注层不可用",
    "status.degraded.inputHooks": "输入钩子未在场，快捷键改由应用内兜底（可能被其他程序占用）",
    "settings.section.zoom": "整屏放大",
    "settings.section.magnifier": "局部放大镜",
    "settings.section.fx": "光标特效",
    "settings.section.capture": "捕获与可见性",
    "settings.section.system": "系统",
    "settings.field.scaleDefault": "默认倍率",
    "settings.field.holdButton": "按住放大按键",
    "settings.field.excludeFromCapture": "从共享画面隐藏辅助窗口",
    "settings.field.zoom.mirrorEnabled": "启用整屏镜像放大",
    "settings.field.zoom.minScale": "最小倍率",
    "settings.field.zoom.maxScale": "最大倍率",
    "settings.field.zoom.wheelStep": "滚轮步进",
    "settings.field.magnifier.enabled": "启用局部放大镜",
    "settings.field.magnifier.scale": "放大镜倍率",
    "settings.field.magnifier.sizeLogicalPx": "画面尺寸（逻辑像素）",
    "settings.field.magnifier.shape": "外形",
    "settings.field.fx.highlightRing": "光标高亮环",
    "settings.field.fx.clickRipple": "点击波纹",
    "settings.field.fx.spotlight": "聚光灯",
    "settings.field.fx.spotParams": "聚光参数",
    "settings.field.fx.ringParams": "光环参数",
    "settings.field.capture.sessionMode": "共享会话模式",
    "settings.field.system.launchAtLogin": "登录时自动启动",
    "settings.field.system.language": "界面语言",
    "settings.field.enabled": "启用 GuideSense",
    "settings.field.magnifier.sizeLogicalPx.width": "宽度（逻辑像素）",
    "settings.field.magnifier.sizeLogicalPx.height": "高度（逻辑像素）",
    "settings.field.fx.ringParams.innerRadiusLogicalPx": "内半径（逻辑像素）",
    "settings.field.fx.ringParams.thicknessLogicalPx": "环宽（逻辑像素）",
    "settings.field.fx.ringParams.amplitude": "动效振幅",
    "settings.field.fx.ringParams.frequency": "动效频率",
    "settings.field.fx.ringParams.smoothness": "平滑度",
    "settings.field.fx.ringParams.color": "光环颜色",
    "settings.field.fx.spotParams.dim": "压暗强度",
	// 措辞与 Rust 侧对齐：`spotmask.rs` 全程叫「洞」（洞半径/挖洞），英文同口径 hole，
	// 别一边写「光圈」一边写 "Hole"——同一根滑杆在两种语言下指向不同概念（OCR 批 5C C4）。
	"settings.field.fx.spotParams.radiusLogicalPx": "透光孔半径（逻辑像素）",
    "settings.field.fx.spotParams.featherLogicalPx": "边缘羽化（逻辑像素）",
    "settings.field.fx.script": "自定义特效脚本",
    "settings.field.fx.script.enabled": "启用脚本",
    "settings.field.fx.script.source": "脚本正文",
    "settings.enum.zoom.holdButton.XBUTTON2": "鼠标侧键（前进）",
    "settings.enum.zoom.holdButton.XBUTTON1": "鼠标侧键（后退）",
    "settings.enum.system.language.zh-CN": "简体中文",
    "settings.enum.system.language.en": "English",
    "settings.enum.magnifier.shape.rounded-rect": "圆角矩形",
    "settings.enum.magnifier.shape.circle": "圆形",
    "settings.enum.magnifier.shape.rect": "矩形",
    "settings.enum.capture.sessionMode.auto": "自动",
    "settings.enum.capture.sessionMode.alwaysOn": "始终共享",
    "settings.issue.clamped": "已夹紧到合法范围",
    "settings.issue.invalid": "值不合法，已恢复默认",
    "settings.script.idle": "未启用：当前使用内置样式",
    "settings.script.pending": "已保存，等待渲染服务确认…",
    "settings.script.running": "脚本生效中",
    "settings.script.rejected": "脚本装载失败，已回落内置样式",
    "settings.script.disabled": "脚本因连续超时被停用；改脚本或关掉开关才会恢复",
    "settings.script.empty": "正文为空：开着开关也等于内置样式",
    "settings.script.overLimit": "正文超出大小上限，未保存",
    "settings.script.unsaved": "未保存（离开输入框即保存）",
    "settings.script.unsupported": "当前渲染服务版本不支持自定义脚本，请更新后重试",
    // 批 6B：Plan B 舞台源「演示窗口」选择器（ADR-0009）。`unfit.*`/`invalid.*` 的键名与生成物
    // 字面量（WindowUnfitReason / WindowInvalidReason）一一对应——Rust 侧新增变体时这两张表要在
    // window-picker.tsx 里同步，`Record<…>` 会当场编译报错，不会静默显示裸码（口径同 i18n.ts 的 DEGRADE_KEYS）。
    "settings.window.title": "演示窗口",
    "settings.window.hint": "指定 Plan B 舞台源要显示的演示窗口；不选则跟随当前前台窗口。",
    "settings.window.auto": "自动跟随前台（默认）",
    "settings.window.foreground": "当前前台",
    "settings.window.refresh": "刷新列表",
    "settings.window.retry": "重试",
    "settings.window.pending": "正在获取窗口列表…",
    "settings.window.empty": "没有可列出的演示窗口",
    "settings.window.unpin": "取消钉住，回到自动跟随",
    "settings.window.failed": "窗口列表获取失败，请重试",
    "settings.window.untitled": "（无标题）",
    "settings.window.unfit.notCapturable": "无法捕获",
    "settings.window.unfit.zeroClient": "画面尺寸为零（可能已最小化）",
    "settings.window.invalidated": "演示窗口已失效，已切回自动跟随",
    "settings.window.invalid.closed": "窗口已关闭",
    "settings.window.invalid.minimized": "已暂停",
    "settings.window.invalid.acquisitionFailed": "该窗口采不到画面",
    "settings.title": "GuideSense 设置",
    "settings.banner.corruptBackup": "设置文件损坏，已备份为 settings.json.bak 并回落默认值。"
  },
  "en": {
    "app.name": "GuideSense",
    "tray.title": "GuideSense presentation assist",
    "tray.toggleMaster": "Enable / disable all features",
    "tray.openSettings": "Open settings",
    "tray.quit": "Quit",
    "tray.retrySidecar": "Retry render service connection",
    "toolbar.togglePen": "Pen",
    "toolbar.toggleEraser": "Eraser",
    "toolbar.toggleText": "Text",
    "toolbar.toggleHighlighter": "Highlighter",
    "toolbar.hide": "Hide toolbar (reopen from tray)",
    "toolbar.drag": "Drag",
    "toolbar.undo": "Undo",
    "toolbar.redo": "Redo",
    "toolbar.clearLayer": "Clear layer",
    "toolbar.toggleMagnifier": "Magnifier",
    "toolbar.toggleMirrorZoom": "Screen zoom",
    "toolbar.cycleHighlightMode": "Cycle highlight mode",
    "toolbar.source.auto": "Auto: foreground",
    "toolbar.source.locked": "Locked",
    "toolbar.source.invalid.closed": "Window closed",
    "toolbar.source.invalid.minimized": "Paused",
    "toolbar.source.invalid.acquisitionFailed": "No capture",
    "toolbar.source.note.reverted": "Back to following the foreground window",
    "toolbar.source.note.settings": "Change it in Settings → Demo window",
    "status.sidecar.online": "Render service connected",
    "status.sidecar.stopped": "Render service not started",
    "status.sidecar.starting": "Connecting to render service…",
    "status.sidecar.restarting": "Render service offline, reconnecting…",
    "status.sidecar.offline": "Render service offline; retry from the tray",
    "status.sidecar.rejected": "Render service rejected the connection (protocol mismatch)",
    "status.degraded.planB": "Screen zoom switched to per-window mode",
    "status.degraded.mirrorZoom": "Screen zoom unavailable",
    "status.degraded.magnifier": "Magnifier unavailable",
    "status.degraded.capture": "Screen capture unavailable",
    "status.degraded.tracking": "Anchor tracking unavailable",
    "status.degraded.overlay": "Annotation layer unavailable",
    "status.degraded.inputHooks": "Input hooks inactive; shortcuts fall back to in-app hotkeys (may be taken by other apps)",
    "settings.section.zoom": "Screen zoom",
    "settings.section.magnifier": "Magnifier",
    "settings.section.fx": "Cursor effects",
    "settings.section.capture": "Capture and visibility",
    "settings.section.system": "System",
    "settings.field.scaleDefault": "Default scale",
    "settings.field.holdButton": "Hold-to-zoom button",
    "settings.field.excludeFromCapture": "Hide helper windows from shared screen",
    "settings.field.zoom.mirrorEnabled": "Enable screen zoom",
    "settings.field.zoom.minScale": "Minimum scale",
    "settings.field.zoom.maxScale": "Maximum scale",
    "settings.field.zoom.wheelStep": "Wheel step",
    "settings.field.magnifier.enabled": "Enable magnifier",
    "settings.field.magnifier.scale": "Magnifier scale",
    "settings.field.magnifier.sizeLogicalPx": "View size (logical px)",
    "settings.field.magnifier.shape": "Shape",
    "settings.field.fx.highlightRing": "Cursor highlight ring",
    "settings.field.fx.clickRipple": "Click ripple",
    "settings.field.fx.spotlight": "Spotlight",
    "settings.field.fx.spotParams": "Spotlight parameters",
    "settings.field.fx.ringParams": "Ring parameters",
    "settings.field.capture.sessionMode": "Shared-screen session mode",
    "settings.field.system.launchAtLogin": "Launch at sign-in",
    "settings.field.system.language": "UI language",
    "settings.field.enabled": "Enable GuideSense",
    "settings.field.magnifier.sizeLogicalPx.width": "Width (logical px)",
    "settings.field.magnifier.sizeLogicalPx.height": "Height (logical px)",
    "settings.field.fx.ringParams.innerRadiusLogicalPx": "Inner radius (logical px)",
    "settings.field.fx.ringParams.thicknessLogicalPx": "Ring thickness (logical px)",
    "settings.field.fx.ringParams.amplitude": "Motion amplitude",
    "settings.field.fx.ringParams.frequency": "Motion frequency",
    "settings.field.fx.ringParams.smoothness": "Smoothness",
    "settings.field.fx.ringParams.color": "Ring color",
    "settings.field.fx.spotParams.dim": "Dim strength",
    "settings.field.fx.spotParams.radiusLogicalPx": "Hole radius (logical px)",
    "settings.field.fx.spotParams.featherLogicalPx": "Edge feather (logical px)",
    "settings.field.fx.script": "Custom effect script",
    "settings.field.fx.script.enabled": "Enable script",
    "settings.field.fx.script.source": "Script source",
    "settings.enum.zoom.holdButton.XBUTTON2": "Mouse side button (forward)",
    "settings.enum.zoom.holdButton.XBUTTON1": "Mouse side button (back)",
    "settings.enum.system.language.zh-CN": "简体中文",
    "settings.enum.system.language.en": "English",
    "settings.enum.magnifier.shape.rounded-rect": "Rounded rectangle",
    "settings.enum.magnifier.shape.circle": "Circle",
    "settings.enum.magnifier.shape.rect": "Rectangle",
    "settings.enum.capture.sessionMode.auto": "Automatic",
    "settings.enum.capture.sessionMode.alwaysOn": "Always share",
    "settings.issue.clamped": "Clamped to the valid range",
    "settings.issue.invalid": "Invalid value; reset to default",
    "settings.script.idle": "Off: built-in style is in use",
    "settings.script.pending": "Saved; waiting for the render service to confirm…",
    "settings.script.running": "Script is active",
    "settings.script.rejected": "Script failed to load; fell back to the built-in style",
    "settings.script.disabled": "Script disabled after repeated timeouts; edit it or turn the switch off to restore",
    "settings.script.empty": "Empty source: the built-in style is used even with the switch on",
    "settings.script.overLimit": "Source exceeds the size limit; not saved",
    "settings.script.unsaved": "unsaved (saves on blur)",
    "settings.script.unsupported": "This render-service version does not support custom scripts; update and retry",
    "settings.window.title": "Demo window",
    "settings.window.hint": "Pick the window Plan B shows as the stage source; leave it on auto to follow the foreground window.",
    "settings.window.auto": "Follow foreground (default)",
    "settings.window.foreground": "Foreground",
    "settings.window.refresh": "Refresh list",
    "settings.window.retry": "Retry",
    "settings.window.pending": "Fetching the window list…",
    "settings.window.empty": "No demo windows to list",
    "settings.window.unpin": "Unpin, back to auto follow",
    "settings.window.failed": "Couldn't fetch the window list; retry",
    "settings.window.untitled": "(untitled)",
    "settings.window.unfit.notCapturable": "Can't be captured",
    "settings.window.unfit.zeroClient": "Zero client size (possibly minimized)",
    "settings.window.invalidated": "Pinned window lost; switched back to auto follow",
    "settings.window.invalid.closed": "Window closed",
    "settings.window.invalid.minimized": "Paused",
    "settings.window.invalid.acquisitionFailed": "Couldn't capture this window",
    "settings.title": "GuideSense Settings",
    "settings.banner.corruptBackup": "Settings file was corrupt; it was backed up to settings.json.bak and defaults were restored."
  }
} as const;

export type MessageKey = keyof (typeof MESSAGES)["zh-CN"];
export type Locale = keyof typeof MESSAGES;

/** 取文案；缺键直接抛，让测试和开发期立刻看到，而不是静默回退成 key。 */
export function translate(locale: Locale, key: MessageKey): string {
  const table = MESSAGES[locale] as Record<string, string | undefined>;
  const value = table[key];
  if (value === undefined) throw new Error(`missing message ${locale}:${String(key)}`);
  return value;
}

/**
 * 降级条目的用户文案：feature 是协议枚举 `CapabilityId`，此前工具条把裸枚举名（`tracking`）
 * 直接渲染给用户看（视觉 P0）。键类型取生成物 union：协议新增能力而这里漏配文案，编译期就报错，
 * 不会静默退回裸枚举名。线上遇到未知值（旧 sidecar / 协议演进）回落原文，不空不崩。
 *
 * 放在 shared 而不是渲染层：这是纯 locale 逻辑，放进 renderer 包就进了不了 vitest 快测面
 * （tests/unit 与 renderer 属不同 tsconfig 项目，跨项目 import 会被 composite 拦）。
 */
const DEGRADE_KEYS: Record<CapabilityId, MessageKey> = {
  mirrorZoom: "status.degraded.mirrorZoom",
  magnifier: "status.degraded.magnifier",
  capture: "status.degraded.capture",
  tracking: "status.degraded.tracking",
  overlay: "status.degraded.overlay",
  inputHooks: "status.degraded.inputHooks"
};

export function degradeLabel(locale: Locale, feature: string): string {
  const key = DEGRADE_KEYS[feature as CapabilityId];
  return key === undefined ? feature : translate(locale, key);
}

/**
 * 侧车状态文案。原先 `starting/restarting/stopped` 全折叠成「离线」，而 offline 的文案写着
 * 「正在重启」——四态读成一态、文案与实际相反（supervisor 的 offline = 退避预算耗尽，
 * 不再自动重连）。状态集合取 shared 的 `SidecarStatusWire`（主进程类型同源派生），
 * 未知值一律回落 offline 文案。
 */
const STATUS_KEYS: Record<SidecarStatusWire, MessageKey> = {
  stopped: "status.sidecar.stopped",
  starting: "status.sidecar.starting",
  online: "status.sidecar.online",
  restarting: "status.sidecar.restarting",
  offline: "status.sidecar.offline",
  rejected: "status.sidecar.rejected"
};

export function sidecarStatusLabel(locale: Locale, status: string): string {
  return translate(locale, STATUS_KEYS[status as SidecarStatusWire] ?? "status.sidecar.offline");
}

/**
 * 批 6E：工具条「舞台源」标签的裁决（ADR-0009 补充 1/3）。抽成 shared 纯函数的理由同
 * `degradeLabel`：纯 locale 逻辑放进渲染层包就进不了 vitest 快测面（tests/unit 与 renderer
 * 属不同 tsconfig 项目，跨项目 import 会被 composite 拦），而两态 + 三个失效原因的组合在真机上
 * 要凑齐现场才能逐条目视验，靠测守住比靠手搓场景便宜得多。
 *
 * 口径：
 * - 能力位由调用侧按 `capabilities.windowTarget === true` 判等后传入（老 sidecar 缺键是
 *   undefined，不能当可用）。不可用返回 null：工具条整段不渲染，界面与旧版完全一致。
 * - 未钉住 → 「自动：当前前台」；已钉住 → 「已锁定：#尾4」（补充 3 要求两态必须读得出区别）。
 *   只显示 hwnd 尾 4 位，**不显示窗口标题**：标题属屏幕内容（补充 6），工具条按零新数据面处理，
 *   尾数写法同 settings/src/window-picker.tsx:78。
 * - `window.invalidated` 优先于两态：同一段改显原因短文案。失效即已回退自动源，所以这里
 *   不再带旧句柄——留着会读成「仍然锁在这个窗口上」，与事实相反。下一次状态推送自然消失
 *   （主进程推 window.invalidated 的同刻已 emitState，改钉/重连会把 windowInvalidated 清零）。
 * - 未知 reason 回落原文、不空不崩（口径同 `degradeLabel`）。主进程解码已把未知值整帧丢掉
 *   （src/main/src/sidecar/frames.ts:403 按 WINDOW_INVALID_REASONS 白名单校验，真相源
 *   native/crates/gs-protocol/src/window.rs:90），界面几乎收不到第四个值——这里仍兜底，
 *   是不假设解码侧永远比渲染侧先升级。
 * - 入参刻意不含窗口标题与进程名：类型层面就挡住了「顺手显示标题」，也就没有新数据面。
 */
const SOURCE_INVALID_KEYS: Record<WindowInvalidReason, MessageKey> = {
  closed: "toolbar.source.invalid.closed",
  minimized: "toolbar.source.invalid.minimized",
  acquisitionFailed: "toolbar.source.invalid.acquisitionFailed"
};

export interface StageSourceSnapshot {
  /** `capabilities.windowTarget === true` 的判定结果。 */
  readonly capable: boolean;
  /** 钉住的舞台源句柄（真相源 Outbox.lastWindowTarget）；null = 未钉住，跟随前台。 */
  readonly windowTarget: number | null;
  /** 最近一次 window.invalidated 的 reason；null = 无失效。未知值原样透传。 */
  readonly invalidReason: string | null;
}

export interface StageSourceLabel {
  /** 胶囊内可见的短文案（宽度预算全花在这里）。 */
  readonly text: string;
  /** title / aria 的全口径：短文案 + 回退说明 + 改动入口。 */
  readonly title: string;
  /** 失效态：工具条据此走警示色（同降级芯片的色）。 */
  readonly invalid: boolean;
}

export function stageSourceLabel(locale: Locale, snapshot: StageSourceSnapshot): StageSourceLabel | null {
  if (!snapshot.capable) return null;
  // 标点按 locale 走，同工具条既有拼接口径（src/renderer/toolbar/src/App.tsx:63-64）：
  // 全角冒号/分号会出现在英文界面里。
  const colon = locale === "zh-CN" ? "：" : ": ";
  const sep = locale === "zh-CN" ? "；" : "; ";
  const where = translate(locale, "toolbar.source.note.settings");
  if (snapshot.invalidReason !== null) {
    const key = SOURCE_INVALID_KEYS[snapshot.invalidReason as WindowInvalidReason];
    const text = key === undefined ? snapshot.invalidReason : translate(locale, key);
    return { text, title: `${text}${sep}${translate(locale, "toolbar.source.note.reverted")}${sep}${where}`, invalid: true };
  }
  if (snapshot.windowTarget !== null) {
    const text = `${translate(locale, "toolbar.source.locked")}${colon}#${String(snapshot.windowTarget).slice(-4)}`;
    return { text, title: `${text}${sep}${where}`, invalid: false };
  }
  const text = translate(locale, "toolbar.source.auto");
  return { text, title: `${text}${sep}${where}`, invalid: false };
}

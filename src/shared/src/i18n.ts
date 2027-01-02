/** 文案键：zh-CN 与 en 必须同时齐全，缺失由单元测试挡住（tests/unit/i18n.test.ts）。 */

import type { SidecarStatusWire } from "./constants.js";
import type { CapabilityId } from "./protocol/index.js";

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

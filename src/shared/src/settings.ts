/**
 * 设置 schema：键名、类型与默认值的唯一定义处（Electron 侧持久化，见 ARCHITECTURE.md §10）。
 * 新增设置项必须同时补 `SETTING_DEFAULTS` 与单元测试（tests/unit 会检查 zh-CN/en 文案键齐全）。
 */

export type Settings = {
  schemaVersion: number;
  enabled: boolean;
  "zoom.mirrorEnabled": boolean;
  "zoom.defaultScale": number;
  "zoom.minScale": number;
  "zoom.maxScale": number;
  "zoom.wheelStep": number;
  "zoom.holdButton": string;
  "magnifier.enabled": boolean;
  "magnifier.scale": number;
  "magnifier.sizeLogicalPx": { width: number; height: number };
  "magnifier.shape": "rounded-rect" | "circle" | "rect";
  "fx.highlightRing": boolean;
  "fx.clickRipple": boolean;
  "fx.spotlight": boolean;
  "fx.ringParams": {
    innerRadiusLogicalPx: number;
    thicknessLogicalPx: number;
    amplitude: number;
    frequency: number;
    smoothness: number;
    color: string;
  };
  "capture.excludeFromCapture": boolean;
  "capture.sessionMode": "auto" | "alwaysOn";
  "system.launchAtLogin": boolean;
  "system.language": "zh-CN" | "en";
};

export const SETTING_DEFAULTS: Settings = {
  schemaVersion: 1,
  enabled: true,
  "zoom.mirrorEnabled": false,
  "zoom.defaultScale": 1.5,
  "zoom.minScale": 1.25,
  "zoom.maxScale": 2.5,
  "zoom.wheelStep": 0.05,
  "zoom.holdButton": "XBUTTON2",
  "magnifier.enabled": false,
  "magnifier.scale": 1.75,
  "magnifier.sizeLogicalPx": { width: 280, height: 210 },
  "magnifier.shape": "rounded-rect",
  "fx.highlightRing": true,
  "fx.clickRipple": false,
  "fx.spotlight": false,
  "fx.ringParams": {
    innerRadiusLogicalPx: 26,
    thicknessLogicalPx: 6,
    amplitude: 0.18,
    frequency: 6,
    smoothness: 0.6,
    color: "#FF9500"
  },
  "capture.excludeFromCapture": false,
  "capture.sessionMode": "auto",
  "system.launchAtLogin": false,
  "system.language": "zh-CN"
};

export type SettingKey = keyof Settings;

export const SETTING_KEYS = Object.keys(SETTING_DEFAULTS) as SettingKey[];

/**
 * 有取值范围的项：越界值在加载与写入时都要夹紧，不能直接透传给 sidecar。
 * 导出给渲染层（settings 表单的 min/max 直接引用，避免双处镜像漂移）。
 */
export const SETTING_RANGES: Partial<Record<SettingKey, readonly [number, number]>> = {
  "zoom.defaultScale": [1.25, 2.5],
  "zoom.minScale": [1.05, 2.5],
  "zoom.maxScale": [1.05, 4],
  "zoom.wheelStep": [0.01, 0.5],
  "magnifier.scale": [1.25, 2.5]
};

export type SettingIssue = { key: SettingKey; reason: "unknown" | "clamped" | "invalid"; from: unknown; to: unknown };

/** 用未知对象合并出安全的设置：未知键丢弃，数值越界夹紧，类型不符回退默认值。 */
export function sanitizeSettings(input: unknown): { settings: Settings; issues: SettingIssue[] } {
  const issues: SettingIssue[] = [];
  const src = (input ?? {}) as Record<string, unknown>;
  const out = structuredClone(SETTING_DEFAULTS) as unknown as Record<string, unknown>;
  for (const key of Object.keys(src)) {
    if (!(key in SETTING_DEFAULTS)) continue;
    const k = key as SettingKey;
    const def = (SETTING_DEFAULTS as unknown as Record<string, unknown>)[k];
    const raw = src[k];
    if (typeof def === "number" && typeof raw === "number" && Number.isFinite(raw)) {
      const range = SETTING_RANGES[k];
      const value = range ? Math.min(Math.max(raw, range[0]), range[1]) : raw;
      if (range && value !== raw) issues.push({ key: k, reason: "clamped", from: raw, to: value });
      out[k] = value;
    } else if (typeof def === "boolean" && typeof raw === "boolean") {
      out[k] = raw;
    } else if (typeof def === "string" && typeof raw === "string") {
      if (k === "magnifier.shape" && !["rounded-rect", "circle", "rect"].includes(raw)) {
        issues.push({ key: k, reason: "invalid", from: raw, to: def });
      } else if (k === "system.language" && !["zh-CN", "en"].includes(raw)) {
        issues.push({ key: k, reason: "invalid", from: raw, to: def });
      } else {
        out[k] = raw;
      }
    } else if (
      (k === "magnifier.sizeLogicalPx" || k === "fx.ringParams") &&
      raw !== null &&
      typeof raw === "object"
    ) {
      out[k] = mergeShaped(def, raw, k, issues);
    } else if (raw !== undefined) {
      issues.push({ key: k, reason: "invalid", from: raw, to: def });
    }
  }
  return { settings: out as unknown as Settings, issues };
}

/** 对象型设置逐字段夹紧/回退，避免半截对象进入快照。 */
function mergeShaped(
  def: unknown,
  raw: object,
  key: SettingKey,
  issues: SettingIssue[]
): unknown {
  const out: Record<string, unknown> = structuredClone(def) as Record<string, unknown>;
  const defaults = def as Record<string, unknown>;
  for (const [field, value] of Object.entries(raw)) {
    if (!(field in defaults)) continue;
    const d = defaults[field];
    if (typeof d === "number" && typeof value === "number" && Number.isFinite(value)) {
      out[field] = field === "color" ? value : Math.max(0, value);
    } else if (typeof d === "string" && typeof value === "string") {
      out[field] = value;
    } else if (typeof d === "number" || typeof d === "string") {
      issues.push({ key, reason: "invalid", from: value, to: d });
    }
  }
  return out;
}

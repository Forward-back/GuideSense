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
    // 出厂值以 PRD 为准（批 5B owner 问答卡条目 ③）：`docs/01-产品需求文档.md:159` 写的是
    // 内径约 40 逻辑像素、环厚约 2 逻辑像素、边缘波动约 ±2px @ 0.3Hz（3 秒一次呼吸）。
    // PRD 那句「±2px @ 0.3Hz」是**时间呼吸**，落在 `fxpaint.rs` 的 `BREATH_AMP_LOGICAL` = 2.0；
    // `amplitude` 只管「环不是正圆」的空间波瓣，是**相对**中心线半径的系数，故取 0.02
    // （≈ 0.02 × 41 ≈ ±0.8 逻辑像素）。两者同相时环边总位移峰值约 ±2.8px，比 PRD 单项口径略大，
    // 已列进批 5B §五 请 owner 真机判「克制」观感（`native/crates/gs-win/src/fxpaint.rs:26-33`）。
    // 颜色是 PRD 未定的设计项（问题卡条目 2：「先给默认值，真机看观感再调」）。
    innerRadiusLogicalPx: 40,
    thicknessLogicalPx: 2,
    amplitude: 0.02,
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

/**
 * 对象型设置的逐字段范围（批 5A）。`SETTING_RANGES` 只覆盖标量键，而
 * `magnifier.sizeLogicalPx` 的 width/height 直接决定放大镜窗口尺寸，越界值会一路传到
 * sidecar（`lensctl.rs` 的 `SIZE_MIN_LOGICAL=80` / `SIZE_MAX_LOGICAL=1200` 是最后防线）。
 * 控制平面同样夹一遍并回报 `clamped` issue，让设置页能看到"你写的值被改了"，
 * 而不是静默生效一个和输入不同的尺寸。上下限与 Rust 侧常量必须一致；另外逻辑上限只是防呆，
 * sidecar 每拍还会按当前显示器跨度再夹一次（`lensctl.rs` 的 `clamp_to_monitor`）。
 *
 * 键类型收窄到「对象型设置键 × 其字段名」（OCR 批 5A）：原先子字段是裸 `string`，
 * 写成 `widht` 也能编译，而 `mergeShaped` 取不到范围就静默退回旧的 `Math.max(0, ·)` 分支，
 * 夹紧无声失效——与本表注释里的强约束不符。现在拼错字段名是编译错误。
 */
/** 值为对象型的设置键（只有这些键需要逐字段范围）。 */
type ObjectSettingKey = {
  [K in keyof Settings]: Settings[K] extends object ? K : never;
}[keyof Settings];

/** 对象型设置的字段名并集（`width` / `height` / `innerRadiusLogicalPx` …）。 */
type ObjectSettingField = Settings[ObjectSettingKey] extends infer V
  ? V extends object
    ? keyof V
    : never
  : never;

export const SETTING_OBJECT_RANGES: Partial<
  Record<ObjectSettingKey, Partial<Record<ObjectSettingField, readonly [number, number, number?]>>>
> = {
  "magnifier.sizeLogicalPx": { width: [80, 1200, 10], height: [80, 1200, 10] },
  // 第三项是**步进**：number 输入默认 step=1，比率类字段（amplitude/smoothness）没有小数步进
  // 就会处于 stepMismatch，微调箭头在 [0,1] 之间只能跳 0/1（OCR 批 5B 中危 9）。
  // 数值区间的 sidecar 对应物是 `native/crates/gs-sidecar/src/fxstyle.rs:59-65`；`color` 不在表里
  // （它是字符串，由 sidecar 的 `parse_hex_color` 兜底并回 `Degrade` 点名，设置页走 color 控件）。
  "fx.ringParams": {
    innerRadiusLogicalPx: [0, 160],
    thicknessLogicalPx: [1, 40],
    amplitude: [0, 0.5, 0.05],
    frequency: [0, 24],
    smoothness: [0, 1, 0.05]
  }
};

/**
 * 消费侧唯一入口：按设置键 + 字段名取声明范围。字段名在调用处来自
 * `Object.entries`（`string`），故这里做一次受控放宽——把 cast 收在一处，
 * 表本身的拼写正确性仍由上面的窄字面量类型保证。
 */
export function settingFieldRange(
  key: SettingKey,
  field: string
): readonly [number, number, number?] | undefined {
  const table = SETTING_OBJECT_RANGES as unknown as Partial<
    Record<string, Partial<Record<string, readonly [number, number, number?]>>>
  >;
  return table[key]?.[field];
}

/**
 * 枚举型设置的取值清单（批 1 上移到 shared）：原先只存在于 settings 渲染层的
 * form-schema.ts，主进程与 i18n 门禁都摸不到，于是下拉里裸显 XBUTTON2 / rounded-rect
 * 这类线值。表单下拉与文案键 `settings.enum.<设置键>.<值>` 都以这里为准
 * （tests/unit/i18n.test.ts 逐值门禁）。
 */
export const SETTING_ENUMS = {
  "magnifier.shape": ["rounded-rect", "circle", "rect"],
  "capture.sessionMode": ["auto", "alwaysOn"],
  "system.language": ["zh-CN", "en"],
  "zoom.holdButton": ["XBUTTON2", "XBUTTON1"]
} as const satisfies Partial<Record<SettingKey, readonly string[]>>;

/**
 * sanitize 回报的问题。`reason` 只有两类：未知键走 `sanitizeSettings` 的静默丢弃
 * （丢弃项没有合法 `SettingKey` 可填，硬造一条会让 UI 显示一个用户没写过的键名），
 * 所以这里不再有 "unknown"（批 1 OCR：该值全仓从不发出，对应的 `settings.issue.unknown`
 * 文案是不可达的死键）。
 */
export type SettingIssue = { key: SettingKey; reason: "clamped" | "invalid"; from: unknown; to: unknown };

/** sanitize 可能回报的问题种类（文案键 `settings.issue.<reason>`）。 */
export const SETTING_ISSUE_REASONS = ["clamped", "invalid"] as const;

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
      // 枚举合法性一律由 SETTING_ENUMS 裁决（批 1 OCR：原先这里硬写两份清单，
      // capture.sessionMode 与 zoom.holdButton 根本不校验，任意字符串能一路进快照，
      // 设置页 <select> 收到无对应 <option> 的值 → 空下拉且不报错）。
      const allowed: readonly string[] | undefined = (SETTING_ENUMS as Partial<Record<SettingKey, readonly string[]>>)[k];
      if (allowed && !allowed.includes(raw)) {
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
      const range = settingFieldRange(key, field);
      if (range) {
        // 批 5A：有声明范围的字段夹紧到上下限并回报 clamped（原先只有 Math.max(0,·)，
        // 写 99999 也会被接受）。
        const clamped = Math.min(Math.max(value, range[0]), range[1]);
        if (clamped !== value) issues.push({ key, reason: "clamped", from: value, to: clamped });
        out[field] = clamped;
      } else {
        out[field] = field === "color" ? value : Math.max(0, value);
      }
    } else if (typeof d === "string" && typeof value === "string") {
      out[field] = value;
    } else if (typeof d === "number" || typeof d === "string") {
      issues.push({ key, reason: "invalid", from: value, to: d });
    }
  }
  return out;
}

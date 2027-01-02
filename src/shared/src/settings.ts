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
  /**
   * 批 5C C4：聚光参数（PRD FR-06「聚光在 MVP 保持内置样式（仅开关与参数）」里的“参数”）。
   * 数值经 `fx.style.params` 的 `spotlight` 子对象下发（构造点 `src/main/src/shape-policy.ts`），
   * 上下限与 `native/crates/gs-win/src/spotmask.rs` 的 `SPOT_*` 常量同口径。
   * 形状仍不可选：`shape.set{target:"spotlight"}` 已通，但 PRD 要聚光保持内置样式，故本批不接 UI。
   */
  "fx.spotParams": { dim: number; radiusLogicalPx: number; featherLogicalPx: number };
  "fx.ringParams": {
    innerRadiusLogicalPx: number;
    thicknessLogicalPx: number;
    amplitude: number;
    frequency: number;
    smoothness: number;
    color: string;
  };
  /**
   * 批 5C C3：用户特效脚本沙箱。`enabled` 是**总闸**（关=不发脚本，sidecar 卸掉回到内置样式），
   * `source` 是脚本文本，`""` 表示「用内置样式」（sidecar 侧把空白串也归一成 None）。
   * 脚本只经专用消息 `script.set` 下发，**不进** `config.update` / hello 快照（剥离口 =
   * `src/main/src/sidecar/outbox.ts` 的 `sidecarSettingsSnapshot`）。
   */
  "fx.script": { enabled: boolean; source: string };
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
  // 出厂值取 spotmask.rs 的默认三元组（半径 160 逻辑像素、压暗 0.55、羽化 32 逻辑像素），
  // 与「用户没碰过滑杆时看到的画面」完全一致——控制面不预设第二套观感值。
  "fx.spotParams": { dim: 0.55, radiusLogicalPx: 160, featherLogicalPx: 32 },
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
  // 批 5C C3 出厂默认：脚本关闭、正文空（owner 第九轮问答卡；PRD FR-06 是可选增强，
  // 默认不开才符合「不写代码的讲解者一切照旧」）。关掉时控制面发 `source:null` 让 sidecar 卸引擎
  // 回内置样式，`source` 里的内容仍留在设置里，用户重新打开即回上次那份。
  "fx.script": { enabled: false, source: "" },
  "capture.excludeFromCapture": false,
  "capture.sessionMode": "auto",
  "system.launchAtLogin": false,
  "system.language": "zh-CN"
};

export type SettingKey = keyof Settings;

export const SETTING_KEYS = Object.keys(SETTING_DEFAULTS) as SettingKey[];

/**
 * 脚本正文的 UTF-8 字节上限（批 5C C3）。与 sidecar 的
 * `native/crates/gs-protocol/src/script.rs:15` `SCRIPT_SOURCE_MAX_BYTES` 同值：超限**整份拒绝**
 * 回落空串，不截断装载——截断后的脚本语法多半已坏，明确拒绝比偷改用户代码诚实（同该文件注释的理由）。
 * 控制面先夹一道是为了让设置页当场回报，而不是等 sidecar 回 `rejected`。
 */
export const FX_SCRIPT_SOURCE_MAX_BYTES = 256 * 1024;

/** 复用的编码器：本函数在设置页每次按键与每次写入都会被调用，正文可达 256 KiB，
 *  每调一次 `new TextEncoder()` 只是白增分配压力（OCR 批 5C C3 收口轮）。 */
const UTF8_ENCODER = new TextEncoder();

/** UTF-8 字节数（`TextEncoder` 在主进程与 renderer 都可用，不引依赖）。 */
export function utf8ByteLength(text: string): number {
  return UTF8_ENCODER.encode(text).length;
}

/**
 * 只判「是否超过 `cap`」用的字节数（批 5C C3 收口轮）：累计一旦越过 `cap` 立即返回，不再整份
 * 重编码。设置页的字节计数挂在 textarea 上，**每敲一个字都要跑一遍**，正文上限 256 KiB——
 * 全量 `encode()` 在贴一大份脚本时会明显卡手，而 UI 只需要知道「超了没」。
 * 返回值语义：`<= cap` 时是精确字节数；超过 `cap` 时是**越界处的**字节数（可能大于真实值截断点，
 * 调用方只该用来判超限，别当精确长度显示）。需要精确值的地方（写盘校验、日志）用 [`utf8ByteLength`]。
 */
export function utf8ByteLengthCapped(text: string, cap: number): number {
  // 每个 UTF-16 码元至少贡献 1 字节，故码元数已超上限就不必再算。
  if (text.length > cap) return cap + 1;
  let bytes = 0;
  for (const ch of text) {
    const cp = ch.codePointAt(0) ?? 0;
    bytes += cp < 0x80 ? 1 : cp < 0x800 ? 2 : cp < 0x10000 ? 3 : 4;
    if (bytes > cap) return bytes;
  }
  return bytes;
}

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
  },
  // 批 5C C4：与 `native/crates/gs-win/src/spotmask.rs:25-33` 逐字同口径
  // （`SPOT_RADIUS_MIN/MAX = 40/800`、`SPOT_DIM_MIN/MAX = 0/0.9`、`SPOT_FEATHER_MIN/MAX = 0/160`）。
  // 控制面先夹一遍是为了让设置页看得见「你写的值被改了」，sidecar 的 `SpotStyle::clamped()` 是最后防线。
  "fx.spotParams": {
    dim: [0, 0.9, 0.05],
    radiusLogicalPx: [40, 800, 10],
    featherLogicalPx: [0, 160, 5]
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
      // 对象型键按 `typeof def` 判，不再手抄键名清单（抄的是 `magnifier.sizeLogicalPx` /
      // `fx.ringParams` / `fx.script` 三个，与出厂值形态完全等价）。手抄的害处：以后新增对象型
      // 设置项而忘了补进清单，它会静默掉进 `else` 分支被报成 `non-object`（OCR 批 5C C3 收口轮）。
      typeof def === "object" &&
      def !== null &&
      raw !== null &&
      typeof raw === "object"
    ) {
      out[k] = mergeShaped(def, raw, k, issues);
    } else if (raw !== undefined) {
      // 对象型键收到非对象时，`from` 只报类型：脚本正文可能被当成 `fx.script` 递进来，
      // 而 issue 会随 IPC 回到渲染层并可能被写进日志——安全基线要求不落用户内容（批 5C C3）。
      issues.push({
        key: k,
        reason: "invalid",
        from: typeof def === "object" ? `non-object:${typeof raw}` : raw,
        to: def
      });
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
      // 批 5C C3：`fx.script.source` 走同一条 string 分支，但正文受字节上限约束——超限整份拒绝
      // 回落默认空串（sidecar 的 `SCRIPT_SOURCE_MAX_BYTES` 同口径，见 `script.rs:13-15`）。
      // issue 的 `from` **不放正文**（可能几十 KB 且属用户内容，安全基线不落日志），只报字节数。
      if (key === "fx.script" && field === "source") {
        const bytes = utf8ByteLength(value);
        if (bytes > FX_SCRIPT_SOURCE_MAX_BYTES) {
          // 语义是「整份拒绝、回落默认空串」（下面 `continue` 不赋值），不是夹紧到 256 KiB。
          // 报 `clamped` + `to: 262144 bytes` 会让用户以为「脚本被截到上限并已生效」
          // （OCR 批 5C C3 中危）；`to` 给实际结果值（空串）。
          issues.push({ key, reason: "invalid", from: `${bytes} bytes`, to: "" });
          continue;
        }
      }
      out[field] = value;
    } else if (typeof d === "boolean" && typeof value === "boolean") {
      // 批 5C C3 新增：`fx.script` 是首个带布尔子字段的对象型设置。原先没有这条分支，
      // 布尔子字段会静默落到「既不匹配也不报错」的空档（旧对象键的子字段全是 number/string）。
      out[field] = value;
    } else if (typeof d === "number" || typeof d === "string" || typeof d === "boolean") {
      // `fx.script` 的子字段类型不符时，`from` 也只报类型：塞进来的可能是对象（里面装着正文），
      // 而 issue 会随 IPC 回渲染层并可能被写进日志（安全基线，同 :227 的顶层口径）。
      issues.push({
        key,
        reason: "invalid",
        from: key === "fx.script" ? `${field}:${typeof value}` : value,
        to: d
      });
    }
  }
  return out;
}

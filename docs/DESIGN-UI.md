# GuideSense × Raycast 视觉规范落地（UI 设计系统映射）

> 本文是 **视觉事实源**，供后续新页面（引导浮层、托盘菜单、报告窗等）直接照抄。
> 上游规范：Raycast 设计系统逆向文档 `DESIGN.md`（约 41KB，逐节引用其章节名，如「Surface Colors」）。
> 代码落点：设计令牌与组件词汇集中在 [`src/renderer/raycast.css`](../src/renderer/raycast.css)，三个页面各自 `@import` 后只写页面级差异。
> 范围：**纯视觉**。IPC、preload、主进程、状态机、`draw.ts` 画布绘制一律未改；信息架构与控件顺序保持原样。

---

## 1. 三条硬规则（贯穿全部页面）

1. **禁用 `box-shadow`**。DESIGN.md「Elevation & Depth」明确 Raycast 系统内没有任何 drop-shadow，层级完全来自 4 段表面色阶 + 1px hairline。本仓库三个渲染页内 `box-shadow` 出现次数为 0（focus 用 `outline`，不用阴影）。**例外**：浮动工具条 `.gs-bar` 与提示泡 `.gs-tip` 在 §13 改走 Apple 材质档，投影按语境分层。
2. **chrome 层单色**。DESIGN.md「Do's and Don'ts」：饱和色只允许出现在插画里，UI chrome 保持单色。因此工具条选中态不再是蓝色（原 `--accent: #0a84ff`），改为 `surface-card` 芯片；状态色仅用于 soft 徽标与文字。
3. **每屏最多一个纯白实心 CTA**。见 [4. 主 CTA](#4-主-cta)。当前三页没有该元素（设置页改动即时落盘，无「保存」按钮），类已备好。

---

## 2. Token 表（原值，勿凭感觉调）

全部定义在 [raycast.css:12-81](../src/renderer/raycast.css#L12-L81)。前缀 `--gs-`，值为 DESIGN.md「Precise Values」原值。

### 2.1 表面阶梯 —「Surface Colors」

| Token | 值 | 用途 |
| --- | --- | --- |
| `--gs-canvas` | `#07080a` | 页面最底（settings 页 body、toolbar 窗体圆角外露出的那层） |
| `--gs-surface` | `#0d0d0d` | 容器底：段控件、输入框、提示气泡 |
| `--gs-surface-elevated` | `#101111` | 中性徽标底（`{component.badge-pro}` 档） |
| `--gs-surface-card` | `#121212` | **选中态芯片**、keycap 渐变起点 |
| `--gs-button-fg` | `#18191a` | 深色面性按钮（本项目暂未使用，保留原值以便后续） |
| `--gs-hairline` | `#242728` | 1px 边框主力（所有容器描边、分隔线） |
| `--gs-hairline-soft` | `rgba(255,255,255,.08)` | 弱分隔 |
| `--gs-hairline-strong` | `rgba(255,255,255,.16)` | 强调描边、色板描边、hover 边框 |
| `--gs-hover` | `rgba(255,255,255,.04)` | hover 色阶——**本地补齐**，见 [7.1](#71-hover-色阶known-gaps-补齐) |

### 2.2 文字阶梯 —「Text Colors」

| Token | 值 | 三级分工（工具窗语义） |
| --- | --- | --- |
| `--gs-ink` | `#f4f4f6` | 一级：组标题、选中项文字、输入值 |
| `--gs-charcoal` | `#d3d3d4` | 备用（营销页用得更多） |
| `--gs-body` | `#cdcdcd` | 二级：正文、字段名、控件文字 |
| `--gs-mute` | `#9c9c9d` | 三级：原始键名、子字段说明、ghost 默认色 |
| `--gs-ash` | `#6a6b6c` | 四级：占位、未选中滑块、禁用 |
| `--gs-stone` | `#434345` | 五级：最弱符号（拖动把手的点阵） |
| `--gs-on-primary` | `#000000` | 白 CTA 上的字色 |

### 2.3 品牌与状态 —「Brand & Accent / Semantic Colors」

状态色 **只允许** `soft 底（15% alpha）+ 主色文字` 的徽标形态；红色斜纹带（`hero-stripe-*`）是 hero 专属，工具窗禁用。

| 语义 | 主色 | soft 底 | 类 |
| --- | --- | --- | --- |
| primary | `#ffffff` | — | `.gs-cta` |
| primary-pressed | `#e8e8e8` | — | `.gs-cta:hover` |
| info | `#57c1ff` | `rgba(87,193,255,.15)` | `.gs-badge-info` |
| success | `#59d499` | `rgba(89,212,153,.15)` | `.gs-badge-success`（已连接） |
| warning | `#ffc533` | `rgba(255,197,51,.15)` | `.gs-badge-warning`（降级、备份提示条） |
| danger | `#ff6161` | `rgba(255,97,97,.15)` | `.gs-badge-danger`（协议被拒、钳制说明） |
| keycap 渐变 | `#121212 → #0d0d0d` | — | `--gs-key-from/--gs-key-to` |

### 2.4 圆角 / 间距 / 字号刻度

- 圆角 —「Border Radius Scale」：`xs 4`（徽标、keycap）· `sm 6`（段内芯片、气泡）· `md 8`（段控件容器、输入框、CTA）· `lg 10`（工具条胶囊）· `xl 16`（大卡片）· `full 9999`（**只给芯片/圆点/滑块，不给按钮组**）。
- 间距 —「Spacing System」：`xxs 2 · xs 4 · sm 8 · md 12 · lg 16 · xl 24 · xxl 32`（`section 96` 属营销页节奏，工具窗不用）。
- 字号：工具窗只取 `caption-sm 12 / caption-md 13 / body-sm 14 / body-md 16 / heading-sm 18 / heading-xl 24` 六档（`--gs-text-*`）。

---

## 3. 组件语汇

命名一律 `gs-` 前缀，定义在 [raycast.css:107-331](../src/renderer/raycast.css#L107-L331)。

### 3.1 段控件（命令面板行语言）
DESIGN.md `{component.command-palette-row}` / `row-active`。

- 容器 `.gs-seg`：`--gs-surface` 底 + 1px `--gs-hairline` + `rounded.md` + 2px padding + 2px gap。
- 项目 `.gs-seg-item`：26×26、`rounded.sm`、透明底、`--gs-body` 字色。
  - 工具条把基准压到 **24×24**（[toolbar/src/styles.css:69-73](../src/renderer/toolbar/src/styles.css#L69-L73)），因为 468px 固定窗放不下 26 档；其余页面沿用 26。见 [10. 窗口外壳约束](#10-窗口外壳约束与遗留需主代理决策均在本任务改动范围之外)。
- hover：`--gs-hover` 色阶 + 文字升到 `--gs-ink`。
- 选中（`.active`）：`--gs-surface-card` 实底 + `--gs-ink` 文字。**非渐变、非彩色、无描边变化。**
- 禁用：字色降到 `--gs-stone`（不用 `opacity`——它会让 hairline 边框发灰变脏）。
- `.gs-seg-divider`：段内 1px hairline 小分隔，用于把同族按钮再分小簇。

### 3.2 ghost 按钮
`.gs-ghost`（[raycast.css:167-196](../src/renderer/raycast.css#L167-L196)）与段内项目同族，但默认字色 `--gs-mute`：透明 → hover 色阶 → 选中 `surface-card`。工具条的「隐藏」按钮是它；**不再有任何彩色底**。

### 3.3 主 CTA
DESIGN.md `{component.button-primary}`：纯白 `#fff` 面 + 黑字 `#000` + `button-md 14/500/0.2px` + `padding 8px 16px` + `min-height 36px`，hover/pressed `#e8e8e8`。
- **刻意用 `rounded.md`（8px）而不是 `rounded.full`**：规范里主按钮就是 8px，「pill」是营销文案的说法；`rounded.full` 只属于芯片（`pill-tab`）、圆点、滑块。
- 类 `.gs-cta` 已备好但**当前无宿主**（设置页即时落盘，无保存动作）。新页面若加主按钮，一屏只放一个。

### 3.4 keycap（键帽）
DESIGN.md `{component.keycap}`：`linear-gradient(180deg, #121212, #0d0d0d)` + 1px `hairline` + `rounded.xs` + `caption-md 13` + `padding 0 6px` + 高 20px，字色 `--gs-body`。
- **状态**：设置表单由 `SETTING_DEFAULTS` 生成，**没有热键字段**（`DEFAULT_HOTKEYS` 只在 `src/main/src/hotkeys.ts` 注册，不进 Settings），所以 keycap 目前无真实数据可渲染。类已交付，待热键 UI 接入时直接套 `<kbd className="gs-keycap">Ctrl + Alt + G</kbd>`。
- keycap 内容是拉丁/符号，是**唯一保留 DESIGN.md tracking（0.1px）**的地方；见 [6. 本地化适配](#6-中文本地化适配)。

### 3.5 徽标（badge）
`{component.badge-pro}` → `.gs-badge-neutral`（`surface-elevated` + `rgba(255,255,255,.72)` 文字 + `caption-sm` + `rounded.xs` + `2px 6px`）；
`{component.badge-info-soft}` → `.gs-badge-info/success/warning/danger`（soft 底 + 主色文字 + `2px 8px`）。
- 工具条状态区即 `.status = .gs-badge + tone`，圆点用 `background: currentColor` 继承徽标字色，一处定义不重复配 [toolbar/src/styles.css:111-125](../src/renderer/toolbar/src/styles.css#L111-L125)。
- **不做 chip-in-chip**：降级提示 `.reasons` 是 warning 色文字 + 12px 三角图标，不再套一层 soft 底 [toolbar/src/styles.css:139-150](../src/renderer/toolbar/src/styles.css#L139-L150)。

### 3.6 输入控件
`{component.text-input}` 的 surface 档：`--gs-surface` 底 + 1px `--gs-hairline` + `rounded.md`，hover 升到 `hairline-strong`；focus 见 [7.2](#72-focus-白环无障碍需要)。
- 数字框去掉 Chromium 上下箭头（`::-webkit-inner-spin-button: none`），保持平整输入面。
- 下拉自绘 16px 单色 chevron（`data:` 内联 SVG，CSP `img-src 'self' data:` 允许）。
- 开关 `input[type=checkbox]`：ghost 轨道（`surface` 底 + hairline + `rounded.full`）+ `--gs-ash` 滑块；选中轨道转 `surface-card`、滑块转纯白并位移 14px。**选中态不用白底轨道**——纯白实心是主 CTA 的语言，一屏只允许一个。[settings/src/styles.css:135-173](../src/renderer/settings/src/styles.css#L135-L173)
- 取色器 `input[type=color]`：40×28、`rounded.sm`、hairline 描边，色块外留 3px 呼吸。

### 3.7 提示气泡
`.gs-tip`：`rounded.sm` + hairline + `surface` 底 + `caption-sm 12`。overlay 现存的提示气泡（光标环、放大镜框）画在 canvas 内（`draw.ts`，本次不动），DOM 侧暂无宿主，类已备好。

---

## 4. 图标

文件：[`src/renderer/toolbar/src/icons.tsx`](../src/renderer/toolbar/src/icons.tsx)。

- 人格：16px 栅格、`fill="none"`、`stroke="currentColor"`、**线宽 1.5**、`stroke-linecap/linejoin = round`、`viewBox="0 0 16 16"`。单色线性 = DESIGN.md 图标人格（chrome 不带饱和色、不带 emoji 彩色块）。
- 组件：`<Glyph name="pen" />`；`aria-hidden="true"` + `focusable="false"`，语义由按钮的 `title` / `aria-label` 承担。
- 尺寸档：段控件与 ghost 用 16px（`.gs-icon`）；徽标内联提示用 12px。

| 语义 | 原 emoji | 现在 |
| --- | --- | --- |
| 画笔 | ✍️ | 铅笔轮廓 + 肩线 |
| 荧光笔 | 🖍️ | 斜切笔头 + 底线 |
| 橡皮 | 🧽 | 斜方块 + 擦除面线 |
| 文字 | T | **保留字母 T**（`<strong>`，Inter 600 / 13px）——它不是 emoji，也是既有文本节点 |
| 撤销 / 重做 | ↩ ↪ | 回勾箭头（镜像） |
| 清除本层 | 🗑 | 垃圾桶（盖 + 桶 + 两道竖纹） |
| 局部放大镜 | 🔍 | 圆环 + 柄 |
| 整屏镜像缩放 | 🖥 | 双框叠影（copy 形） |
| 隐藏工具条 | 🗕 | 下箭头收入底线（收进托盘语义） |
| 降级告警 | ⚠ | 三角 + 感叹 |
| 拖动把手 | 无（原为空白条） | `radial-gradient` 点阵，`--gs-stone` → hover `--gs-mute`（CSS 画，不占 DOM） |

> 镜像缩放图标借用了「双框叠影」语义（最贴近 copy/mirror 的单色形）。若真实截图读起来像「复制」，换图标只需改 `icons.tsx` 的 `SHAPES.mirror` 一处。

---

## 5. 排版

- 字体栈：`"Inter", "Segoe UI", "Microsoft YaHei", system-ui, sans-serif`（`--gs-font-ui`）。
- 全局 `font-feature-settings: "calt", "kern", "liga", "ss03"`（`--gs-font-features`）；`ss03` 是 DESIGN.md「Note on Font Substitutes」点名的 Inter alternates。
- 基座 `-webkit-font-smoothing: antialiased`、`color-scheme: dark`（原生 select 弹层/滚动条走暗色，开窗不闪白）。
- Inter 由 `@fontsource/inter@6.0.1` 提供，**只引 `latin-400/500/600` 三档**：其 `unicode-range` 不含汉字，中文自动落到回落字体链，不会把 CJK 字形塞进包里（每档约 23KB woff2，三档共 ~70KB，产物 `dist/assets/inter-latin-*.woff2`）。
- 字重只用 `400 / 500 / 600`（DESIGN.md 层级只用到这三档）。

## 6. 中文本地化适配

DESIGN.md 的 tracking 值（`caption-sm 0.4px`、`button-md 0.2px`、`caption-md 0.1px`）**只适用于拉丁 run**。加在中文上会拆字、显脏。适配规则：

1. **所有含中文文案的元素 `letter-spacing: normal`**（正文、字段名、组标题、徽标、按钮 label）。代码里表现为：基座不设 tracking，纯中文类不写 `letter-spacing`。
2. 仅纯拉丁/符号 run 保留规范 tracking：`.gs-keycap`（0.1px，键名如 `Ctrl + Alt + G`）、以及后续可能的十六进制色值列。
3. 中文回退链：Inter（拉丁）→ `Segoe UI`（符号）→ `Microsoft YaHei`（CJK）→ `system-ui`。因为 Inter 拉丁子集的 `unicode-range` 天然不含汉字，**不需要**再写 `@font-face` 分片。
4. 行距：工具窗按 `1.4`（标题/表单）到 `1.5–1.6`（正文），不使用营销页的 `1.15` 紧排——中文在小字号下需要更多行距。
5. 字号不降到 12px 以下；原设置页内联的 `fontSize: 11` 收进 `caption-sm 12`（不在阶梯上的值一律回到阶梯）。

---

## 7. 两处有意偏离规范（rationale）

DESIGN.md「Known Gaps」明确：hover 状态未被规范记录（in-product app 有自己的行为），表单校验态只有 focused 边框一种。因此：

### 7.1 hover 色阶
新增 `--gs-hover: rgba(255,255,255,.04)` 作为段控件/ghost 的统一 hover 档。理由：规范只给了静态 surface 阶梯，工具型浮动窗必须有即时反馈；用**色阶**而不是阴影/描边变化，与「层级来自明度」的原则一致。

### 7.2 focus 白环
DESIGN.md `{component.text-input}` 的 focused 态只是把 `hairline` 换成 `hairline-strong`（对比度在暗底上几乎不可见）。本项目改为 **`outline: 2px solid #fff; outline-offset: 1px`**，且用 `:focus-visible` 只在键盘导航/文本输入时出现。理由：可访问性（WCAG 焦点可见）优先于品牌一致性；`outline` 不是 `box-shadow`，不违反「无投影」硬规则。定义处 [raycast.css:107-111](../src/renderer/raycast.css#L107-L111)。

---

## 8. 刻意不采用清单

| 不采用 | DESIGN.md 出处 | 原因 |
| --- | --- | --- |
| 红色斜纹带 `hero-stripe-*`（#ff5757 → #a11a1a） | 「Brand Gradient」 | hero 专属，且全页限一次；工具窗用它会变成报警横幅 |
| 展示级字号 64 / 56（`display-xl/lg`）、`heading-lg 22` | Typography | 52px 高的浮动条与 760px 设置窗没有营销级标题位 |
| `rounded.full` 按钮组 | Shapes | Raycast 的 full 圆角属于 chip / tab / dot，不属于成组按钮（会显得像 iOS 分段控件） |
| 彩色 active 态（原 `#0a84ff` 底 + 白字） | Do's and Don'ts | 饱和色不进 chrome；选中改用 `surface-card` 芯片 |
| 任何 `box-shadow` / 发光环 / 玻璃拟态 | Elevation & Depth | 系统无投影；层级靠 canvas→surface→elevated→card |
| light mode | Overview | 标注工具长期浮在别人屏幕上，暗底 + hairline 才是中性容器 |
| 32px+ 卡内 padding | Whitespace Philosophy | 表单行距用 8/12/16，规范反对大留白塞进组件内部 |
| 插画、渐变标题、摄影几何 | Colors/Typography/Shapes | 无营销内容位；且 CSP 不允许外链图 |

---

## 9. 三页映射

### 9.1 toolbar（468×52 浮动胶囊）
[toolbar/src/styles.css](../src/renderer/toolbar/src/styles.css) · [App.tsx](../src/renderer/toolbar/src/App.tsx)
- 结构（顺序不变）：`grip` → 工具段（4）→ 色板段（7）→ 编辑段（undo/redo/clear）→ 视图段（magnifier/mirror）→ 隐藏 ghost → 状态徽标。
- 原先的 4 个 `.sep` 竖线**删掉**了：分组现在由段控件各自的 hairline 容器表达（Raycast 语言），信息架构与控件顺序未变，`.sep` 是纯装饰节点。
- **宽度预算（最终值）**：内容盒 454px（468 − 2 边框 − 12 padding）；实测需求 446px = grip 12 + 工具段 108 + 色板段 116 + 编辑段 82 + 视图段 56 + 隐藏 24 + 状态徽标 20 + 6×4 gap + 徽标 4px margin → **余量 8px**。构成条件：图标按钮 24×24、色点 14px、状态徽标只剩圆点。
- **状态文案隐藏**：`.status-text { display: none }`（[toolbar/src/styles.css:130-136](../src/renderer/toolbar/src/styles.css#L130-L136)）。「渲染服务已连接」7 字 × 12px = 84px，预算里没有 84px，裁成半截中文比不显示更糟；DOM 文本节点与措辞原样保留（`title` 有全句，自动化仍可选到文本），**窗口加宽后删掉这一行即恢复**。
- **拖动**：`drag` 现在挂在 `.bar` 整条上（[:22-35](../src/renderer/toolbar/src/styles.css#L22-L35)），所有控件靠 `button { no-drag }`（[:61-64](../src/renderer/toolbar/src/styles.css#L61-L64)）、`.gs-seg`/`.gs-seg-item`（raycast.css）与 `.swatch`（[:97](../src/renderer/toolbar/src/styles.css#L97)）兜底；`.grip` 保留但退化为视觉 affordance（点阵由 hairline 色 radial-gradient 画，[:38-59](../src/renderer/toolbar/src/styles.css#L38-L59)）。frameless 窗口的移动能力比原来只有一条 12px 把手更强。
- 色板：14px 圆点 + `hairline-strong` 描边；选中 = `1px solid var(--gs-ink)` 外描环（offset 1px），不用白粗边、不用阴影。
- 底色：`html/body = --gs-canvas`，`.bar = --gs-surface` + hairline + `rounded.lg`。

### 9.2 settings（760×600，**有原生标题栏**）
[settings/src/styles.css](../src/renderer/settings/src/styles.css) · [App.tsx](../src/renderer/settings/src/App.tsx)
- 浅色 → 暗色阶梯全量替换；分组由卡片/下划线混用改为 `section` 底部 1px hairline。
- 三级文字：`h2 = ink` / `.label = body` / `.raw = mute`，钳制说明 `.raw.issue = danger` 文字（不做彩色底块）。
- JSX 里的两处内联样式（`{display:flex,gap:6}`、`{fontSize:11,color:"#6e6e73"}`）搬进 `.subgrid` / `.subfield`——内联硬编码色号是这次唯一残留在 TSX 里的视觉值，已清掉。
- 顺带给每个表单控件补了 `aria-label={key}`（可访问名此前为空，也是未来测试的稳定选择钩子）。

### 9.3 overlay（全屏透明层）
[overlay/src/styles.css](../src/renderer/overlay/src/styles.css)
- **只换 chrome**：`html/body/#root` 必须保持 `background: transparent`（窗口是 `transparent + #00000000`），这正是 raycast.css 刻意不设背景的原因。
- 光标态（crosshair/cell/text）、`.stage`/canvas 尺寸约束保持原语义。
- `.textInput`：`surface` 底 + hairline + `rounded.sm` + `caret-color: #fff`；字号仍由 App.tsx 内联给出（与画布字号对齐），DOM 不做视觉字号。
- 画布内的放大镜框、环形高亮、坐标提示绘制在 `draw.ts`——未触碰。

---

## 10. 窗口外壳约束与遗留（需主代理决策，均在本任务改动范围之外）

1. **工具条宽度预算**：`TOOLBAR_W = 468`、`resizable: false`（[src/main/src/window-factory.ts:70-93](../src/main/src/window-factory.ts#L70-L93)），即整页可用宽只有 468px，**任何视觉决策都必须先过这条算术**（逐项数字见 [9.1](#91-toolbar46852-浮动胶囊)）。为把 7 个控件组全部装进 468px，做了两处让步，都写成一行可回退的覆盖：图标按钮 26 → **24**、状态徽标**文案隐藏只留圆点**。**（本条预算已被 §13.2 取代：`TOOLBAR_W` 现为 760，命中区回到 28px，状态文案仍隐藏。）**
   - 若 main 侧把 `TOOLBAR_W` 放到 ≥ 560（例如镜像开关加宽、或状态文案要露出），删除 [toolbar/src/styles.css:69-73](../src/renderer/toolbar/src/styles.css#L69-L73) 与 [:130-131](../src/renderer/toolbar/src/styles.css#L130-L131) 即回到 26px 基准 + 文案自适应（`.status` 已是 `flex: 0 1 auto` + `min-width: 20px` + `max-width: 150px`，多余宽度会自动给文案）。本任务禁改 main，故留在此处待决策。
   - **改动前更糟**：旧样式内容宽约 850px，undo/redo/clear/放大镜/镜像/隐藏/状态整排被裁掉，右侧控件在 468px 窗口里根本点不到；本次把它们全部收进预算内可达。
2. **真圆角**：toolbar 窗没有 `transparent: true`，`backgroundColor: "#17171a"`，所以 `.bar` 的 `rounded.lg` 四角露出的是窗口本色。要真胶囊需 main 侧加透明 + `hasShadow: false`（一行改动，本任务禁改 main）。**（已落地，见 §13.1；随之而来的待实测风险见 §13.6。）**
3. **settings 窗有原生标题栏**（`createSettingsWindow` 未设 `frame: false`），因此该页**没有也不需要** `-webkit-app-region: drag` 区；不存在「标题栏拖动区被样式改坏」的风险。
4. **settings 开窗闪白**：该窗未设 `backgroundColor`，默认白底 → 暗色页在 CSS 生效前会闪白。建议 main 侧补 `backgroundColor: "#07080a"`。
5. **keycap / gs-tip / gs-cta 当前无宿主**，原因见 §3.3/§3.4/§3.7，属规范预置而非漏做。
6. **缩放步进控件在工具条里不存在**（缩放由 overlay 的滚轮/长按驱动，见 `draw.ts`），故简报里的「缩放步进同族化」无对应 DOM，未新增控件。

---

## 11. 新页面接入清单

1. `src/renderer/<page>/src/styles.css` 顶部按序：三行 `@import "@fontsource/inter/latin-4xx.css";` → `@import "../../raycast.css";` → 页面级样式。**不要**在 `raycast.css` 里写 bare-specifier `@import`（它在 app 目录之外，解析不到各 app 自己的 `node_modules`）。
2. 页面 `<app>/package.json` 需要 `@fontsource/inter` 依赖（现有三个 app 已装 6.0.1）。
3. 底色从 `--gs-canvas` 起，容器 `--gs-surface` + `1px solid var(--gs-hairline)`，选中 `--gs-surface-card`。想表达「更高」就换色阶，不要加阴影。若是**悬浮在任意桌面内容之上**的窗（工具条、提示泡），走 §13 材质档：半透明面 + 边缘亮暗线 + 语境投影，并在页面 styles.css 里把 `@import "../../apple.css";` 放在 raycast.css **之后**。
4. 控件走 `.gs-seg` / `.gs-ghost` / `.gs-input` / `.gs-badge-*` / `.gs-keycap`，图标走 `<Glyph>`（新图标加进 `SHAPES`，保持 1.5 线宽 16 栅格）。
5. 按钮一律显式或继承 `-webkit-app-region: no-drag`；`drag` 建议挂在容器上（工具条就挂在 `.bar`），比只留窄把手好按，但控件的 no-drag 必须逐个到位。
6. 文案标签继续走 `src/shared/src/i18n.ts` 的键（**视觉重构不改措辞**），中文不加 tracking。
7. 每屏最多一个 `.gs-cta`。

---

## 12. 验证记录

```
corepack pnpm -C src/renderer/toolbar build    ✓ built（3 个 inter-latin-*.woff2 + 合并 CSS，无残留 @import）
corepack pnpm -C src/renderer/settings build   ✓ built
corepack pnpm -C src/renderer/overlay build    ✓ built
corepack pnpm test      → Test Files 5 passed (5) / Tests 42 passed | 3 skipped (45) / Duration 1.14s
corepack pnpm exec tsc -b → exit 0（含三个 renderer app 的 project references）
```

- 本仓库**没有 renderer 测试**（`vitest.config.ts` 的 include 只有 `src/main/test`、`tests/unit`、`tests/integration`，`environment: "node"`），也没有 `src/renderer/package.json`，故简报里的 `corepack pnpm -C src/renderer test` 不存在，改用仓库根 `pnpm test`。45 例基线在改动前后一致（非 46 例）。
- 生产构建产物 `dist/` 的 `index.html` 由 `src/renderer/csp-plugin.ts` 注入 `font-src 'self'`；样式里字体走相对 URL（`url(./inter-latin-400-normal-*.woff2)`）→ 在 `file://` 下合法可加载。dev 模式不注入 CSP。
- 静态自查（本任务能自证的部分）：四个 CSS 里 `box-shadow:` 出现 **0** 次（grep 复核，仅注释里提到禁用理由）；`src/renderer/**` 内 emoji 码位（U+1F300–1FAFF、U+2600–27BF、箭头块）出现 **0** 次；a11y 树侧的 emoji 按钮名由主代理实测确认为 0。
- **截图验收需覆盖的最后一处改动**：宽度预算补丁（[toolbar/src/styles.css](../src/renderer/toolbar/src/styles.css) 的 :22-35、:61-73、:110-136）在主代理复核之后落地，只改 CSS、无逻辑变化；复跑 `toolbar build` ✓ 467ms、`pnpm test` ✓ 42 passed | 3 skipped、`tsc -b` exit 0。**工具条需重新截图**（按钮 26→24、状态文案改为只显示圆点、整条可拖）。
- 其余真实渲染效果（图标形状观感、暗色对比、Inter 实际加载）需主代理截图验收。

---

## 13. Apple 材质重构（工具条遮挡返工）

> 触发：用户验收反馈「UI 不行，首先顶栏工具条有组件遮挡情况」，指定改按 apple-design 规范重构。
> 本节是**新的视觉事实源**，凡与 §1 / §3.1 / §3.5 / §9.1 / §10 冲突处以本节为准；§2 token 表、§4 图标、§5/§6 中文排版、§11 接入清单继续有效。

### 13.1 落点

| 文件 | 改了什么 |
| --- | --- |
| [src/renderer/apple.css](../src/renderer/apple.css)（新增） | 材质层：`.gs-bar` / `.gs-group` / `.gs-bar-divider` / 材质档控件覆盖 / `.gs-tip` / 显隐动效 / 三条媒体查询。只影响浮动 chrome，settings 表单不受控。 |
| [src/renderer/toolbar/src/styles.css](../src/renderer/toolbar/src/styles.css) | `html/body` 改 `background: transparent`（原 `--gs-canvas`），`#root` flex 居中；`.grip` 改绝对定位 8px 透明把手（不占宽度）；`.bar` 上限 736px；状态文案 `display: none`。 |
| [src/renderer/toolbar/src/App.tsx](../src/renderer/toolbar/src/App.tsx) | 5 个容器由 `.gs-seg` 换成 `.gs-group`（旧类名 seg-tools/seg-palette/seg-edit/seg-view 保留作钩子），组间插 4 条 `.gs-bar-divider`；隐藏按钮移入视图组（原先孤挂段外，§16 grouping）；色板 `title`/`aria-label` 走 `paletteLabel()`，色值改由 `--gs-swatch-color` 传入。 |
| [src/renderer/toolbar/src/palette.ts](../src/renderer/toolbar/src/palette.ts)（新增） | `paletteLabel(hex, locale)`：色板可读名（红/橙/黄/绿/蓝/紫/白），未知色回退十六进制串。 |
| [src/main/src/window-factory.ts:9-10](../src/main/src/window-factory.ts#L9-L10)、`:71-93` | `TOOLBAR_W` 468 → **760**、`TOOLBAR_H` 52 → **88**；toolbar 窗补 `transparent: true`、`hasShadow: false`、`backgroundColor: "#00000000"`（与 overlay 同法）。x/y 公式未动。 |
| [src/renderer/overlay/src/styles.css](../src/renderer/overlay/src/styles.css) | `.textInput` 升为材质胶囊（实底 .88 + 顶亮线 + 语境投影 + `max-width: 720px`），附透明度/对比度两档降级。 |
| [src/renderer/settings/src/styles.css](../src/renderer/settings/src/styles.css) | 只做两件事：`h2` 用字重 600 + `letter-spacing: normal` 建立层级（§15）；按钮与复选框补 100ms 按压 `scale(.97)` + reduced-motion 覆盖（§1/§14）。**不套材质**——设置窗是不透明窗，没有可透的背景。 |

### 13.2 几何账目（遮挡的根治处）

基准：命中区 28×28（§16 8pt 网格，且与 `draw.ts` 删除把手的 28×28 `hitRect` 一致）、组内 gap 6、组间 gap 12 + 1px 分隔线、胶囊左右内距 16、图标 16、分隔线高 24。

| 段 | 内容 | 宽 |
| --- | --- | --- |
| 工具 | 4 × 28 + 3 × 6 | 130 |
| 色板 | 7 × 28 + 6 × 6 | 232 |
| 编辑 | 3 × 28 + 2 × 6 | 96 |
| 视图 + 隐藏 | 3 × 28 + 2 × 6 | 96 |
| 组间 | 4 × 1 分隔线 + 8 × 12 gap | 100 |
| 状态 | 8 圆点（文案隐藏） | 8 |
| 内距 | 左右各 16 | 32 |
| **合计** | | **694** |

- 694 ≤ `.bar` 的 `max-width: 736px`，富余 42px；窗口 760 → 每侧约 33px 透明余量容纳投影与材质。
- **指令给的 640 装不下**：640 意味着内容 ≤ 616，比 694 少 78px；要压回去只能把命中区降回 24 或砍组间距——那正是上一版遮挡的成因。故取 760。
- 一行可切的 640 档 fallback 预设：`--gs-tap: 24` + `--gs-gap-intra: 4` + `--gs-gap-group: 8` → 内容 560、窗口 584。需要时改这三行即可，不必重排 DOM。
- **不再可能重叠的三重保证**：① `.bar` 用 `width: max-content`，胶囊宽由内容决定，控件不会漂进重叠区；② 除 `.status` 外一律 `flex: none`，只有 `.status` 允许 `flex: 0 1 auto` 收缩并以省略号截断；③ 降级态新增的 `.reasons`（约 90px）只会挤压状态区右侧，而该处文案已隐藏，因此任何组合下组间距恒定。
- 高度账：内容 52px 居中于 88px 窗 → 上下各 18px，容纳 `0 10px 24px` 投影（24px 模糊约需 34px 下余量）而不被窗边界整刀裁掉。顶缘亮线用 `::before` 的 inset 描边实现，不叠大 inset 投影（会糊内容）。

### 13.3 材质令牌（apple.css `:root` 原值）

| token | 值 | 依据 |
| --- | --- | --- |
| `--gs-material-bg` | `rgba(28, 28, 30, 0.72)` | 指令的 .55 在纯白桌面上合成 #828282，ink `#f4f4f6` 仅 3.6:1（不达 AA）；.72 合成 #606061 → 5.8:1 ✓ |
| `--gs-material-panel` | `rgba(28, 28, 30, 0.55)` | 指令原值，留给大面板档（越靠前越厚 ⇒ 更实；`.textInput` 用 .88） |
| `--gs-material-blur` | `blur(20px) saturate(180%)` | §12 Materials |
| `--gs-edge-light` / `-mid` / `-dark` | `rgba(255,255,255,.4)` / `.09` / `rgba(0,0,0,.45)` | 材质靠边缘定义，不靠阴影鼓包 |
| `--gs-divider-material` | `rgba(235,235,245,0.14)` | 组间 hairline |
| `--gs-chip-hover` / `-active` / `-press` | `rgba(255,255,255,.10)` / `.18` / `rgba(235,235,245,.26)` | 同一张面内的透光片，非第二层玻璃 |
| `--gs-shadow-float` / `--gs-shadow-chip` | `0 10px 24px rgba(0,0,0,.42), 0 2px 6px rgba(0,0,0,.32)` / `0 4px 12px rgba(0,0,0,.35)` | 指令允许 `0 12px 32px .45` 级别；取更收敛一档以免在 88px 窗内被裁 |
| `--gs-tap` / `--gs-gap-intra` / `--gs-gap-group` / `--gs-bar-pad` / `--gs-bar-height` | 28 / 6 / 12 / 16 / 52 | §16 grouping + 8pt |
| `--gs-motion-press` / `-state` / `-enter` | 100ms / 140ms / 200ms | §1 按下即反馈、≤150ms 状态过渡 |
| `--gs-ease-out` | `cubic-bezier(.22, .61, .36, 1)` | §11 合成器友好的进场曲线 |

### 13.4 被本节取代的旧结论（依据：用户指令 + apple-design §12/§14/§15/§16 优先于 Raycast 的「无阴影 / 纯色阶」）

1. **§1 规则 1「禁 box-shadow」** → 浮动层解禁。当前声明分布：`raycast.css` 0、`apple.css` 8、`overlay/src/styles.css` 2、`settings` 0。非浮动面仍用色阶表达层级。
2. **§3.1 段控件「实底芯片 + hairline」** → §12「never stack a light translucent surface on another」：段内控件改为**同一张面上的透光片**（`::before` 背景 alpha 交叉淡入），选中态是浅面 + ink 文字，不再叠第二层半透明面，芯片内描边一并去掉。
3. **§3.5 状态徽标 soft 底** → 材质条内中和为透明底 + 状态点着色（否则 chip-in-chip）。`gs-badge-success/danger/neutral` 类名保留为测试与自动化钩子。
4. **§10.1、§10.2 两条遗留** → 已解除（宽度与透明窗落地）。**§10.4 settings 闪白仍未动**：`createSettingsWindow` 的 `backgroundColor` 不在本次授权 diff 内，建议后续补 `"#07080a"`。
5. 窗体显隐改为 **materialize**（scale .96→1 + opacity，200ms）而非纯淡入（§12）；`animation` **不加 fill-mode**，避免残留 transform 干扰 grip 的 `-webkit-app-region: drag`。

### 13.5 动效与无障碍

- 只动 `transform` / `opacity` / `background`（§11）：`:active scale(.97)` 60ms、选中态 140ms、进场 200ms。
- 三条媒体查询（§14）：`prefers-reduced-motion: reduce` → 动画归零、停在 opacity .92；`prefers-reduced-transparency: reduce` → 实底 `#1c1c1e` 且关 blur（材质退化为 Raycast 色阶表达）；`prefers-contrast: more` → .94 实底、描边加亮、分隔线 .28。
- 色板按钮此前把 `#FF3B30` 当可访问名，读屏念不出 → 现为中文色名；**撤销 / 重做 / 清除 / 放大镜 / 镜像 / 隐藏 / 画笔 / 荧光笔 / 橡皮 / 文本 的 label 措辞与 DOM 顺序均未改**（验收脚本按 label 定位）。
- 中文一律 `letter-spacing: normal`（§15：字距随字号走，正文与标签不加拉长）；层级用字重与色阶表达。
- 焦点环仍是 2px `outline`，不用发光阴影。

### 13.6 已知观感缺口（本机无法自验，需真实截图）

1. **backdrop-filter 在 transparent 窗上拿不到桌面像素**：无 vibrancy 时材质底下是**未模糊**的桌面，观感是「深色磨砂玻璃但没糊」，对比全靠 .72 实底撑。真毛玻璃需 main 侧 `backgroundMaterial: "acrylic"`（Win11 22H2+，且与 `transparent: true` 冲突需实测），一行改动，因超出授权 diff 未加。
2. **透明像素是否点击穿透**需实测（指令假定原生穿透）：`.bar` 本身是 drag 区，若余量吃掉点击或拖动失效，先回退 `transparent: true`，保留 760 宽度与材质观感，代价是胶囊四角变直角。
3. 投影在 88px 窗内被裁的程度是估值，非实测。
4. 工具条垂直位置：窗顶边从 workArea.y+12 变为 +30（88 高窗居中后 `.bar` 落点随之改变）。若要回到原视觉位置，改 `y` 公式一行即可。

### 13.7 验证记录（本节改动后）

```
corepack pnpm test → exit 0
 Test Files  5 passed (5)
      Tests  42 passed | 3 skipped (45)
   Duration  786ms
corepack pnpm exec tsc -b → exit 0（无输出）
corepack pnpm -C src/renderer/toolbar build  → ✓ built in 405ms
corepack pnpm -C src/renderer/settings build → ✓ built in 333ms
corepack pnpm -C src/renderer/overlay build  → ✓ built in 345ms
```

- 产物复核（证明 `@import "../../apple.css"` 链生效）：toolbar dist CSS 含 `--gs-material-bg:#1c1c1eb8`（即 .72，lightningcss 已折叠为 8 位十六进制）、`backdrop-filter:var(--gs-material-blur)`、`box-shadow:var(--gs-shadow-float)`、`width:max-content`、`max-width:736px`，三条 `@media` 全在；overlay dist 命中 backdrop-filter + prefers-contrast；settings dist 命中 `scale(.97)` + `font-weight:600`。
- 主测试对渲染层只断言 `dist/index.html` 存在（`src/main/test/launch-args.test.ts`、`native-args.test.ts`）→ 宽度与样式改动无断言压力，`src/main/test` 未改。
- 图标复核：`src/renderer/**` 内 U+1F000–1FAFF、U+2300–23FF、U+FE0F 命中 **0**；扫描中出现的 `→`、`✓` 全在注释与 settings 诊断串里，非图标位。

> 截图验收要点：工具条在任何状态组合（在线/离线/降级 × 工具四态 × 色板七色 × 撤销重做可用性）下右端控件完整可点、组间有可见分隔、无任何重叠；`隐藏` 按钮在视图组内；按下有 `scale(.97)` 反馈；窗口显隐有材质进场。

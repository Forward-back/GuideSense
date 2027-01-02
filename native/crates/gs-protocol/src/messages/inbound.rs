use serde::{Deserialize, Serialize};
use ts_rs::TS;

use super::common::{Point2d, RenderAnnotation};

// ---------------------------------------------------------------------------
// 上行消息（Electron → sidecar，帧头 type 0x01..=0x7F；0x80 起为下行，判据在
// `kind.rs::is_downstream()`——`0x80` 是 `HelloAck`，不是上行。旧注释引用的
// `OverlayClear = 0x80` 这个变体在本 crate 里根本不存在，照它路由会把握手回程读反。）
// ---------------------------------------------------------------------------

/// hello：消息层应用握手（传输层 GSIP 握手成功后第一帧）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct Hello {
    /// 协议版本（[crate::consts::PROTOCOL_VERSION]）。
    pub protocol_version: u8,
    /// Electron 应用版本（展示与诊断用）。
    pub app_version: String,
    /// 控制平面进程 PID。
    pub pid: u32,
    /// 设置快照（透传 JSON，settings 结构由控制平面自释义；sidecar 只存不回读语义）。
    #[ts(type = "Record<string, unknown>")]
    pub settings: serde_json::Value,
}

/// config.update：ADR-0007-6 —— 永远发**全量快照**，没有字段级 diff。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ConfigUpdate {
    /// 自增版本号，health 回带用于确认应用了哪份。
    pub version: u64,
    /// 全量配置快照。
    #[ts(type = "Record<string, unknown>")]
    pub config: serde_json::Value,
}

/// master.set：总开关。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct MasterSet {
    pub enabled: bool,
}

/// magnifier.set：放大镜开关 + 倍率 + 尺寸（§8.1：默认 1.75x、280×210 逻辑像素）。
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct MagnifierSet {
    pub enabled: bool,
    pub zoom: f32,
    /// 宽、高，逻辑像素。
    pub width: f32,
    pub height: f32,
}

/// fx.set：光标特效三开关（§8.3：高亮环/聚光/涟漪）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct FxSet {
    pub highlight_ring: bool,
    pub spotlight: bool,
    pub ripple: bool,
}

/// zoom.enabled.set：缩放能力开关（区别于 master.set 的全局停用）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ZoomEnabledSet {
    pub enabled: bool,
}

/// zoom.reset：请求回到 1.0x/IDLE（弹簧走 ZOOM_OUT 路径，不硬切）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ZoomReset {}

/// fx.style.params：特效样式参数。MVP 由沙箱脚本产出；
/// `error` 非空表示脚本失败，sidecar 回落内置默认并回 degrade。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct FxStyleParams {
    /// 参数对象（环色/涟漪时长等，结构沙箱侧自释）。
    #[ts(type = "Record<string, unknown>")]
    pub params: serde_json::Value,
    /// 脚本失败信息；None = 正常参数。
    pub error: Option<String>,
}

/// ShapeKind：统一形状枚举（批 5C）。放大镜与聚光共用同一套形状真相源，
/// 避免两边各写一套形状口径而漂移（owner 第七轮追加卡 Q5 定案）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub enum ShapeKind {
    /// 直角矩形。
    Rect,
    /// 圆角矩形（默认形状）。
    RoundRect,
    /// 正圆（外接方内切）。
    Circle,
    /// 椭圆（填满外接矩形）。
    Ellipse,
    /// 星形（角数与内外径比见 `ShapeSpec`）。
    Star,
    /// 心形。
    Heart,
    /// 自定义多边形，顶点走 `ShapeSpec::vertices`。
    Polygon,
}

/// 多边形顶点分量上限（x,y 交替，故最多 `SHAPE_VERTICES_MAX / 2` 个顶点）。
/// 消费方超限即截断并出诊断，防脚本灌爆。
pub const SHAPE_VERTICES_MAX: usize = 128;

/// ShapeSpec：形状规格。顶点一律**归一化到外接方 [-1, 1]**（右/下为正），
/// 由消费方按自身外接矩形放大；半径才是逻辑像素（不随尺寸缩放）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ShapeSpec {
    pub kind: ShapeKind,
    /// 圆角半径，逻辑像素。**仅 `Rect` / `RoundRect` 读它**——星形、心形、圆、椭圆与自定义
    /// 多边形都是顶点轮廓，GDI 区域对多边形没有圆角概念，传了会被忽略并回一条诊断；
    /// 0 = 直角，负数与非有限值由消费方按 0 处理，上限夹到短边一半。
    pub corner_radius_logical: f32,
    /// 星形角数，仅 `Star` 读；消费方夹到 3..=12。
    pub star_points: u32,
    /// 星形内外径比，仅 `Star` 读；消费方夹到 (0, 1]。
    pub star_inner_ratio: f32,
    /// 归一化顶点序列（x,y 交替）。仅 `Polygon` 读；奇数尾项忽略，超限截断。
    #[ts(type = "number[]")]
    pub vertices: Vec<f32>,
}

/// ShapeTarget：形状消息的作用对象。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub enum ShapeTarget {
    /// 局部放大镜（§8.1）。
    Magnifier,
    /// 光标聚光（§8.3）。
    Spotlight,
}

/// shape.set（上行 0x12）：统一形状设置。`shape = None` 回到该目标的默认形状
/// （放大镜 = 16 逻辑像素圆角矩形，见 `shape.rs`；聚光 = 圆 + 羽化）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ShapeSet {
    pub target: ShapeTarget,
    pub shape: Option<ShapeSpec>,
}

/// annotation.addAnchor：创建锚点。坐标为创建时刻的**演示屏物理像素**（§7.1 templateOrigin）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct AnnotationAddAnchor {
    pub annotation_id: String,
    pub anchor_point: Point2d,
    /// 演示显示器 id。
    pub display_id: u32,
}

/// annotation.releaseAnchor：解除锚定（撤销暂存：保留模板、退出跟踪，§7.2 规则 4）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct AnnotationReleaseAnchor {
    pub annotation_id: String,
}

/// annotation.restoreAnchor：撤销后重做恢复。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct AnnotationRestoreAnchor {
    pub annotation_id: String,
}

/// annotation.clear：清空全部锚点。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct AnnotationClear {}

/// session.end：演示会话结束（释放采集会话、全部锚点 → REMOVED，§8.3）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct SessionEnd {}

/// annotation.render.sync：渲染所有权切换（1.0x↔>1.0x 易主）时送来的**全量**标注快照。
/// `seq` 单调递增，sidecar 只接受更大的 seq（防乱序旧快照覆盖新快照）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct AnnotationRenderSync {
    pub seq: u64,
    pub annotations: Vec<RenderAnnotation>,
}

/// input.textFocus.set：焦点在文本输入区（§8.3：此时滚轮=滚动内容而非调倍率）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct InputTextFocusSet {
    pub focused: bool,
}

/// windows.register：注册工具窗口与演示显示器（钩子/遮挡判定用）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct WindowsRegister {
    pub windows: Vec<RegisteredWindow>,
    /// 当前演示显示器 id；None = 尚未进入演示。
    pub demo_display_id: Option<u32>,
}

/// windows.register 的单个窗口条目。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct RegisteredWindow {
    /// Win32 HWND 的数值（u64 承载指针宽度；跨端只做标识不解引用）。
    pub hwnd: u64,
    /// 窗口角色（"toolbar" | "palette" | "inspector" 等，sidecar 不枚举死）。
    pub kind: String,
}

/// shutdown：有序退出（§9.4：sidecar 清理后回 health 再断开）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct Shutdown {
    /// 退出原因，诊断用。
    pub reason: Option<String>,
}

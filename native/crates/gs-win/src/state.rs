//! 缩放视图状态机（§8.2 状态迁移表，纯逻辑可测；S-6 spike 的 ENGAGE/FOLLOW/RELEASE
//! 对应产品的 ZOOM_IN/HOLD/ZOOM_OUT，映射见 gs-protocol::messages::ViewState 注释）。

use crate::spring::{Spring, Vec2, SETTLE_EPS, SETTLE_VEL_EPS, TICK_DT, ZOOM_HZ, ZOOM_ZETA};
use gs_protocol::messages::ViewState;

/// 倍率区间（§8.2：HOLD 滚轮 1.25–2.5；按压目标 1.5；复位 1.0）。
pub const ZOOM_MIN: f32 = 1.0;
pub const ZOOM_IDLE_TARGET: f32 = 1.5;
pub const ZOOM_WHEEL_MIN: f32 = 1.25;
pub const ZOOM_WHEEL_MAX: f32 = 2.5;
/// 滚轮每格倍率变化（PRD A3 定案值 0.05x/格——docs/01-产品需求文档.md :356：按住前进键期间每格
/// 滚轮 ±0.05x，范围 1.25–2.5；原 §8.2 spike 步进 0.25 已按 PRD 收紧）。
pub const ZOOM_WHEEL_STEP: f32 = 0.05;

/// 缩放参数一组（批 4）：`config.update` 快照里的 `zoom.defaultScale / minScale /
/// maxScale / wheelStep` 解析后灌进这里，运行期不再读本文件常量——常量退为
/// 「没有快照时的出厂值」（见 [`DEFAULT_ZOOM_PARAMS`]），与 TS 侧
/// `src/shared/src/settings.ts` 的 defaults 同值（漂移由
/// `tests/settings-schema-drift.test.ts` 守）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ZoomParams {
    /// 按压目标倍率（`zoom.defaultScale`）
    pub idle_target: f32,
    /// 滚轮可达下界（`zoom.minScale`）
    pub wheel_min: f32,
    /// 滚轮可达上界（`zoom.maxScale`）
    pub wheel_max: f32,
    /// 每格步进（`zoom.wheelStep`）
    pub wheel_step: f32,
}

/// 出厂参数（= TS defaults，也是 [`ZoomMachine::new`] 的初值）。
pub const DEFAULT_ZOOM_PARAMS: ZoomParams = ZoomParams {
    idle_target: ZOOM_IDLE_TARGET,
    wheel_min: ZOOM_WHEEL_MIN,
    wheel_max: ZOOM_WHEEL_MAX,
    wheel_step: ZOOM_WHEEL_STEP,
};

impl ZoomParams {
    /// 是否可用：全部有限、`ZOOM_MIN ≤ min ≤ max`、步进为正。控制平面已 sanitize+clamp，
    /// 这里是 sidecar 侧的第二道防线（快照是外部输入，不信任）。
    pub fn is_valid(&self) -> bool {
        self.idle_target.is_finite()
            && self.wheel_min.is_finite()
            && self.wheel_max.is_finite()
            && self.wheel_step.is_finite()
            && self.wheel_min >= ZOOM_MIN
            && self.wheel_min <= self.wheel_max
            && self.wheel_step > 0.0
    }
}

/// 迁移合法性表（§8.2 的边集）。IDLE→HOLD 之类的跳跃一律非法。
pub fn can_transition(from: ViewState, to: ViewState) -> bool {
    use ViewState::*;
    matches!(
        (from, to),
        (Idle, ZoomIn)
            | (ZoomIn, Hold)
            | (ZoomIn, ZoomOut)
            | (Hold, ZoomOut)
            | (ZoomOut, Idle)
            | (ZoomOut, ZoomIn)
            | (ZoomOut, Hold)
    )
}

/// 状态迁移被拒时的错误（供上层记日志/上报，不 panic）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TransitionError {
    pub from: ViewState,
    pub to: ViewState,
}

/// 状态机输入事件（触发源：M1 为假想源，M3 接真实鼠标钩子）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum MachineEvent {
    /// 鼠标 X2 按下
    Press,
    /// 鼠标 X2 松开
    Release,
    /// 滚轮（单位：格，±1 累积）
    Wheel(f32),
    /// zoom.enabled 开关变化
    Enabled(bool),
    /// 强制复位（win.setActive / ResetHotkey 触发）
    Reset,
}

/// 缩放状态机：状态 + 倍率弹簧 + 相机弹簧。
#[derive(Debug, Clone)]
pub struct ZoomMachine {
    pub state: ViewState,
    /// 当前显示倍率（弹簧值）
    pub zoom: Spring,
    /// 目标倍率
    pub target_zoom: f32,
    /// 相机（源区域左上角，物理像素）——M1 简化：跟随光标居中
    pub cam: Vec2,
    pub cam_target: Vec2,
    /// 最近一次光标位置（物理像素，显示器相对）
    pub cursor: Vec2,
    enabled: bool,
    /// 倍率会话内记忆（PRD:146/:417「倍率会话内记住」）：本次 zoom 会话里滚轮调出的
    /// 最后目标值；下次从 IDLE/ZOOM_OUT 再按压以此为起点，而非固定回 1.5。
    /// 生命周期：`new()` 以 ZOOM_IDLE_TARGET 起；Wheel 改写；Release/Enabled(false)/Reset
    /// 只把**当前** target 收回 1.0，不动记忆（Reset 语义即“回上次会话目标”，
    /// 与 win.setActive 切窗口时 PRD A3 的“恢复”口径一致）。
    session_target: f32,
    /// 会话记忆是否被滚轮改写过。false 时 `set_params` 会把记忆跟着新的
    /// `defaultScale` 走（用户改默认值要生效）；true 时保留用户调出来的值，
    /// 只把它钳进新区间（PRD「倍率会话内记住」优先于「默认倍率」）。
    session_overridden: bool,
    /// 生效的缩放参数（出厂值为 [`DEFAULT_ZOOM_PARAMS`]，`config.update` 后为快照值）。
    params: ZoomParams,
}

impl ZoomMachine {
    pub fn new(enabled: bool) -> Self {
        Self {
            state: ViewState::Idle,
            zoom: Spring::at_rest(ZOOM_MIN),
            target_zoom: ZOOM_MIN,
            cam: Vec2::default(),
            cam_target: Vec2::default(),
            cursor: Vec2::default(),
            enabled,
            session_target: DEFAULT_ZOOM_PARAMS.idle_target,
            session_overridden: false,
            params: DEFAULT_ZOOM_PARAMS,
        }
    }

    /// 生效中的参数（快照/出厂）。
    pub fn params(&self) -> ZoomParams {
        self.params
    }

    /// 灌入缩放参数（批 4：`config.update` 快照 → `gs-sidecar/src/snapshot.rs` → 这里）。
    /// 返回是否真的变了（调用方可据此只打一次日志）。非法参数（NaN、`min>max`、
    /// 步进 ≤0、`min<ZOOM_MIN`）直接拒绝并保留原参数。
    ///
    /// 生效规则：
    /// - 未被滚轮改写的会话记忆跟着新 `idle_target`；已改写的只钳进 `[wheel_min, wheel_max]`。
    /// - 进行中的 `target_zoom`：等于 1.0（已松开/复位）保持 1.0；处于会话倍率的钳进新区间。
    pub fn set_params(&mut self, p: ZoomParams) -> bool {
        if !p.is_valid() || p == self.params {
            return false;
        }
        self.params = p;
        if !self.session_overridden {
            // 按压倍率也要钳进滚轮区间（OCR 批4 中危）：`is_valid` 只校验 min/max 与有限性，
            // 不管 idle_target 落不落在 [wheel_min, wheel_max] 内（快照是外部输入）。
            // 不钳的话下一条分支把进行中的 target_zoom 钳回区间，两处口径互相打架，
            // 而且按压瞬间就会跳到区间外的倍率。
            self.session_target = p.idle_target.clamp(p.wheel_min, p.wheel_max);
        } else {
            self.session_target = self.session_target.clamp(p.wheel_min, p.wheel_max);
        }
        // 进行中的目标：等于全局下限 ZOOM_MIN（=1.0，已松开/复位）保持不动，
        // 否则钳进新区间。判据用 ZOOM_MIN 而非 wheel_min——1.0 才是「未放大」的唯一哨兵。
        self.target_zoom = if self.target_zoom > ZOOM_MIN {
            self.target_zoom.clamp(p.wheel_min, p.wheel_max)
        } else {
            self.target_zoom.min(p.wheel_max)
        };
        true
    }

    /// 请求迁移（表校验；非法返回 Err，状态不变）。
    pub fn request(&mut self, to: ViewState) -> Result<(), TransitionError> {
        if !can_transition(self.state, to) {
            return Err(TransitionError {
                from: self.state,
                to,
            });
        }
        self.state = to;
        Ok(())
    }

    /// 喂入光标位置（仅非 IDLE 状态参与相机目标计算；IDLE 下记录不动作）。
    pub fn set_cursor(&mut self, cursor: Vec2) {
        self.cursor = cursor;
        if self.state != ViewState::Idle {
            self.cam_target = cursor;
        }
    }

    /// 处理事件，更新状态与目标值。返回是否发生状态迁移。
    pub fn handle(&mut self, ev: MachineEvent) -> bool {
        match ev {
            MachineEvent::Enabled(on) => {
                self.enabled = on;
                if !on && self.state != ViewState::Idle {
                    // 关闭时立即走 ZOOM_OUT 回收（不允许跳回 IDLE）
                    let _ = self.request(ViewState::ZoomOut);
                    self.target_zoom = ZOOM_MIN;
                    return true;
                }
                false
            }
            MachineEvent::Press => {
                if !self.enabled {
                    return false;
                }
                match self.state {
                    ViewState::Idle | ViewState::ZoomOut => {
                        if self.request(ViewState::ZoomIn).is_err() {
                            return false;
                        }
                        // 会话内记住上次滚轮调出的倍率（PRD:146）；首次按压 = ZOOM_IDLE_TARGET 1.5。
                        self.target_zoom = self.session_target;
                        self.cam_target = self.cursor;
                        true
                    }
                    _ => false,
                }
            }
            MachineEvent::Release => match self.state {
                ViewState::ZoomIn | ViewState::Hold => {
                    if self.request(ViewState::ZoomOut).is_err() {
                        return false;
                    }
                    self.target_zoom = ZOOM_MIN;
                    true
                }
                _ => false,
            },
            MachineEvent::Wheel(n) => {
                if !self.enabled {
                    return false;
                }
                match self.state {
                    ViewState::ZoomIn | ViewState::Hold => {
                        if self.state == ViewState::ZoomIn && self.request(ViewState::Hold).is_err()
                        {
                            return false;
                        }
                        // 批 4：区间与步进走生效参数（出厂值即下面的常量）。
                        let p = self.params;
                        let step = p.wheel_step * n;
                        self.target_zoom = (self.target_zoom + step).clamp(p.wheel_min, p.wheel_max);
                        // 会话记忆随滚轮更新（Release 只把当前 target 收回 1.0，不动记忆）。
                        self.session_target = self.target_zoom;
                        self.session_overridden = true;
                        true
                    }
                    _ => false,
                }
            }
            MachineEvent::Reset => {
                if self.state == ViewState::Idle {
                    return false;
                }
                if self.request(ViewState::ZoomOut).is_err() {
                    return false;
                }
                self.target_zoom = ZOOM_MIN;
                true
            }
        }
    }

    /// 推进一帧：弹簧收敛 + IDLE 判定（ZOOM_OUT 且弹簧稳定 → IDLE，§8.2）。
    pub fn tick(&mut self, dt: f32) {
        self.zoom = self.zoom.step(self.target_zoom, ZOOM_HZ, ZOOM_ZETA, dt);
        // 相机临界弹簧（同参数；M1 简化为标量式逐轴）
        self.cam.x = self.cam_step(self.cam.x, self.cam_target.x, self.cursor_vx(), dt);
        // 批 1 补齐（三轮审查 中危7）：原先只有 x 轴，cam.y 自 new() 起恒 0，
        // 于是 driver 组装的 view.frame.ty 永远是 0（线字段写死），语义状态里的
        // 垂直平移全程丢失。cam_target.y 由 set_cursor 填好，这里只是漏抄的对称一行。
        self.cam.y = self.cam_step(self.cam.y, self.cam_target.y, self.cursor_vy(), dt);
        // ↑ M1 相机即光标居中，无额外插值历史；保留接口形状供 M3 接管
        if self.state == ViewState::ZoomOut
            && self
                .zoom
                .settled(self.target_zoom, SETTLE_EPS, SETTLE_VEL_EPS)
        {
            self.state = ViewState::Idle;
            self.cam = Vec2::default();
            self.cam_target = Vec2::default();
        }
    }

    fn cursor_vx(&self) -> f32 {
        0.0
    }

    fn cursor_vy(&self) -> f32 {
        0.0
    }

    fn cam_step(&mut self, cur: f32, target: f32, _v: f32, dt: f32) -> f32 {
        // M1：相机直接贴合目标（无黑边钳制由 view.rs 负责）；M3 换成弹簧。
        let _ = (cur, dt);
        target
    }

    /// 便捷：按 TICK_DT 走一步。
    pub fn tick_frame(&mut self) {
        self.tick(TICK_DT);
    }
}

#[cfg(test)]
#[path = "state_tests.rs"]
mod tests;

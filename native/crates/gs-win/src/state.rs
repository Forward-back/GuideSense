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
            session_target: ZOOM_IDLE_TARGET,
        }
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
                        let step = ZOOM_WHEEL_STEP * n;
                        self.target_zoom =
                            (self.target_zoom + step).clamp(ZOOM_WHEEL_MIN, ZOOM_WHEEL_MAX);
                        // 会话记忆随滚轮更新（Release 只把当前 target 收回 1.0，不动记忆）。
                        self.session_target = self.target_zoom;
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
mod tests {
    use super::*;

    #[test]
    fn transition_table_legality() {
        use ViewState::*;
        assert!(can_transition(Idle, ZoomIn));
        assert!(can_transition(ZoomIn, Hold));
        assert!(can_transition(ZoomIn, ZoomOut));
        assert!(can_transition(Hold, ZoomOut));
        assert!(can_transition(ZoomOut, Idle));
        assert!(can_transition(ZoomOut, ZoomIn));
        assert!(can_transition(ZoomOut, Hold));
        // 非法跳跃
        assert!(!can_transition(Idle, Hold));
        assert!(!can_transition(Idle, ZoomOut));
        assert!(!can_transition(Hold, Idle));
        assert!(!can_transition(Hold, ZoomIn));
        assert!(!can_transition(ZoomIn, Idle));
        assert!(!can_transition(Idle, Idle));
    }

    #[test]
    fn request_rejects_illegal_without_mutation() {
        let mut m = ZoomMachine::new(true);
        assert_eq!(
            m.request(ViewState::Hold),
            Err(TransitionError {
                from: ViewState::Idle,
                to: ViewState::Hold
            })
        );
        assert_eq!(m.state, ViewState::Idle);
    }

    /// 全生命周期：按压→放大→滚轮→释放→回 1.0→IDLE。
    #[test]
    fn full_lifecycle() {
        let mut m = ZoomMachine::new(true);
        m.set_cursor(Vec2::new(960.0, 540.0));

        assert!(m.handle(MachineEvent::Press));
        assert_eq!(m.state, ViewState::ZoomIn);
        assert_eq!(m.target_zoom, 1.5);

        assert!(m.handle(MachineEvent::Wheel(1.0)));
        assert_eq!(m.state, ViewState::Hold);
        assert!((m.target_zoom - 1.55).abs() < 1e-6);
        // 上限钳制（PRD 0.05x/格：1.55 → 2.5 需 19 格，跑 30 格必触顶）
        for _ in 0..30 {
            m.handle(MachineEvent::Wheel(1.0));
        }
        assert_eq!(m.target_zoom, ZOOM_WHEEL_MAX);
        // 下限钳制（2.5 → 1.25 需 25 格，跑 40 格必触底）
        for _ in 0..40 {
            m.handle(MachineEvent::Wheel(-1.0));
        }
        assert_eq!(m.target_zoom, ZOOM_WHEEL_MIN);

        assert!(m.handle(MachineEvent::Release));
        assert_eq!(m.state, ViewState::ZoomOut);
        assert_eq!(m.target_zoom, 1.0);

        // 弹簧收敛后自动回 IDLE（≈117ms ≈ 8 ticks 内）
        for _ in 0..30 {
            m.tick_frame();
        }
        assert_eq!(m.state, ViewState::Idle);
        assert!((m.zoom.x - 1.0).abs() < 1e-3);
    }

    /// 相机两轴都跟随光标（批 1 修复：原先 tick 里只抄了 x 轴，`cam.y` 自 `new()` 起恒 0，
    /// 于是 driver 组装的 `view.frame.ty` 永远是 0——线字段写死，语义状态丢垂直平移）。
    #[test]
    fn cam_tracks_cursor_on_both_axes() {
        let mut m = ZoomMachine::new(true);
        m.set_cursor(Vec2::new(960.0, 540.0));
        assert!(m.handle(MachineEvent::Press));
        m.tick_frame();
        assert_eq!(m.cam.x, 960.0);
        assert_eq!(m.cam.y, 540.0, "y 轴漏抄时这里是 0");

        m.set_cursor(Vec2::new(300.0, 20.0));
        m.tick_frame();
        assert_eq!(m.cam.x, 300.0);
        assert_eq!(m.cam.y, 20.0);

        assert!(m.handle(MachineEvent::Release));
        for _ in 0..30 {
            m.tick_frame();
        }
        assert_eq!(m.state, ViewState::Idle);
        assert_eq!(m.cam.x, 0.0);
        assert_eq!(m.cam.y, 0.0, "回 IDLE 两轴一并清零");
    }

    /// enabled=false 时 Press 无效；关闭时活动状态走 ZOOM_OUT 回收。
    #[test]
    fn disabled_semantics() {
        let mut m = ZoomMachine::new(false);
        assert!(!m.handle(MachineEvent::Press));
        assert_eq!(m.state, ViewState::Idle);

        let mut m = ZoomMachine::new(true);
        m.handle(MachineEvent::Press);
        assert!(m.handle(MachineEvent::Enabled(false)));
        assert_eq!(m.state, ViewState::ZoomOut);
        assert_eq!(m.target_zoom, 1.0);
    }

    /// Reset 从任意活动态走 ZOOM_OUT；IDLE 下无动作。
    #[test]
    fn reset_event() {
        let mut m = ZoomMachine::new(true);
        assert!(!m.handle(MachineEvent::Reset)); // IDLE 无动作
        m.handle(MachineEvent::Press);
        m.handle(MachineEvent::Wheel(1.0)); // HOLD
        assert!(m.handle(MachineEvent::Reset));
        assert_eq!(m.state, ViewState::ZoomOut);
    }

    /// HOLD 状态必须至少经历 ZOOM_IN（无 Idle→Hold 直达边）。
    #[test]
    fn hold_requires_zoom_in() {
        let mut m = ZoomMachine::new(true);
        assert!(!m.handle(MachineEvent::Wheel(1.0))); // IDLE 下滚轮无状态效果
        assert_eq!(m.state, ViewState::Idle);
    }

    /// PRD A3 步进钉：每格 ±0.05x（原 spike 0.25 已收紧）。按住后单格上/下各验一步，
    /// 并确认 Wheel(-2.0) 一次走两格 = 0.10。
    #[test]
    fn wheel_step_is_prd_005() {
        let mut m = ZoomMachine::new(true);
        m.handle(MachineEvent::Press); // target 1.5, ZoomIn
        assert!(m.handle(MachineEvent::Wheel(1.0))); // Hold
        assert!((m.target_zoom - 1.55).abs() < 1e-6, "一格 +0.05");
        assert!(m.handle(MachineEvent::Wheel(-1.0)));
        assert!((m.target_zoom - 1.50).abs() < 1e-6, "回退一格 -0.05");
        assert!(m.handle(MachineEvent::Wheel(-2.0)));
        assert!((m.target_zoom - 1.40).abs() < 1e-6, "两格 -0.10");
    }

    /// 钳制边界钉：大量正/负格分别停在 2.5 / 1.25，不得越界（PRD A3 范围）。
    #[test]
    fn wheel_clamps_to_prd_range() {
        let mut m = ZoomMachine::new(true);
        m.handle(MachineEvent::Press);
        m.handle(MachineEvent::Wheel(1.0)); // 进 Hold
        for _ in 0..100 {
            m.handle(MachineEvent::Wheel(1.0));
        }
        assert_eq!(m.target_zoom, ZOOM_WHEEL_MAX);
        for _ in 0..100 {
            m.handle(MachineEvent::Wheel(-1.0));
        }
        assert_eq!(m.target_zoom, ZOOM_WHEEL_MIN);
    }

    /// M3：倍率会话内记住（PRD:146/:417）。首次按压回默认 1.5；滚轮调出的值成为记忆，
    /// 松开→再按压以此为起点；记忆同样受 1.25/2.5 钳制。
    #[test]
    fn session_target_remembered_across_presses() {
        let mut m = ZoomMachine::new(true);
        m.handle(MachineEvent::Press);
        assert!((m.target_zoom - 1.5).abs() < 1e-6, "首按默认 1.5");
        m.handle(MachineEvent::Wheel(1.0));
        m.handle(MachineEvent::Wheel(1.0)); // 1.5 → 1.60
        assert!((m.target_zoom - 1.60).abs() < 1e-6);
        m.handle(MachineEvent::Release);
        assert_eq!(m.target_zoom, ZOOM_MIN, "松开只回收当前 target");
        for _ in 0..30 {
            m.tick_frame();
        }
        assert_eq!(m.state, ViewState::Idle);
        m.handle(MachineEvent::Press);
        assert!(
            (m.target_zoom - 1.60).abs() < 1e-6,
            "再按压应以上次会话目标 1.60 起，实得 {}",
            m.target_zoom
        );
        m.handle(MachineEvent::Wheel(-1.0));
        assert!((m.target_zoom - 1.55).abs() < 1e-6, "记忆起点上继续 ±0.05");
        // 记忆受钳制：压到下限后，下次按压从 1.25 起（不会掉出 PRD 区间）
        m.handle(MachineEvent::Release);
        for _ in 0..30 {
            m.tick_frame();
        }
        m.handle(MachineEvent::Press); // 回 1.55（记忆）
        for _ in 0..100 {
            m.handle(MachineEvent::Wheel(-1.0)); // 钳到 1.25，记忆同步
        }
        m.handle(MachineEvent::Release);
        for _ in 0..30 {
            m.tick_frame();
        }
        m.handle(MachineEvent::Press);
        assert!((m.target_zoom - ZOOM_WHEEL_MIN).abs() < 1e-6);
    }

    /// M3：Enabled(false) 边沿（zoom.enabled.set 关闭再开）不清记忆。
    /// 钉死点：若清成 1.5，关闭时 target=1.0 → 重开按压会得到 1.0 而非 1.6，行为错。
    #[test]
    fn disable_enable_edge_keeps_session_memory() {
        let mut m = ZoomMachine::new(true);
        m.handle(MachineEvent::Press);
        m.handle(MachineEvent::Wheel(1.0));
        m.handle(MachineEvent::Wheel(1.0)); // 记忆 1.60
        assert!(m.handle(MachineEvent::Enabled(false)));
        assert_eq!(m.state, ViewState::ZoomOut);
        assert_eq!(m.target_zoom, ZOOM_MIN);
        m.handle(MachineEvent::Enabled(true));
        for _ in 0..30 {
            m.tick_frame();
        }
        m.handle(MachineEvent::Press);
        assert!(
            (m.target_zoom - 1.60).abs() < 1e-6,
            "关→开属同会话，记忆 1.60 仍在（且不得是 1.0/被回收值），实得 {}",
            m.target_zoom
        );
    }

    /// M3：Reset（win.setActive 强制回收）同样不清记忆——回收的是当前 target，
    /// 下次按压回到上次会话目标。
    #[test]
    fn reset_keeps_session_memory() {
        let mut m = ZoomMachine::new(true);
        m.handle(MachineEvent::Press);
        m.handle(MachineEvent::Wheel(2.0)); // 1.60
        assert!(m.handle(MachineEvent::Reset));
        assert_eq!(m.target_zoom, ZOOM_MIN);
        for _ in 0..30 {
            m.tick_frame();
        }
        m.handle(MachineEvent::Press);
        assert!(
            (m.target_zoom - 1.60).abs() < 1e-6,
            "Reset 后重按回到记忆值"
        );
    }
}

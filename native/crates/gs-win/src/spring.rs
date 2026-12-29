//! 弹簧数学：迁移自 spikes/stage0/src/zoommath.rs（S-6 已验证闭式解）。
//! M1 只带纯数学部分（capture 的渲染层不需要它）。
//!
//! 模型：二阶质量-弹簧 `ẍ + 2ζω·ẋ + ω²(x−target) = 0`，ω = 2π·hz。
//! 闭式解按 ζ 分三支（过临界/临界/欠临界），任意 dt 精确推进，无需数值积分。
//! 产品参数（§8.2）：f = 10Hz、ζ = 1.0（临界阻尼：无过冲，1.0→1.5 约 117ms 稳定）。

/// 二维向量（物理像素 / f32，与 S-6 spike 一致）。
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Vec2 {
    pub x: f32,
    pub y: f32,
}

impl Vec2 {
    pub const fn new(x: f32, y: f32) -> Self {
        Self { x, y }
    }
    pub fn add(self, o: Self) -> Self {
        Self::new(self.x + o.x, self.y + o.y)
    }
    pub fn sub(self, o: Self) -> Self {
        Self::new(self.x - o.x, self.y - o.y)
    }
    pub fn scale(self, k: f32) -> Self {
        Self::new(self.x * k, self.y * k)
    }
    pub fn len(self) -> f32 {
        (self.x * self.x + self.y * self.y).sqrt()
    }
}

/// 单自由度弹簧状态。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Spring {
    /// 当前值
    pub x: f32,
    /// 当前速度（单位/秒）
    pub v: f32,
}

impl Spring {
    pub const fn at_rest(x: f32) -> Self {
        Self { x, v: 0.0 }
    }

    /// 向 target 推进 dt 秒，返回新状态（S-6 闭式解原样迁移）。
    pub fn step(&self, target: f32, hz: f32, zeta: f32, dt: f32) -> Self {
        let omega = 2.0 * std::f32::consts::PI * hz;
        let x0 = self.x - target;
        let v0 = self.v;

        if zeta > 1.0 + 1e-9 {
            // 过临界阻尼：两个实根
            let s = (zeta * zeta - 1.0).sqrt();
            let r1 = -omega * (zeta - s);
            let r2 = -omega * (zeta + s);
            let c1 = (v0 - r2 * x0) / (r1 - r2);
            let c2 = x0 - c1;
            let e1 = (r1 * dt).exp();
            let e2 = (r2 * dt).exp();
            let x = target + (c1 * e1 + c2 * e2);
            let v = c1 * r1 * e1 + c2 * r2 * e2;
            Self { x, v }
        } else if (zeta - 1.0).abs() <= 1e-9 {
            // 临界阻尼：x(t) = (a + b·t)·e^(−ωt)
            let e = (-omega * dt).exp();
            let a = x0;
            let b = v0 + omega * x0;
            let x = target + (a + b * dt) * e;
            let v = (v0 - omega * b * dt) * e;
            Self { x, v }
        } else {
            // 欠临界阻尼：衰减振荡
            let wd = omega * (1.0 - zeta * zeta).sqrt();
            let e = (-zeta * omega * dt).exp();
            let a = x0;
            let b = (v0 + zeta * omega * x0) / wd;
            let (sin, cos) = (wd * dt).sin_cos();
            let x = target + e * (a * cos + b * sin);
            let v = e * ((b * wd - a * zeta * omega) * cos - (a * wd + b * zeta * omega) * sin);
            Self { x, v }
        }
    }

    /// 是否达到“稳定”判据（S-6 测试口径：位移误差 ≤eps 且速度 ≤veps）。
    pub fn settled(&self, target: f32, eps: f32, vel_eps: f32) -> bool {
        (self.x - target).abs() <= eps && self.v.abs() <= vel_eps
    }
}

/// S-6 实测的稳定参数（§8.2 推荐值）。
pub const ZOOM_HZ: f32 = 10.0;
/// 阻尼比（临界）。
pub const ZOOM_ZETA: f32 = 1.0;
/// 位移稳定阈值（S-6 settle_eps）。
pub const SETTLE_EPS: f32 = 0.01;
/// 速度稳定阈值（S-6 settle_vel_eps）。
pub const SETTLE_VEL_EPS: f32 = 0.1;
/// 60Hz tick 步长（驱动帧率，§9.2 view.frame 60Hz）。
pub const TICK_DT: f32 = 1.0 / 60.0;

/// 从 from 稳定到 to 所需的毫秒数（S-6 判据逐步推进；上限 2000ms 防呆）。
pub fn settle_ms(from: f32, to: f32) -> f64 {
    let mut s = Spring::at_rest(from);
    let mut t = 0usize;
    loop {
        s = s.step(to, ZOOM_HZ, ZOOM_ZETA, TICK_DT);
        t += 1;
        if s.settled(to, SETTLE_EPS, SETTLE_VEL_EPS) || t > 2000 * 60 / 1000 {
            return t as f64 * (TICK_DT as f64 * 1000.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 任务验收：1.0→1.5x 稳定耗时 ≈116.7ms（S-6 实测 7 ticks @60Hz），且零过冲。
    #[test]
    fn spring_settles_116ms_no_overshoot() {
        let ms = settle_ms(1.0, 1.5);
        // 7 ticks = 116.67ms；容差 ±1 tick（≈16.7ms）
        assert!((ms - 116.67).abs() <= 16.7, "settle_ms={ms}");

        let mut s = Spring::at_rest(1.0);
        let mut overshoot = 0.0f32;
        for _ in 0..30 {
            s = s.step(1.5, ZOOM_HZ, ZOOM_ZETA, TICK_DT);
            // 临界阻尼单调逼近：越过目标即为过冲
            overshoot = overshoot.max(s.x - 1.5);
        }
        assert!(overshoot <= 0.0, "临界阻尼不允许过冲，实测 {overshoot}");
        assert!((s.x - 1.5).abs() < 1e-3);
    }

    /// 欠阻尼必须出现可观测过冲（确认公式分支没写反）。
    #[test]
    fn underdamped_overshoots() {
        let mut s = Spring::at_rest(1.0);
        let mut max_over = 0.0f32;
        for _ in 0..60 {
            s = s.step(1.5, ZOOM_HZ, 0.5, TICK_DT);
            max_over = max_over.max(s.x - 1.5);
        }
        assert!(max_over > 0.01, "欠阻尼应过冲，实测 {max_over}");
    }

    /// 速度初值非零时闭式解仍连续（step(小dt) 合成等价于大 dt 的近似检查）。
    #[test]
    fn critical_step_matches_exponential_decay_shape() {
        let s = Spring { x: 2.0, v: 0.0 };
        let a = s.step(1.0, ZOOM_HZ, ZOOM_ZETA, 0.01);
        let b = s
            .step(1.0, ZOOM_HZ, ZOOM_ZETA, 0.005)
            .step(1.0, ZOOM_HZ, ZOOM_ZETA, 0.005);
        assert!((a.x - b.x).abs() < 1e-3);
        assert!((a.v - b.v).abs() < 1e-2);
    }

    #[test]
    fn vec2_ops() {
        let v = Vec2::new(3.0, 4.0);
        assert_eq!(v.len(), 5.0);
        assert_eq!(v.add(Vec2::new(1.0, -1.0)), Vec2::new(4.0, 3.0));
        assert_eq!(v.sub(v), Vec2::default());
        assert_eq!(v.scale(2.0), Vec2::new(6.0, 8.0));
    }
}

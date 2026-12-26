//! S-6: cursor-anchored zoom state machine + spring math prototype.
//!
//! Pure deterministic simulation (no windows): fixed-step 60 Hz / 120 Hz,
//! scripted events, exact closed-form spring steps so results are independent
//! of frame rate. Model:
//!   - Viewport (screen): 1536x864 logical px (= 1920x1080 physical @125%).
//!   - World (stage/window content): 1920x1080 logical px.
//!   - Camera: center in world coords + zoom in [1.0, 1.6].
//!   - Home camera = (768, 432) -> screen (s) maps 1:1 to world (s) at zoom 1.
//!   - Anchor invariant: the world point grabbed under the cursor at ENGAGE
//!     stays under the cursor as the cursor moves and zoom changes:
//!       cam_target = anchor - (cursor - viewport_center) / zoom
//!     clamped so the visible world rect never leaves [0, WORLD_W]x[0, WORLD_H].
//!   - During RELEASE the camera springs back home and zoom springs to 1.0.

use std::f64::consts::PI;

pub const VIEW_W: f64 = 1536.0;
pub const VIEW_H: f64 = 864.0;
pub const WORLD_W: f64 = 1920.0;
pub const WORLD_H: f64 = 1080.0;
pub const ZOOM_MIN: f64 = 1.0;
pub const ZOOM_MAX: f64 = 1.6;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Vec2 {
    pub x: f64,
    pub y: f64,
}

impl Vec2 {
    pub const fn new(x: f64, y: f64) -> Self {
        Self { x, y }
    }
    fn add(self, o: Vec2) -> Vec2 {
        Vec2::new(self.x + o.x, self.y + o.y)
    }
    fn sub(self, o: Vec2) -> Vec2 {
        Vec2::new(self.x - o.x, self.y - o.y)
    }
    fn scale(self, k: f64) -> Vec2 {
        Vec2::new(self.x * k, self.y * k)
    }
    fn len(self) -> f64 {
        (self.x * self.x + self.y * self.y).sqrt()
    }
}

fn viewport_center() -> Vec2 {
    Vec2::new(VIEW_W * 0.5, VIEW_H * 0.5)
}

fn home_camera() -> Vec2 {
    // Top-left aligned world view at zoom 1: screen == world for this region.
    Vec2::new(VIEW_W * 0.5, VIEW_H * 0.5)
}

fn clamp_x(x: f64, z: f64, world: f64, view: f64) -> f64 {
    let half = view * 0.5 / z;
    let lo = half;
    let hi = world - half;
    if lo >= hi {
        world * 0.5
    } else {
        x.max(lo).min(hi)
    }
}

fn clamp_camera(c: Vec2, z: f64) -> Vec2 {
    Vec2::new(
        clamp_x(c.x, z, WORLD_W, VIEW_W),
        clamp_x(c.y, z, WORLD_H, VIEW_H),
    )
}

fn world_to_screen(w: Vec2, cam: Vec2, z: f64) -> Vec2 {
    w.sub(cam).scale(z).add(viewport_center())
}

fn screen_to_world(s: Vec2, cam: Vec2, z: f64) -> Vec2 {
    cam.add(s.sub(viewport_center()).scale(1.0 / z))
}

/// Exact step of a 2nd-order spring-damper toward a constant target.
/// Works for underdamped (zeta<1), critically damped (zeta==1) and overdamped
/// (zeta>1) in closed form, so the result is frame-rate independent.
#[derive(Clone, Copy, Debug)]
pub struct Spring {
    pub x: f64,
    pub v: f64,
}

impl Spring {
    pub fn new(x: f64, v: f64) -> Self {
        Self { x, v }
    }

    pub fn step(&mut self, target: f64, hz: f64, zeta: f64, dt: f64) {
        let omega = 2.0 * PI * hz;
        let x0 = self.x - target;
        let v0 = self.v;
        if zeta > 1.0 + 1e-9 {
            let s = (zeta * zeta - 1.0).sqrt();
            let r1 = -omega * (zeta - s);
            let r2 = -omega * (zeta + s);
            let c1 = (v0 - r2 * x0) / (r1 - r2);
            let c2 = x0 - c1;
            let e1 = (r1 * dt).exp();
            let e2 = (r2 * dt).exp();
            self.x = target + c1 * e1 + c2 * e2;
            self.v = r1 * c1 * e1 + r2 * c2 * e2;
        } else if (zeta - 1.0).abs() <= 1e-9 {
            // Critically damped: x(t) = target + (a + b t) e^{-w t}.
            let e = (-omega * dt).exp();
            let a = x0;
            let b = v0 + omega * x0;
            self.x = target + (a + b * dt) * e;
            self.v = (v0 - omega * b * dt) * e;
        } else {
            let wd = omega * (1.0 - zeta * zeta).sqrt();
            let e = (-zeta * omega * dt).exp();
            let c = (wd * dt).cos();
            let s = (wd * dt).sin();
            let a = x0;
            let b = (v0 + zeta * omega * x0) / wd;
            self.x = target + e * (a * c + b * s);
            self.v = e * ((b * wd - a * zeta * omega) * c - (a * wd + b * zeta * omega) * s);
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ZoomState {
    Idle,
    Engage,
    Follow,
    Release,
}

impl ZoomState {
    fn label(self) -> &'static str {
        match self {
            ZoomState::Idle => "IDLE",
            ZoomState::Engage => "ENGAGE",
            ZoomState::Follow => "FOLLOW",
            ZoomState::Release => "RELEASE",
        }
    }
}

#[derive(Clone, Debug)]
pub struct ZoomParams {
    pub zoom_hz: f64,
    pub zoom_zeta: f64,
    pub cam_hz: f64,
    pub cam_zeta: f64,
    pub zoom_click: f64,
    pub zoom_double: f64,
    pub zoom_dwell: f64,
    pub zoom_activity: f64,
    pub dwell_ms: f64,
    pub settle_eps: f64,
    pub settle_vel_eps: f64,
    pub cam_settle_eps: f64,
    pub cam_settle_vel_eps: f64,
}

impl Default for ZoomParams {
    fn default() -> Self {
        Self {
            zoom_hz: 10.0,
            zoom_zeta: 1.0,
            cam_hz: 10.0,
            cam_zeta: 1.0,
            zoom_click: 1.5,
            zoom_double: 1.6,
            zoom_dwell: 1.35,
            zoom_activity: 1.45,
            dwell_ms: 350.0,
            settle_eps: 0.01,         // zoom units (~2% of a 0.5 step)
            settle_vel_eps: 0.1,      // zoom units / s
            cam_settle_eps: 1.0,      // world px
            cam_settle_vel_eps: 5.0,  // world px / s
        }
    }
}

#[derive(Clone, Debug)]
pub struct ZoomStep {
    pub kind: &'static str,
    pub settle_ms: Option<f64>,
    pub overshoot_pct: f64,
}

#[derive(Clone, Debug)]
pub struct ReleaseStep {
    pub settle_ms: Option<f64>,
    pub idle_ms: Option<f64>,
    pub undershoot_pct: f64,
}

struct ActiveStep {
    kind: &'static str,
    start_t: f64,
    from: f64,
    target: f64,
    max_above: f64,
    min_below: f64,
    settled_ms: Option<f64>,
}

struct ActiveRelease {
    start_t: f64,
    from: f64,
    min_zoom: f64,
    settle_ms: Option<f64>,
}

#[derive(Clone, Debug, Default)]
pub struct Metrics {
    pub ticks: u64,
    pub paused_ticks: u64,
    pub state_seq: Vec<ZoomState>,
    pub max_zoom_raw: f64,
    pub min_zoom_raw: f64,
    pub zoom_clamp_events: u64,
    pub steps: Vec<ZoomStep>,
    pub releases: Vec<ReleaseStep>,
    pub clamp_ticks: u64,
    pub anchor_interior_max_px: f64,
    pub anchor_clamp_max_px: f64,
    pub relock_after_clamp_ms: Option<f64>,
    pub edge_violations: u64,
    pub edge_violation_max_px: f64,
    pub dwell_trigger_ms: Option<f64>,
}

pub struct ZoomMachine {
    pub params: ZoomParams,
    pub state: ZoomState,
    pub paused: bool,
    pub zoom: f64,
    pub zoom_vel: f64,
    pub zoom_target: f64,
    pub cam: Vec2,
    pub cam_vel: Vec2,
    pub anchor: Vec2,
    pub cursor: Vec2,
    dwell_pos: Option<Vec2>,
    dwell_elapsed: f64,
    active_step: Option<ActiveStep>,
    active_release: Option<ActiveRelease>,
    last_clamped_t: Option<f64>,
    relock_pending: bool,
    pub metrics: Metrics,
}

impl ZoomMachine {
    pub fn new(params: ZoomParams, start_cursor: Vec2) -> Self {
        let mut m = Self {
            params,
            state: ZoomState::Idle,
            paused: false,
            zoom: ZOOM_MIN,
            zoom_vel: 0.0,
            zoom_target: ZOOM_MIN,
            cam: home_camera(),
            cam_vel: Vec2::new(0.0, 0.0),
            anchor: start_cursor,
            cursor: start_cursor,
            dwell_pos: None,
            dwell_elapsed: 0.0,
            active_step: None,
            active_release: None,
            last_clamped_t: None,
            relock_pending: false,
            metrics: Metrics {
                max_zoom_raw: ZOOM_MIN,
                min_zoom_raw: ZOOM_MIN,
                state_seq: vec![ZoomState::Idle],
                ..Default::default()
            },
        };
        m.metrics.state_seq.clear();
        m.metrics.state_seq.push(ZoomState::Idle);
        m
    }

    fn set_state(&mut self, s: ZoomState) {
        if self.state != s {
            self.state = s;
            self.metrics.state_seq.push(s);
        }
    }

    fn finalize_step(&mut self) {
        if let Some(st) = self.active_step.take() {
            let overshoot_pct = if st.target > st.from {
                ((st.max_above - st.target) / (st.target - st.from) * 100.0).max(0.0)
            } else if st.target < st.from {
                ((st.target - st.min_below) / (st.from - st.target) * 100.0).max(0.0)
            } else {
                0.0
            };
            self.metrics.steps.push(ZoomStep {
                kind: st.kind,
                settle_ms: st.settled_ms,
                overshoot_pct,
            });
        }
    }

    fn start_step(&mut self, kind: &'static str, t: f64, from: f64, target: f64) {
        self.finalize_step();
        self.active_step = Some(ActiveStep {
            kind,
            start_t: t,
            from,
            target,
            max_above: from,
            min_below: from,
            settled_ms: None,
        });
    }

    fn enter_engage(&mut self, t: f64, kind: &'static str, target: f64, pos: Vec2) {
        debug_assert_eq!(self.state, ZoomState::Idle);
        let target = target.clamp(ZOOM_MIN, ZOOM_MAX);
        self.cursor = pos;
        self.anchor = screen_to_world(pos, home_camera(), ZOOM_MIN);
        self.zoom = ZOOM_MIN;
        self.zoom_vel = 0.0;
        self.zoom_target = target;
        self.paused = false;
        self.dwell_pos = None;
        self.dwell_elapsed = 0.0;
        self.last_clamped_t = None;
        self.relock_pending = false;
        self.start_step(kind, t, ZOOM_MIN, target);
        self.set_state(ZoomState::Engage);
    }

    fn start_release(&mut self, t: f64) {
        if !matches!(self.state, ZoomState::Engage | ZoomState::Follow) {
            return;
        }
        self.finalize_step();
        self.paused = false;
        self.zoom_target = ZOOM_MIN;
        self.active_release = Some(ActiveRelease {
            start_t: t,
            from: self.zoom,
            min_zoom: self.zoom,
            settle_ms: None,
        });
        self.cam_vel = Vec2::new(0.0, 0.0);
        self.dwell_pos = None;
        self.dwell_elapsed = 0.0;
        self.set_state(ZoomState::Release);
    }

    pub fn pointer_move(&mut self, _t: f64, pos: Vec2) {
        self.cursor = pos;
        if self.state == ZoomState::Idle {
            match self.dwell_pos {
                None => {
                    self.dwell_pos = Some(pos);
                    self.dwell_elapsed = 0.0;
                }
                Some(p) => {
                    if pos.sub(p).len() > 2.0 {
                        self.dwell_pos = Some(pos);
                        self.dwell_elapsed = 0.0;
                    }
                }
            }
        }
    }

    pub fn click(&mut self, t: f64, pos: Vec2) {
        match self.state {
            ZoomState::Idle => {
                self.enter_engage(t, "click", self.params.zoom_click, pos)
            }
            _ => self.cursor = pos,
        }
    }

    pub fn double_click(&mut self, t: f64, pos: Vec2) {
        match self.state {
            ZoomState::Idle => {
                self.enter_engage(t, "double_click", self.params.zoom_double, pos)
            }
            _ => self.cursor = pos,
        }
    }

    pub fn activity(&mut self, t: f64, pos: Vec2) {
        match self.state {
            ZoomState::Idle => {
                self.enter_engage(t, "activity", self.params.zoom_activity, pos)
            }
            _ => self.cursor = pos,
        }
    }

    pub fn set_zoom(&mut self, t: f64, z: f64) {
        let z = z.clamp(ZOOM_MIN, ZOOM_MAX);
        match self.state {
            ZoomState::Idle => {
                if z > ZOOM_MIN + 1e-9 {
                    self.enter_engage(t, "override", z, self.cursor);
                }
            }
            ZoomState::Engage | ZoomState::Follow => {
                if z <= ZOOM_MIN + 1e-9 {
                    self.start_release(t);
                } else if (z - self.zoom_target).abs() > 1e-9 {
                    let from = self.zoom;
                    self.zoom_target = z;
                    self.start_step("override", t, from, z);
                }
            }
            ZoomState::Release => {}
        }
    }

    pub fn pause(&mut self) {
        if matches!(self.state, ZoomState::Engage | ZoomState::Follow) {
            self.paused = true;
        }
    }

    pub fn resume(&mut self) {
        self.paused = false;
    }

    pub fn reset(&mut self, t: f64) {
        self.start_release(t);
    }

    fn record_zoom_raw(&mut self, raw: f64) {
        if raw > self.metrics.max_zoom_raw {
            self.metrics.max_zoom_raw = raw;
        }
        if raw < self.metrics.min_zoom_raw {
            self.metrics.min_zoom_raw = raw;
        }
    }

    fn check_edges(&mut self, cam: Vec2, z: f64) {
        let half = Vec2::new(VIEW_W * 0.5 / z, VIEW_H * 0.5 / z);
        let left = cam.x - half.x;
        let right = cam.x + half.x;
        let top = cam.y - half.y;
        let bottom = cam.y + half.y;
        let v = (-left)
            .max(right - WORLD_W)
            .max(-top)
            .max(bottom - WORLD_H)
            .max(0.0);
        if v > 1e-6 {
            self.metrics.edge_violations += 1;
            if v > self.metrics.edge_violation_max_px {
                self.metrics.edge_violation_max_px = v;
            }
        }
    }

    /// Advances one fixed simulation step of `dt` seconds at simulation time `t`.
    pub fn tick(&mut self, t: f64, dt: f64) {
        self.metrics.ticks += 1;
        match self.state {
            ZoomState::Idle => {
                if let Some(p) = self.dwell_pos {
                    if self.cursor.sub(p).len() <= 2.0 {
                        self.dwell_elapsed += dt;
                        if self.dwell_elapsed * 1000.0 >= self.params.dwell_ms - 1e-9 {
                            let ms = self.dwell_elapsed * 1000.0;
                            self.metrics.dwell_trigger_ms = Some(ms);
                            let z = self.params.zoom_dwell;
                            self.enter_engage(t, "dwell", z, self.cursor);
                        }
                    } else {
                        self.dwell_pos = Some(self.cursor);
                        self.dwell_elapsed = 0.0;
                    }
                }
            }
            ZoomState::Engage | ZoomState::Follow => {
                if self.paused {
                    self.metrics.paused_ticks += 1;
                    return;
                }
                let mut spring = Spring::new(self.zoom, self.zoom_vel);
                spring.step(self.zoom_target, self.params.zoom_hz, self.params.zoom_zeta, dt);
                let raw = spring.x;
                self.record_zoom_raw(raw);
                let mut z = raw;
                if z > ZOOM_MAX {
                    self.metrics.zoom_clamp_events += 1;
                    z = ZOOM_MAX;
                    if spring.v > 0.0 {
                        spring.v = 0.0;
                    }
                } else if z < ZOOM_MIN {
                    self.metrics.zoom_clamp_events += 1;
                    z = ZOOM_MIN;
                    if spring.v < 0.0 {
                        spring.v = 0.0;
                    }
                }
                self.zoom = z;
                self.zoom_vel = spring.v;

                let vc = viewport_center();
                let desired = self
                    .anchor
                    .sub(self.cursor.sub(vc).scale(1.0 / self.zoom));
                let cam_des = clamp_camera(desired, self.zoom);
                let clamp_delta = cam_des.sub(desired).len();
                self.cam = cam_des;
                self.check_edges(self.cam, self.zoom);

                let anchor_screen = world_to_screen(self.anchor, self.cam, self.zoom);
                let err = anchor_screen.sub(self.cursor).len();
                if clamp_delta > 1e-9 {
                    self.metrics.clamp_ticks += 1;
                    if err > self.metrics.anchor_clamp_max_px {
                        self.metrics.anchor_clamp_max_px = err;
                    }
                    self.last_clamped_t = Some(t);
                    self.relock_pending = true;
                } else {
                    if err > self.metrics.anchor_interior_max_px {
                        self.metrics.anchor_interior_max_px = err;
                    }
                    if self.relock_pending && err < 0.5 {
                        if let Some(lt) = self.last_clamped_t {
                            self.metrics.relock_after_clamp_ms = Some((t - lt) * 1000.0);
                        }
                        self.relock_pending = false;
                    }
                }

                // Active zoom step bookkeeping.
                let eps_ok = {
                    let p = &self.params;
                    (self.zoom - self.zoom_target).abs() <= p.settle_eps
                        && self.zoom_vel.abs() <= p.settle_vel_eps
                };
                if let Some(st) = self.active_step.as_mut() {
                    if self.zoom > st.max_above {
                        st.max_above = self.zoom;
                    }
                    if self.zoom < st.min_below {
                        st.min_below = self.zoom;
                    }
                    if st.settled_ms.is_none() && eps_ok {
                        st.settled_ms = Some((t - st.start_t) * 1000.0);
                    }
                }
                if self.state == ZoomState::Engage && eps_ok {
                    self.set_state(ZoomState::Follow);
                }
            }
            ZoomState::Release => {
                if self.paused {
                    self.metrics.paused_ticks += 1;
                    return;
                }
                let mut zs = Spring::new(self.zoom, self.zoom_vel);
                zs.step(ZOOM_MIN, self.params.zoom_hz, self.params.zoom_zeta, dt);
                let raw = zs.x;
                self.record_zoom_raw(raw);
                let mut z = raw;
                if z < ZOOM_MIN {
                    self.metrics.zoom_clamp_events += 1;
                    z = ZOOM_MIN;
                    if zs.v < 0.0 {
                        zs.v = 0.0;
                    }
                } else if z > ZOOM_MAX {
                    self.metrics.zoom_clamp_events += 1;
                    z = ZOOM_MAX;
                    if zs.v > 0.0 {
                        zs.v = 0.0;
                    }
                }
                self.zoom = z;
                self.zoom_vel = zs.v;

                let home = home_camera();
                let mut cx = Spring::new(self.cam.x, self.cam_vel.x);
                let mut cy = Spring::new(self.cam.y, self.cam_vel.y);
                cx.step(home.x, self.params.cam_hz, self.params.cam_zeta, dt);
                cy.step(home.y, self.params.cam_hz, self.params.cam_zeta, dt);
                self.cam = clamp_camera(Vec2::new(cx.x, cy.x), self.zoom);
                self.cam_vel = Vec2::new(cx.v, cy.v);
                self.check_edges(self.cam, self.zoom);

                let zoom_settled = (self.zoom - ZOOM_MIN).abs() <= self.params.settle_eps
                    && self.zoom_vel.abs() <= self.params.settle_vel_eps;
                let cam_err = self.cam.sub(home).len();
                let cam_settled = cam_err <= self.params.cam_settle_eps
                    && self.cam_vel.len() <= self.params.cam_settle_vel_eps;

                if let Some(rel) = self.active_release.as_mut() {
                    if self.zoom < rel.min_zoom {
                        rel.min_zoom = self.zoom;
                    }
                    if rel.settle_ms.is_none() && zoom_settled {
                        rel.settle_ms = Some((t - rel.start_t) * 1000.0);
                    }
                }
                if zoom_settled && cam_settled {
                    if let Some(rel) = self.active_release.take() {
                        let idle_ms = (t - rel.start_t) * 1000.0;
                        let undershoot_pct = if rel.min_zoom < ZOOM_MIN {
                            ((ZOOM_MIN - rel.min_zoom) / (rel.from - ZOOM_MIN).max(1e-9) * 100.0)
                                .max(0.0)
                        } else {
                            0.0
                        };
                        self.metrics.releases.push(ReleaseStep {
                            settle_ms: rel.settle_ms,
                            idle_ms: Some(idle_ms),
                            undershoot_pct,
                        });
                    }
                    self.zoom = ZOOM_MIN;
                    self.zoom_vel = 0.0;
                    self.zoom_target = ZOOM_MIN;
                    self.cam = home_camera();
                    self.cam_vel = Vec2::new(0.0, 0.0);
                    self.set_state(ZoomState::Idle);
                }
            }
        }
    }
}

// ---------------- Scripts & simulation harness ----------------

struct Key {
    t: f64,
    pos: Vec2,
}

enum ScriptEventKind {
    Click,
    DoubleClick,
    Activity,
    SetZoom(f64),
    Pause,
    Resume,
    Reset,
}

struct ScriptEvent {
    t: f64,
    kind: ScriptEventKind,
}

struct Script {
    name: &'static str,
    duration: f64,
    keys: Vec<Key>,
    events: Vec<ScriptEvent>,
    expected_states: Vec<ZoomState>,
}

fn cursor_at(keys: &[Key], t: f64) -> Vec2 {
    if keys.is_empty() {
        return Vec2::new(0.0, 0.0);
    }
    if t <= keys[0].t {
        return keys[0].pos;
    }
    for w in keys.windows(2) {
        let a = &w[0];
        let b = &w[1];
        if t <= b.t {
            let span = (b.t - a.t).max(1e-12);
            let u = ((t - a.t) / span).clamp(0.0, 1.0);
            let s = u * u * (3.0 - 2.0 * u); // smoothstep, zero velocity at ends
            return Vec2::new(
                a.pos.x + (b.pos.x - a.pos.x) * s,
                a.pos.y + (b.pos.y - a.pos.y) * s,
            );
        }
    }
    keys.last().unwrap().pos
}

fn click_event(t: f64) -> ScriptEvent {
    ScriptEvent {
        t,
        kind: ScriptEventKind::Click,
    }
}

fn make_scripts() -> Vec<Script> {
    vec![
        Script {
            name: "click_follow_override_release",
            duration: 4.8,
            keys: vec![
                Key { t: 0.0, pos: Vec2::new(600.0, 300.0) },
                Key { t: 0.5, pos: Vec2::new(900.0, 500.0) },
                Key { t: 1.2, pos: Vec2::new(900.0, 500.0) },
                Key { t: 1.8, pos: Vec2::new(1000.0, 560.0) },
                Key { t: 4.8, pos: Vec2::new(1000.0, 560.0) },
            ],
            events: vec![
                click_event(0.6),
                ScriptEvent { t: 2.2, kind: ScriptEventKind::SetZoom(1.2) },
                ScriptEvent { t: 2.6, kind: ScriptEventKind::SetZoom(1.6) },
                ScriptEvent { t: 2.9, kind: ScriptEventKind::Pause },
                ScriptEvent { t: 3.1, kind: ScriptEventKind::Resume },
                ScriptEvent { t: 3.5, kind: ScriptEventKind::Reset },
            ],
            expected_states: vec![
                ZoomState::Idle,
                ZoomState::Engage,
                ZoomState::Follow,
                ZoomState::Release,
                ZoomState::Idle,
            ],
        },
        Script {
            name: "edge_clamp",
            duration: 4.2,
            keys: vec![
                Key { t: 0.0, pos: Vec2::new(768.0, 432.0) },
                Key { t: 0.45, pos: Vec2::new(768.0, 432.0) },
                Key { t: 1.1, pos: Vec2::new(1520.0, 850.0) },
                Key { t: 1.5, pos: Vec2::new(1520.0, 850.0) },
                Key { t: 2.3, pos: Vec2::new(16.0, 16.0) },
                Key { t: 2.7, pos: Vec2::new(16.0, 16.0) },
                Key { t: 3.3, pos: Vec2::new(768.0, 432.0) },
                Key { t: 4.2, pos: Vec2::new(768.0, 432.0) },
            ],
            events: vec![
                click_event(0.2),
                ScriptEvent { t: 3.7, kind: ScriptEventKind::Reset },
            ],
            expected_states: vec![
                ZoomState::Idle,
                ZoomState::Engage,
                ZoomState::Follow,
                ZoomState::Release,
                ZoomState::Idle,
            ],
        },
        Script {
            name: "dwell_doubleclick_activity",
            duration: 4.4,
            keys: vec![
                Key { t: 0.0, pos: Vec2::new(500.0, 400.0) },
                Key { t: 0.2, pos: Vec2::new(800.0, 450.0) },
                Key { t: 4.4, pos: Vec2::new(800.0, 450.0) },
            ],
            events: vec![
                ScriptEvent { t: 1.2, kind: ScriptEventKind::Pause },
                ScriptEvent { t: 1.5, kind: ScriptEventKind::Resume },
                ScriptEvent { t: 1.8, kind: ScriptEventKind::Reset },
                ScriptEvent { t: 2.4, kind: ScriptEventKind::DoubleClick },
                ScriptEvent { t: 3.0, kind: ScriptEventKind::Reset },
                ScriptEvent { t: 3.5, kind: ScriptEventKind::Activity },
            ],
            expected_states: vec![
                ZoomState::Idle,
                ZoomState::Engage,
                ZoomState::Follow,
                ZoomState::Release,
                ZoomState::Idle,
                ZoomState::Engage,
                ZoomState::Follow,
                ZoomState::Release,
                ZoomState::Idle,
                ZoomState::Engage,
                ZoomState::Follow,
            ],
        },
    ]
}

fn step_response_script() -> Script {
    Script {
        name: "step_response",
        duration: 2.8,
        keys: vec![
            Key { t: 0.0, pos: Vec2::new(768.0, 432.0) },
            Key { t: 2.8, pos: Vec2::new(768.0, 432.0) },
        ],
        events: vec![
            click_event(0.2),
            ScriptEvent { t: 1.7, kind: ScriptEventKind::Reset },
        ],
        expected_states: vec![
            ZoomState::Idle,
            ZoomState::Engage,
            ZoomState::Follow,
            ZoomState::Release,
            ZoomState::Idle,
        ],
    }
}

fn run_script(params: &ZoomParams, rate_hz: f64, script: &Script) -> ZoomMachine {
    let dt = 1.0 / rate_hz;
    let n_ticks = (script.duration * rate_hz).ceil() as usize;
    let mut m = ZoomMachine::new(params.clone(), cursor_at(&script.keys, 0.0));
    let mut last_cursor = cursor_at(&script.keys, 0.0);
    let mut pending: Vec<(usize, usize)> = script
        .events
        .iter()
        .enumerate()
        .map(|(i, e)| (((e.t * rate_hz).round() as usize), i))
        .collect();
    pending.sort_by_key(|p| p.0);
    let mut applied = vec![false; script.events.len()];
    for k in 0..n_ticks {
        let t = k as f64 * dt;
        // Continuous cursor trajectory -> PointerMove when it changes.
        let pos = cursor_at(&script.keys, t);
        if (pos.x - last_cursor.x).abs() > 1e-9 || (pos.y - last_cursor.y).abs() > 1e-9 {
            m.pointer_move(t, pos);
            last_cursor = pos;
        }
        // Discrete script events scheduled for this frame.
        for &(frame, idx) in &pending {
            if frame == k && !applied[idx] {
                applied[idx] = true;
                let ev = &script.events[idx];
                let p = cursor_at(&script.keys, ev.t);
                match &ev.kind {
                    ScriptEventKind::Click => m.click(t, p),
                    ScriptEventKind::DoubleClick => m.double_click(t, p),
                    ScriptEventKind::Activity => m.activity(t, p),
                    ScriptEventKind::SetZoom(z) => m.set_zoom(t, *z),
                    ScriptEventKind::Pause => m.pause(),
                    ScriptEventKind::Resume => m.resume(),
                    ScriptEventKind::Reset => m.reset(t),
                }
            }
        }
        m.tick(t, dt);
    }
    m
}

struct EvalResult {
    pass: bool,
    fail_reasons: Vec<String>,
}

fn evaluate_script(m: &ZoomMachine, script: &Script) -> EvalResult {
    let mut reasons = Vec::new();
    if m.metrics.state_seq != script.expected_states {
        reasons.push(format!(
            "state_seq mismatch: {:?}",
            m.metrics.state_seq.iter().map(|s| s.label()).collect::<Vec<_>>()
        ));
    }
    if m.metrics.edge_violations > 0 {
        reasons.push(format!(
            "edge violations {} (max {:.3}px)",
            m.metrics.edge_violations, m.metrics.edge_violation_max_px
        ));
    }
    if m.metrics.zoom_clamp_events > 0 {
        reasons.push(format!("zoom clamp events {}", m.metrics.zoom_clamp_events));
    }
    if m.metrics.max_zoom_raw > ZOOM_MAX + 1e-9 || m.metrics.min_zoom_raw < ZOOM_MIN - 1e-9 {
        reasons.push(format!(
            "zoom raw out of range [{:.4}, {:.4}]",
            m.metrics.min_zoom_raw, m.metrics.max_zoom_raw
        ));
    }
    if m.metrics.anchor_interior_max_px > 1.0 {
        reasons.push(format!(
            "interior anchor error {:.3}px > 1px",
            m.metrics.anchor_interior_max_px
        ));
    }
    let mut max_over = 0.0f64;
    for st in &m.metrics.steps {
        if st.settle_ms.is_none() {
            reasons.push(format!("step {:?} did not settle", st.kind));
        }
        if st.overshoot_pct > 1.0 {
            reasons.push(format!("step overshoot {:.2}%", st.overshoot_pct));
        }
        max_over = max_over.max(st.overshoot_pct);
        if let Some(ms) = st.settle_ms {
            if ms > 300.0 {
                reasons.push(format!("step {:?} settle {:.1}ms > 300ms", st.kind, ms));
            }
        }
    }
    if m.metrics.releases.is_empty() {
        reasons.push("no release step".into());
    }
    for rel in &m.metrics.releases {
        if rel.settle_ms.is_none() || rel.idle_ms.is_none() {
            reasons.push("release did not settle".into());
        }
        if rel.undershoot_pct > 1.0 {
            reasons.push(format!("release undershoot {:.2}%", rel.undershoot_pct));
        }
        max_over = max_over.max(rel.undershoot_pct);
        if let Some(ms) = rel.settle_ms {
            if ms > 300.0 {
                reasons.push(format!("release settle {:.1}ms > 300ms", ms));
            }
        }
    }
    let _ = max_over;
    EvalResult {
        pass: reasons.is_empty(),
        fail_reasons: reasons,
    }
}

fn format_list(v: &[f64]) -> String {
    let parts: Vec<String> = v.iter().map(|x| format!("{x:.1}")).collect();
    format!("[{}]", parts.join(","))
}

fn print_script_result(rate_hz: f64, m: &ZoomMachine, script: &Script, eval: &EvalResult) {
    let mt = &m.metrics;
    let states: Vec<&str> = mt.state_seq.iter().map(|s| s.label()).collect();
    let engage: Vec<f64> = mt
        .steps
        .iter()
        .filter(|s| s.kind != "override")
        .filter_map(|s| s.settle_ms)
        .collect();
    let override_ms: Vec<f64> = mt
        .steps
        .iter()
        .filter(|s| s.kind == "override")
        .filter_map(|s| s.settle_ms)
        .collect();
    let overshoot = mt
        .steps
        .iter()
        .map(|s| s.overshoot_pct)
        .fold(0.0f64, f64::max);
    let under = mt
        .releases
        .iter()
        .map(|r| r.undershoot_pct)
        .fold(0.0f64, f64::max);
    let rel_settle: Vec<f64> = mt.releases.iter().filter_map(|r| r.settle_ms).collect();
    let rel_idle: Vec<f64> = mt.releases.iter().filter_map(|r| r.idle_ms).collect();

    println!(
        "S-6 SCRIPT={} RATE_HZ={} TICKS={} PAUSED_TICKS={}",
        script.name, rate_hz as i64, mt.ticks, mt.paused_ticks
    );
    println!("  STATES={}", states.join(">"));
    println!(
        "  MAX_ZOOM={:.4} MIN_ZOOM={:.4} ZOOM_CLAMP_EVENTS={}",
        mt.max_zoom_raw, mt.min_zoom_raw, mt.zoom_clamp_events
    );
    println!(
        "  STEPS={} SETTLE_ENGAGE_MS={} SETTLE_OVERRIDE_MS={} OVERSHOOT_MAX_PCT={:.3} RELEASE_UNDERSHOOT_MAX_PCT={:.3}",
        mt.steps.len(),
        format_list(&engage),
        format_list(&override_ms),
        overshoot,
        under
    );
    println!(
        "  RELEASES={} RELEASE_SETTLE_MS={} RELEASE_IDLE_MS={}",
        mt.releases.len(),
        format_list(&rel_settle),
        format_list(&rel_idle)
    );
    println!(
        "  ANCHOR_ERR_INTERIOR_MAX_PX={:.4} ANCHOR_ERR_CLAMP_MAX_PX={:.2} CLAMP_TICKS={} RELOCK_AFTER_CLAMP_MS={}",
        mt.anchor_interior_max_px,
        mt.anchor_clamp_max_px,
        mt.clamp_ticks,
        mt.relock_after_clamp_ms
            .map(|v| format!("{v:.1}"))
            .unwrap_or_else(|| "n/a".into())
    );
    println!(
        "  EDGE_VIOLATIONS={} EDGE_VIOLATION_MAX_PX={:.4} DWELL_TRIGGER_MS={}",
        mt.edge_violations,
        mt.edge_violation_max_px,
        mt.dwell_trigger_ms
            .map(|v| format!("{v:.1}"))
            .unwrap_or_else(|| "n/a".into())
    );
    if eval.pass {
        println!("  RESULT=PASS");
    } else {
        println!("  RESULT=FAIL reasons=\"{}\"", eval.fail_reasons.join("; "));
    }
}

pub fn run(_args: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    let params = ZoomParams::default();
    println!(
        "zoom-math: viewport={}x{} world={}x{} zoom_range={:.1}..{:.1} logical_px (1920x1080 physical @125%)",
        VIEW_W as i32, VIEW_H as i32, WORLD_W as i32, WORLD_H as i32, ZOOM_MIN, ZOOM_MAX
    );
    println!(
        "ZOOM_CONFIG zoom_hz={:.1} zoom_zeta={:.2} cam_hz={:.1} cam_zeta={:.2} zoom_click={:.2} zoom_double={:.2} zoom_dwell={:.2} zoom_activity={:.2} dwell_ms={:.0} settle_eps={:.3} settle_vel_eps={:.2} cam_settle_eps={:.1}",
        params.zoom_hz, params.zoom_zeta, params.cam_hz, params.cam_zeta,
        params.zoom_click, params.zoom_double, params.zoom_dwell, params.zoom_activity,
        params.dwell_ms, params.settle_eps, params.settle_vel_eps, params.cam_settle_eps
    );
    println!("S-6 MODEL state_machine=IDLE->ENGAGE->FOLLOW->RELEASE->IDLE anchor=cursor_grabbed_world_point camera=clamp(anchor-(cursor-vp_center)/zoom) spring=closed_form_2nd_order");

    let rates = [60.0f64, 120.0f64];
    let scripts = make_scripts();
    let mut all_pass = true;
    let mut max_rate_delta_ms = 0.0f64;

    for script in &scripts {
        let mut rate_engage: Vec<Vec<f64>> = Vec::new();
        for &rate in &rates {
            let m = run_script(&params, rate, script);
            let eval = evaluate_script(&m, script);
            print_script_result(rate, &m, script, &eval);
            if !eval.pass {
                all_pass = false;
            }
            let e: Vec<f64> = m
                .metrics
                .steps
                .iter()
                .filter_map(|s| s.settle_ms)
                .collect();
            if rate == 60.0 {
                rate_engage.push(e);
            } else if let Some(first) = rate_engage.first() {
                for (a, b) in first.iter().zip(e.iter()) {
                    max_rate_delta_ms = max_rate_delta_ms.max((a - b).abs());
                }
            }
        }
    }
    println!("S-6 RATE_CONSISTENCY_MAX_DELTA_MS={max_rate_delta_ms:.2} (60Hz vs 120Hz settle times)");

    // Parameter sweep on the deterministic step-response script.
    println!("S-6 SPRING_SWEEP script=step_response (click 1.0->1.5x at t=0.2s, reset at t=1.7s)");
    let candidates = [
        (6.0, 1.0),
        (8.0, 1.0),
        (10.0, 1.0),
        (12.0, 1.0),
        (10.0, 0.7),
        (10.0, 1.3),
    ];
    let step_script = step_response_script();
    let mut recommended_ok = false;
    for &(hz, zeta) in &candidates {
        let mut p = params.clone();
        p.zoom_hz = hz;
        p.zoom_zeta = zeta;
        p.cam_hz = hz;
        p.cam_zeta = zeta;
        for &rate in &rates {
            let m = run_script(&p, rate, &step_script);
            let eval = evaluate_script(&m, &step_script);
            let engage = m
                .metrics
                .steps
                .iter()
                .find(|s| s.kind == "click")
                .and_then(|s| s.settle_ms)
                .unwrap_or(f64::NAN);
            let over = m
                .metrics
                .steps
                .iter()
                .map(|s| s.overshoot_pct)
                .fold(0.0f64, f64::max);
            let rel = m.metrics.releases.first();
            let rel_settle = rel.and_then(|r| r.settle_ms).unwrap_or(f64::NAN);
            let rel_under = rel.map(|r| r.undershoot_pct).unwrap_or(f64::NAN);
            println!(
                "  SPRING rate_hz={} f_hz={:.1} zeta={:.2} engage_settle_ms={:.1} release_settle_ms={:.1} overshoot_pct={:.2} release_undershoot_pct={:.2} max_zoom={:.4} anchor_err_interior_px={:.4} edge_violations={} result={}",
                rate as i64, hz, zeta, engage, rel_settle, over, rel_under,
                m.metrics.max_zoom_raw, m.metrics.anchor_interior_max_px, m.metrics.edge_violations,
                if eval.pass { "PASS" } else { "FAIL" }
            );
            if (hz - params.zoom_hz).abs() < 1e-9 && (zeta - params.zoom_zeta).abs() < 1e-9 {
                recommended_ok = eval.pass;
            }
        }
    }

    // Dwell timing check (script 3): dwell_ms +- one tick.
    let dwell_script = &scripts[2];
    let m60 = run_script(&params, 60.0, dwell_script);
    let dwell_ok = m60
        .metrics
        .dwell_trigger_ms
        .map(|ms| (ms - params.dwell_ms).abs() <= 1000.0 / 60.0 + 0.5)
        .unwrap_or(false);
    println!(
        "S-6 DWELL_CHECK trigger_ms={} expected_ms={:.0} within_one_tick={}",
        m60.metrics
            .dwell_trigger_ms
            .map(|v| format!("{v:.1}"))
            .unwrap_or_else(|| "n/a".into()),
        params.dwell_ms,
        dwell_ok
    );

    // Edge-clamp check (script 2): must actually exercise clamp and recover.
    let m_edge = run_script(&params, 60.0, &scripts[1]);
    let edge_ok = m_edge.metrics.clamp_ticks > 0
        && m_edge.metrics.anchor_clamp_max_px > 10.0
        && m_edge.metrics.relock_after_clamp_ms.is_some()
        && m_edge.metrics.edge_violations == 0;
    println!(
        "S-6 EDGE_CLAMP_CHECK clamp_ticks={} clamp_anchor_err_max_px={:.2} relock_ms={} edge_violations={} ok={}",
        m_edge.metrics.clamp_ticks,
        m_edge.metrics.anchor_clamp_max_px,
        m_edge.metrics.relock_after_clamp_ms
            .map(|v| format!("{v:.1}"))
            .unwrap_or_else(|| "n/a".into()),
        m_edge.metrics.edge_violations,
        edge_ok
    );

    let pass = all_pass && recommended_ok && dwell_ok && edge_ok && max_rate_delta_ms <= 20.0;
    println!(
        "S-6 RECOMMENDED_SPRING zoom_hz={:.1} zoom_zeta={:.2} cam_hz={:.1} cam_zeta={:.2} (critically damped, no overshoot)",
        params.zoom_hz, params.zoom_zeta, params.cam_hz, params.cam_zeta
    );
    println!(
        "S-6 RESULT={}",
        if pass { "PASS" } else { "FAIL" }
    );
    if !pass {
        return Err(Box::new(std::io::Error::new(
            std::io::ErrorKind::Other,
            "S-6 acceptance failed",
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const DT60: f64 = 1.0 / 60.0;

    #[test]
    fn critically_damped_step_has_no_overshoot_and_settles_fast() {
        let mut s = Spring::new(0.0, 0.0);
        let mut max_x = 0.0f64;
        let mut settle = None;
        for k in 0..120 {
            let t = (k + 1) as f64 * DT60;
            s.step(0.5, 10.0, 1.0, DT60);
            max_x = max_x.max(s.x);
            if settle.is_none() && (s.x - 0.5).abs() <= 0.01 && s.v.abs() <= 0.1 {
                settle = Some(t * 1000.0);
            }
        }
        assert!(max_x <= 0.5 + 1e-12, "critically damped spring overshot: {max_x}");
        let settle = settle.expect("did not settle");
        assert!(settle <= 200.0, "settle too slow: {settle}ms");
    }

    #[test]
    fn underdamped_step_overshoots() {
        let mut s = Spring::new(0.0, 0.0);
        let mut max_x = 0.0f64;
        for _ in 0..120 {
            s.step(0.5, 10.0, 0.7, DT60);
            max_x = max_x.max(s.x);
        }
        assert!(max_x > 0.51, "expected underdamped overshoot, got {max_x}");
    }

    #[test]
    fn spring_is_frame_rate_independent() {
        let mut a = Spring::new(1.0, 0.0);
        let mut b = Spring::new(1.0, 0.0);
        for _ in 0..60 {
            a.step(1.5, 10.0, 1.0, 1.0 / 60.0);
        }
        for _ in 0..120 {
            b.step(1.5, 10.0, 1.0, 1.0 / 120.0);
        }
        assert!((a.x - b.x).abs() < 1e-3, "60Hz {:.6} vs 120Hz {:.6}", a.x, b.x);
    }

    #[test]
    fn cursor_anchor_is_exact_in_interior() {
        let params = ZoomParams::default();
        let mut m = ZoomMachine::new(params.clone(), Vec2::new(900.0, 500.0));
        m.click(0.0, Vec2::new(900.0, 500.0));
        for k in 1..=60 {
            let t = k as f64 * DT60;
            if k > 30 {
                m.pointer_move(t, Vec2::new(950.0, 530.0));
            }
            m.tick(t, DT60);
        }
        assert_eq!(m.state, ZoomState::Follow);
        assert!(m.metrics.anchor_interior_max_px < 1e-6);
        assert_eq!(m.metrics.edge_violations, 0);
        assert!((m.zoom - params.zoom_click).abs() < 1e-6);
    }

    #[test]
    fn edge_clamp_never_leaves_world_and_relocks() {
        let params = ZoomParams::default();
        let mut m = ZoomMachine::new(params.clone(), Vec2::new(768.0, 432.0));
        m.click(0.0, Vec2::new(768.0, 432.0));
        for k in 1..=60 {
            m.tick(k as f64 * DT60, DT60);
        }
        assert_eq!(m.state, ZoomState::Follow);
        let t1 = 1.0;
        m.pointer_move(t1, Vec2::new(1520.0, 850.0));
        m.tick(t1, DT60);
        assert_eq!(m.metrics.edge_violations, 0);
        assert!(m.metrics.anchor_clamp_max_px > 10.0);
        // Clamped camera must stay inside world bounds.
        let half_x = VIEW_W * 0.5 / m.zoom;
        let half_y = VIEW_H * 0.5 / m.zoom;
        assert!(m.cam.x - half_x >= -1e-6);
        assert!(m.cam.x + half_x <= WORLD_W + 1e-6);
        assert!(m.cam.y - half_y >= -1e-6);
        assert!(m.cam.y + half_y <= WORLD_H + 1e-6);
        // Move back to center; anchor re-locks.
        let t2 = 2.0;
        m.pointer_move(t2, Vec2::new(768.0, 432.0));
        m.tick(t2, DT60);
        m.tick(t2 + DT60, DT60);
        assert!(
            world_to_screen(m.anchor, m.cam, m.zoom).sub(m.cursor).len() < 0.5,
            "anchor did not relock"
        );
    }

    #[test]
    fn dwell_trigger_and_zoom_bounds() {
        let params = ZoomParams::default();
        let mut m = ZoomMachine::new(params.clone(), Vec2::new(500.0, 400.0));
        m.pointer_move(0.0, Vec2::new(500.0, 400.0));
        m.pointer_move(0.1, Vec2::new(800.0, 450.0));
        let mut k = 0;
        while m.state == ZoomState::Idle && k < 60 {
            k += 1;
            m.tick(k as f64 * DT60, DT60);
        }
        assert_eq!(m.state, ZoomState::Engage);
        let ms = m.metrics.dwell_trigger_ms.expect("dwell time recorded");
        assert!((ms - params.dwell_ms).abs() <= 1000.0 / 60.0 + 0.5, "dwell ms {ms}");
        assert!((m.zoom_target - params.zoom_dwell).abs() < 1e-9);

        // Manual zoom override is clamped to [1.0, 1.6].
        m.set_zoom(1.5, 9.0);
        assert!((m.zoom_target - ZOOM_MAX).abs() < 1e-9);
        m.set_zoom(1.6, 0.2);
        assert!((m.zoom_target - ZOOM_MIN).abs() < 1e-9);
        assert_eq!(m.state, ZoomState::Release);
    }

    #[test]
    fn sixty_and_one_twenty_hz_produce_same_state_sequence() {
        let params = ZoomParams::default();
        let script = step_response_script();
        let a = run_script(&params, 60.0, &script);
        let b = run_script(&params, 120.0, &script);
        assert_eq!(a.metrics.state_seq, b.metrics.state_seq);
        assert_eq!(a.metrics.state_seq, script.expected_states);
        let sa = a.metrics.steps[0].settle_ms.unwrap();
        let sb = b.metrics.steps[0].settle_ms.unwrap();
        assert!((sa - sb).abs() <= 1000.0 / 60.0 + 0.01);
    }
}

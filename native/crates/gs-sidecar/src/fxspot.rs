//! 聚光跟随器（批 5C C2）：把「光标 + 样式 + 形状」折成一块整屏压暗层的上屏节奏。
//!
//! **为什么单独一个模块**：`fxctl.rs` 已有环/波纹的建层与节拍（435 行），聚光的态
//! （层、显示器、顶点表缓存、上次上屏指纹）比环多一倍，塞进去直接顶破 500 行上限。
//! 绘制本身在 `gs-win::spotmask`（纯计算），上屏机械在 `gs-win::spotlayer`，这里只管
//! **什么时候提交、提交什么参数**。
//!
//! **节流口径**（owner 第七轮问答卡，`docs/04-进度记录.md` 批 5C 段）：
//! `UpdateLayeredWindow` 没有部分上传，改一个像素也要整幅重传，所以省成本只有两条路——
//! 1. **指纹未变就不提交**（[`SpotPainter::tick`] 的 `Unchanged`）：光标静止、样式未改、
//!    形状未换 ⇒ 一帧都不传。这是主要省法，静止时成本为零。
//! 2. 活动期由调用方按 [`crate::fxctl::SPOT_TICK`]（33ms）限到 ≤30fps，跟手够用
//!    （PRD 对聚光没写延迟上限，只有波纹要求 ≤50ms）。
//! 4K 整幅（8.3M 像素）实测留作真机项；不合格再走 D3D11 叠加层（需 owner 另定批次）。

use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use gs_win::HWND;

use gs_protocol::messages::ShapeSpec;
use gs_win::dpi::scale_from_dpi;
use gs_win::lens::{monitor_bounds, Bounds};
use gs_win::shapegeom::polygon;
use gs_win::spotlayer::SpotLayer;
use gs_win::spotmask::{MaskParams, SpotStyle};

use crate::fxctl::{FxShared, MAX_OPEN_RETRY, RETRY_BACKOFF};

/// 两次整幅上传的最小间隔。这是「活动期 ≤30fps」的**硬保证**：环开着时线程按 16ms 跑，
/// 聚光不能跟着每拍传（`UpdateLayeredWindow` 整幅上传，4K 一次就是几毫秒的纯拷贝）。
pub const SPOT_MIN_SUBMIT: Duration = Duration::from_millis(33);

/// 一拍的结局（调用方据此记帧计数与诊断）。
#[derive(Debug, PartialEq)]
pub enum SpotTick {
    /// 已整幅上屏，值 = 非零 alpha 像素数。
    Painted(u32),
    /// 与上一帧指纹一致，没提交（省掉一次整幅 ULW）。
    Unchanged,
    /// 画面确实变了，但距上次上传不足 `SPOT_MIN_SUBMIT`，本拍让行（指纹未落，下一拍重画）。
    Deferred,
    /// 本拍没画（取不到显示器、建层退避中、上屏失败），带原因。
    Skipped(String),
}

/// 决定「这一帧和上一帧看起来是否一样」的全部输入。
///
/// 刻意不含光标亚像素：层是整像素对齐的，`<1px` 的移动提交上去也是同一张图。
#[derive(Debug, Clone, Copy, PartialEq)]
struct Fingerprint {
    cursor: (i32, i32),
    monitor: Bounds,
    radius_phys: u32,
    feather_phys: u32,
    dim_alpha: u8,
    /// 形状代际：`shape.set{target:spotlight}` 每写一次 +1，用它决定是否重算顶点表。
    shape_gen: u64,
}

/// 聚光层的全部线程侧状态。只在特效线程内使用（与环层同一线程，串行无锁）。
#[derive(Default)]
pub struct SpotPainter {
    layer: Option<SpotLayer>,
    /// 上次上屏的指纹；层重建 / 换显示器 / 上屏失败都要清空它（强制下一拍重画）。
    last: Option<Fingerprint>,
    /// 顶点表缓存（**洞外接方的盒内坐标**，0..2r）。键 = 形状代际 + 半径。
    local: Vec<(f32, f32)>,
    /// 缓存键含 dpi：`polygon` 的圆角化按物理像素算，跨屏换缩放率时同一半径要给新顶点。
    local_key: Option<(u64, u32, u32)>,
    /// 盒内坐标 → 层内坐标的平移结果（每帧重算，点数 ≤128，成本可忽略）。
    abs: Vec<(f32, f32)>,
    fails: u32,
    /// 上次真正提交 ULW 的时刻（`Deferred` 的判据）。层重建后清空，让新层立刻有一帧。
    last_submit: Option<Instant>,
    /// 建层彻底失败时的 `request_gen`：等于当前代际就不再重试（同环层口径）。
    stalled_gen: Option<u64>,
    /// 下一次允许尝试建层的时刻（建层失败后的退避，同环层口径）。
    next_open: Option<Instant>,
    /// 上一次看到的显示器，用来判断要不要 `set_monitor`。
    monitor: Option<Bounds>,
    /// 形状换算时的降级说明（如「顶点不足 3 个，已回默认形状」），由特效线程取走记诊断。
    local_note: Option<String>,
    /// 上一次报出去的「本拍跳过原因」。同一句只在**变化时**报一次：跳过态每拍都成立
    /// （16–33ms 一次），逐拍写 `FxShared::last_error` 会把环层的真错误挤掉（OCR 批 5C C2）。
    last_skip: Option<String>,
    /// 聚光层刚「上屏」（新建，或从隐藏复活）＝调用方须把压暗插到高亮环之下，
    /// 否则后上屏的本层会站到带顶盖住环。待办查 [`Self::band_pending`]，落位用
    /// [`Self::place_below`]，成功后才进 [`Self::mark_placed`]。
    fresh: bool,
}

impl SpotPainter {
    /// 聚光层是否「已上屏但还没插到高亮环之下」。与 [`Self::mark_placed`] 配对使用。
    ///
    /// 刻意**不**做成「取走即清」：本拍可能还没有环层（只开聚光时属正常），或
    /// `SetWindowPos` 失败，清掉标记就等于把错误层序一直带到下次上屏（OCR 批 5C C2 中危 3）。
    /// 调用方（`fxloop.rs`）落位成功后才进 [`Self::mark_placed`]。
    pub fn band_pending(&self) -> bool {
        self.fresh
    }

    /// 压暗层当前是否在屏（建起来且没关掉）。供 `fxloop` 判 `fx.spot.shown` 边沿用
    /// （批 5C C2.5）：主进程只在**真的亮了**这一刻才需要重排自己的置顶带，判据不能是
    /// `req.spotlight`——建层失败或退避中那一层并不存在。也不能只看「窗口建起来了」：
    /// `SpotLayer::open` 成功但 `submit` 一直失败（`UpdateLayeredWindow` 被拒 / 无交互会话）
    /// 时屏幕上什么都没有，报一条上屏沿会让主进程白排一次、且永远等不到灭沿（OCR 批 5C C2.5 低危）。
    /// 故取 [`Self::is_up`]：层存在**且**至少提交成功过一次。
    pub fn is_live(&self) -> bool {
        self.is_up()
    }

    /// 落位成功，吃掉待办标记。
    pub fn mark_placed(&mut self) {
        self.fresh = false;
    }

    /// 把聚光层插到 `above`（高亮环）之下。层还没建起来时是空操作，标记留着下一拍再试。
    /// 口径见 `gs-win/src/spotlayer.rs` 模块头：`HWND_BOTTOM` 已被真机探针证伪（会把本层踢出
    /// 置顶带），带内次序只能用真实句柄做 insert-after。
    pub fn place_below(&mut self, above: HWND) -> bool {
        match self.layer.as_mut() {
            Some(l) => l.place_below(above),
            None => false,
        }
    }

    /// 取走并清空形状降级说明（一次读一条，避免同一句话每帧刷进 `last_error`）。
    pub fn take_note(&mut self) -> Option<String> {
        self.local_note.take()
    }

    /// 跳过原因是否该记进诊断（同一句只记一次；上屏成功后重置，再坏才再记）。
    /// 跳过态每拍都成立，逐拍写会把环层的真错误挤掉（OCR 批 5C C2 中危 5）。
    pub(crate) fn should_note_skip(&mut self, why: &str) -> bool {
        if self.last_skip.as_deref() == Some(why) {
            return false;
        }
        self.last_skip = Some(why.to_string());
        true
    }
    /// 一拍：跟随光标把洞摆到屏上。`dpi` 由调用方按光标所在显示器取（与环层同一次查询）。
    pub fn tick(
        &mut self,
        shared: &FxShared,
        style: &SpotStyle,
        cursor: (i32, i32),
        dpi: u32,
    ) -> SpotTick {
        let Some((_, mon)) = monitor_bounds(cursor) else {
            self.layer.take().map(SpotLayer::close);
            self.last = None;
            self.monitor = None;
            return SpotTick::Skipped("枚举不到光标所在显示器".into());
        };
        let (w, h) = ((mon[2] - mon[0]) as u32, (mon[3] - mon[1]) as u32);
        if w == 0 || h == 0 {
            return SpotTick::Skipped(format!("显示器尺寸非法（{w}×{h}）"));
        }

        // 建层：失败按 `RETRY_BACKOFF` 退避（与环层同口径，OCR 批 5C C2），且不影响环层
        // 那一侧——两层各自独立，坏一个另一个照画。没有退避时 5 次尝试会在 80–165ms 内
        // 烧完并把 `stalled_gen` 钉死，一次瞬时失败（切桌面 / 4K 全屏 DIB 短暂 OOM）
        // 就让聚光永久停摆，直到用户再动一次开关。
        if self.layer.is_none() {
            if self.next_open.is_some_and(|t| t > Instant::now()) {
                return SpotTick::Skipped("聚光建层退避中，稍后自动重试".into());
            }
            let gen = shared.request_gen.load(Ordering::SeqCst);
            if self.stalled_gen == Some(gen) {
                return SpotTick::Skipped("聚光建层已达重试上限，等待控制面重新下发".into());
            }
            match SpotLayer::open((mon[0], mon[1], w, h)) {
                Ok(l) => {
                    self.layer = Some(l);
                    self.fails = 0;
                    self.next_open = None;
                    self.stalled_gen = None;
                    self.last = None;
                    // 新层还没有任何像素上屏，限频位必须清零，否则首帧要白等 33ms。
                    self.last_submit = None;
                    self.monitor = Some(mon);
                    // 新建层落在置顶带顶部，环要被盖住——标记给调用方抬回去。
                    self.fresh = true;
                }
                Err(e) => {
                    self.fails += 1;
                    self.next_open = Some(Instant::now() + RETRY_BACKOFF);
                    if self.fails >= MAX_OPEN_RETRY {
                        self.stalled_gen = Some(gen);
                    }
                    return SpotTick::Skipped(format!(
                        "SpotLayer::open 失败（第 {} 次）：{e}",
                        self.fails
                    ));
                }
            }
        } else if self.monitor != Some(mon) {
            // 跨屏跟随：换显示器 = 换层尺寸，旧的「不提交」判断立刻作废。
            if let Some(l) = self.layer.as_mut() {
                if let Err(e) = l.set_monitor((mon[0], mon[1], w, h)) {
                    self.last = None;
                    self.last_submit = None;
                    return SpotTick::Skipped(format!("聚光层换显示器失败：{e}"));
                }
            }
            self.monitor = Some(mon);
            self.last = None;
            self.last_submit = None;
        }

        let scale = scale_from_dpi(dpi);
        let round = |v: f32| (v * scale).round().max(0.0) as u32;
        let radius_phys = round(style.radius_logical);
        let feather_phys = round(style.feather_logical);
        let dim_alpha = (style.dim.clamp(0.0, 1.0) * 255.0).round() as u8;
        // 代际没变就不碰那把锁，也不克隆顶点表（OCR 批 5C C2：这是 16–33ms 的热路径）。
        let shape_gen = shared.spot_shape_gen.load(Ordering::SeqCst);
        if self.local_key != Some((shape_gen, radius_phys, dpi)) {
            let (spec, gen_now) = shared.spot_shape();
            self.rebuild_local(spec.as_ref(), radius_phys, dpi);
            // 用加锁后读到的代际入键，避免「取代际 → 取形状」之间控制面又写了一次而漏更新。
            self.local_key = Some((gen_now, radius_phys, dpi));
        }

        let center = (cursor.0 - mon[0], cursor.1 - mon[1]);
        let fp = Fingerprint {
            cursor,
            monitor: mon,
            radius_phys,
            feather_phys,
            dim_alpha,
            shape_gen,
        };
        if self.last.as_ref() == Some(&fp) {
            return SpotTick::Unchanged;
        }
        // 限频：让行时**不能**写 `last`，否则下一拍会误判「没变」而把这一帧永远丢掉。
        if self
            .last_submit
            .is_some_and(|t| t.elapsed() < SPOT_MIN_SUBMIT)
        {
            return SpotTick::Deferred;
        }

        // 顶点表平移到层内坐标。外接方左上角 = 中心 - 半径。
        if self.local.is_empty() {
            self.abs.clear();
        } else {
            let ox = center.0 as f32 - radius_phys as f32;
            let oy = center.1 as f32 - radius_phys as f32;
            self.abs.clear();
            self.abs
                .extend(self.local.iter().map(|(x, y)| (ox + *x, oy + *y)));
        }

        let params = MaskParams {
            center: (center.0 as f32, center.1 as f32),
            radius_phys: radius_phys as f32,
            feather_phys: feather_phys as f32,
            dim_alpha,
            shape: if self.abs.is_empty() {
                None
            } else {
                Some(&self.abs)
            },
        };
        let Some(l) = self.layer.as_mut() else {
            return SpotTick::Skipped("聚光层不存在（本拍不该到这里）".into());
        };
        match l.paint(&params) {
            Ok(px) => {
                self.last = Some(fp);
                self.last_submit = Some(Instant::now());
                self.last_skip = None;
                // 从隐藏态复活（`hide` 过再上屏）同样会站到带顶，口径同新建。
                if l.take_fresh_show() {
                    self.fresh = true;
                }
                SpotTick::Painted(px)
            }
            Err(e) => {
                // 上屏失败：指纹作废，下一拍无条件重画（否则「没变」会让它永远停在坏帧上）。
                self.last = None;
                // 层自己攒的内部错误（Z 序调整失败等）一起带出，否则 `SpotLayer::last_error` 没人读。
                let extra = l.last_error().map(|s| format!("；{s}")).unwrap_or_default();
                SpotTick::Skipped(format!("聚光上屏失败：{e}{extra}"))
            }
        }
    }

    /// 收层并清掉全部缓存态（关总开关、线程退出都走这里）。
    pub fn close(&mut self) {
        if let Some(l) = self.layer.take() {
            l.close();
        }
        self.last = None;
        self.local.clear();
        self.local_key = None;
        self.abs.clear();
        self.monitor = None;
        self.fails = 0;
        self.last_submit = None;
        self.stalled_gen = None;
        self.last_skip = None;
        self.next_open = None;
        self.fresh = false;
    }

    pub fn is_up(&self) -> bool {
        self.layer.as_ref().is_some_and(|l| l.is_shown())
    }

    /// 重算盒内顶点表。`None` = 回落圆（清空顶点，交给 `spotmask` 的圆分支）。
    fn rebuild_local(&mut self, spec: Option<&ShapeSpec>, radius_phys: u32, dpi: u32) {
        self.local.clear();
        let Some(spec) = spec else { return };
        // polygon 吃的是外接方尺寸，不是半径：直径 = 2r。
        let side = (radius_phys as f32) * 2.0;
        let g = polygon(spec, side, side, dpi);
        if !g.notes.is_empty() {
            // 形状降级说明走特效线程的诊断通道，控制面能在下一次 health 里看到。
            self.local_note = Some(g.notes.join("；"));
        } else {
            self.local_note = None;
        }
        self.local = g.points;
    }
}

#[cfg(test)]
#[path = "fxspot_tests.rs"]
mod fxspot_tests;

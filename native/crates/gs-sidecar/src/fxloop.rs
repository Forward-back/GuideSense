//! 特效线程主循环（自 `fxctl.rs` 拆出，AGENTS.md 500 行上限）。
//!
//! 本文件只有**线程侧**：跟随光标、两层（环层 / 聚光层）的生命周期与上屏节奏、按下沿采样。
//! 控制面侧（请求槽、诊断、启停句柄）在 [`crate::fxctl`]，两边只经 `FxShared` 通信。
//! `fxctl.rs` 用 `pub use crate::fxloop::*;` 再导出，故既有路径 `crate::fxctl::run_fx_loop`
//! 与单测里的 `use super::*` 均不变。

use std::sync::atomic::Ordering;
use std::sync::Arc;

use gs_win::dpi::{monitor_dpi_at, scale_from_dpi};
use gs_win::fxlayer::{left_button_down, FxLayer};
use gs_win::fxpaint::{breath_offset_logical, PaintParams, RingFrame, Ripple, RippleSet};
use gs_win::lens::{acquire_cursor_hide, cursor_position, release_cursor_hide};

use gs_protocol::script::{ScriptState, ScriptStatus};

use crate::fxjs::{apply_frame, rejected_status, FxJs, JsEvent};

use crate::fxctl::{
    click_edge, needed_side, tick_pause, FxShared, IDLE_TICK, MAX_OPEN_RETRY, RETRY_BACKOFF,
};
use crate::fxspot::{SpotPainter, SpotTick};

/// `fx.spot.shown` 的代际计数器（批 5C C2.5）。**进程级**而非线程局部：`FxCtl`/`FxShared` 每
/// 连接新建、特效线程 panic 后由控制面重拉，局部计数会归 0，于是同一进程内出现两条 `true:1`，
/// 主进程按 `shown:gen` 去重就会把第二条真边沿丢掉（OCR 批 5C C2.5 中危 8）。进程重启仍会归 0，
/// 那一段由主进程 `resetSpotEdgeState()` 在上线时清去重键兜住（`src/main/src/state.ts`）。
static SPOT_GEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

pub(crate) fn next_spot_gen() -> u64 {
    SPOT_GEN.fetch_add(1, Ordering::Relaxed) + 1
}

/// 上一拍位置 → 交给脚本的运动量：`(dx, dy, speed)`，单位是**逻辑像素**与**逻辑像素/秒**。
///
/// 两条纪律（OCR 批 5C C3 收口轮）：
/// - `cursor_position()` 返回物理像素，而 `fxjs` 对脚本承诺的是逻辑像素（`fxjs.rs` 的注入说明），
///   故一律 `/ scale`。不除的话 150% 缩放下速度会整体放大 1.5×，同一份脚本在不同 DPI 上表现不同。
/// - 两拍间隔超过 [`STALE_GAP_MS`] 就判「位置作废、按静止」，而不是把 `dt` 夹小：夹小分母会让
///   空转档/建层退避期间攒下的整段位移除以一个看着合理的 `dt`，凭空造出上千像素/秒的假高速。
/// 无上一拍（首拍）或时间没往前走同样给 0。
pub(crate) fn motion_logical(
    prev: Option<(i32, i32)>,
    cur: (i32, i32),
    now_ms: u64,
    prev_ms: u64,
    scale: f32,
) -> (f32, f32, f32) {
    let Some(p) = prev else { return (0.0, 0.0, 0.0) };
    if now_ms <= prev_ms || now_ms - prev_ms > STALE_GAP_MS {
        return (0.0, 0.0, 0.0);
    }
    let dt = (now_ms - prev_ms) as f32;
    let scale = if scale > 0.0 { scale } else { 1.0 };
    let ddx = (cur.0 - p.0) as f32 / scale;
    let ddy = (cur.1 - p.1) as f32 / scale;
    (ddx, ddy, (ddx * ddx + ddy * ddy).sqrt() / dt * 1000.0)
}

/// 两拍之间超过这个间隔就当「上一拍的位置作废」：不给脚本 `dx/dy/speed`，按静止处理。
/// 空转档 `IDLE_TICK`（50ms）、建层退避 `RETRY_BACKOFF`（300ms）、以及一次 `sleep` 被系统拖长
/// 都会让 `dt` 远大于正常的 16–33ms。只把 `dt` **夹小**反而更糟：整段位移除以一个看着合理的
/// 分母，凭空造出上千像素/秒的假高速（500 物理像素 / 250ms ≈ 2000 px/s），脚本驱动的动画会
/// 在每次退避后跳一下（OCR 批 5C C3 收口轮）。取 250ms：明显大于任何正常帧间隔，
/// 又小于最坏情况的一次建层退避。
const STALE_GAP_MS: u64 = 250;

/// 边沿上报的状态：`reported` = 上次**成功送达**的态（`None` = 还没报过），`gen` = 最近一次
/// 上屏沿使用的代际（灭沿沿用同一个，控制面按 `shown:gen` 去重）。
#[derive(Default)]
pub(crate) struct SpotEdgeState {
    pub(crate) reported: Option<bool>,
    pub(crate) gen: u64,
}

/// 「隐藏系统光标」的 RAII 持有者：`Drop` 归还引用计数，线程 panic 也不会把
/// 用户的光标永久藏掉（`acquire_cursor_hide` 是进程级开关，漏还一次就没人恢复）。
pub(crate) struct CursorHold;

impl CursorHold {
    pub(crate) fn acquire() -> Option<Self> {
        acquire_cursor_hide().then_some(CursorHold)
    }
}

impl Drop for CursorHold {
    fn drop(&mut self) {
        release_cursor_hide();
    }
}

/// 特效线程主循环：读请求 → 跟随光标 → 画一帧 → 睡一拍。
///
/// 退出条件：`stop` 置位。退出前一定关层（层是 GDI + layered 窗资源）。
pub fn run_fx_loop(shared: &Arc<FxShared>) {
    let mut layer: Option<FxLayer> = None;
    let mut spot = SpotPainter::default();
    let mut ripples = RippleSet::default();
    let mut prev_down = false;
    // 建层连续失败计数。**刻意不给初值**：每次进入建层分支都会先归零（`:246`），
    // 写 `= 0` 反而是一条永不读取的赋值（编译器 dead initialization 警告）。
    let mut open_fails: u32;
    // 建层彻底失败时记下的 `request_gen`：等于当前代际就不再重试，等新参数出现。
    let mut stalled_gen: Option<u64> = None;
    // 持有态用 RAII（见 `CursorHold`），退出/panic 都由 Drop 归还。
    let mut holding_cursor: Option<CursorHold> = None;
    // 环层是否已经交过「白卷」（画了一帧全透明把上一帧的环擦掉）。空拍不再重复上传，
    // 见主循环 `ring_blanked` 的注释。
    let mut ring_blanked = true;
    // 压暗层带内落位失败的诊断是否已经报过（同一句话每 16–33ms 刷会把别的真错误挤掉，
    // 见 `fxspot::SpotPainter::should_note_skip` 的同款口径）。落位成功时重置。
    let mut band_fail_noted = false;
    // 压暗层「亮了/灭了」的上报状态（批 5C C2.5，`fx.spot.shown`）。代际走进程级
    // [`SPOT_GEN`]，本结构只记「上次送达到哪了」——写失败的边沿会留在 `reported: None` 上，
    // 下一拍重试。
    let mut spot_edge = SpotEdgeState::default();
    // 用户特效脚本（批 5C C3）：QuickJS 引擎**只活在本线程**（`Ctx` 带 `'js` 生命周期、非
    // `Send`，见 `fxjs.rs` 模块头），控制面只经 `FxShared::script` 投递文本，这里按代际取用。
    let mut js: Option<FxJs> = None;
    // 已消费的**内部投递计数** `script_seq`；`None` = 还没收过脚本。判「有没有换脚本」不能拿
    // 线上 `ScriptSet.gen` 当哨兵：它在协议里是任意 `u64`（`gs-protocol/src/script.rs:29`），
    // `script.set{gen:0}` 合法，于是 `0` 既表示「从没下发过」又可能是「下发了正文但 gen 恰为 0」，
    // 那次装载会被永久漏掉、一条状态也不回（OCR 批 5C C3 收口轮）。计数由 `set_script` 与槽同处
    // 自增，「换脚本必然换计数」；线上 `gen` 只用于回指「哪一次保存」（`script.status.gen`）。
    let mut js_seq_seen: Option<u64> = None;
    // 上次**成功送达**的脚本状态 + 待办的一条（边沿口径同 `spot_edge`，见 [`flush_script`]）。
    let mut script_last: Option<ScriptStatus> = None;
    let mut script_pending: Option<ScriptStatus> = None;
    // 脚本入参的运动量：上一拍的光标位置与时刻（`now_ms` 基准是 `t0`）。
    let mut prev_pos: Option<(i32, i32)> = None;
    let mut prev_ms: u64 = 0;
    let t0 = std::time::Instant::now();

    while !shared.stop.load(Ordering::SeqCst) {
        let mut req = shared.request();
        // 脚本变更检查排在可见性判断**之前**：只发脚本、没开任何特效时线程在空转档，
        // 但装载与状态回传仍要发生，否则设置页永远等不到结果（批 5C C3）。
        // 计数先过原子门：没变就不锁槽、不 clone 正文（上限 256KiB，本循环 16–33ms 一圈，
        // 每圈 clone 一次是纯浪费 ~15MB/s）。
        let seq = shared.script_seq.load(Ordering::SeqCst);
        if Some(seq) != js_seq_seen {
            js_seq_seen = Some(seq);
            // 正文与代际必须从**同一把锁**里一起读（`set_script` 就是同锁写的）：锁外读原子、
            // 锁内读正文会拿到「新正文 + 旧代际」，按旧代际装载并回报后 `js_seq_seen` 又停在旧值，
            // 下一拍重复装载同一份脚本（多建一次 Runtime、再发一条错代际的状态）（OCR 收口轮）。
            let (src, gen) = shared.script();
            match src {
                None => {
                    // 「恢复内置」：丢引擎 + 清边沿记忆。协议只有 Running/Rejected/Disabled
                    // 三态（`gs-protocol/src/script.rs:35-42`），回内置这件事由设置页自述。
                    js = None;
                    script_last = None;
                    script_pending = None;
                }
                Some(source) => {
                    // 每次装载建**新沙箱**，不复用旧 `Context`：顶层 `let/const/class` 记在
                    // 全局词法环境里，复用会让用户第二次保存同一份脚本时撞 `SyntaxError`
                    // （重复声明），报错跟他的改动毫无关系；旧脚本的全局也会漏给新脚本
                    // （OCR 批 5C C3 中危）。实测新建 Runtime+Context 约 0.1–0.26ms
                    // （`spikes/c3-jsbench/README.md`），相对 50ms 装载预算可忽略。
                    let st = match FxJs::new() {
                        Err(reason) => rejected_status(gen, reason),
                        Ok(mut engine) => {
                            let st = match engine.load(gen, &source) {
                                JsEvent::Loaded => engine.status(ScriptState::Running, None),
                                JsEvent::Failed(state, reason) => engine.status(state, Some(reason)),
                                // 装载路径产不出这两态；真出现按「装载失败」处理，不留未知态在手上。
                                JsEvent::TimedOut => engine
                                    .status(ScriptState::Rejected, Some("装载被中断".to_string())),
                                JsEvent::Applied(_) => engine.status(
                                    ScriptState::Rejected,
                                    Some("装载返回了意外结果".to_string()),
                                ),
                            };
                            // 装载失败不留引擎（`active()` 为假 → 特效走内置样式）。
                            js = engine.active().then_some(engine);
                            st
                        }
                    };
                    queue_script(&mut script_last, &mut script_pending, st);
                }
            }
        }
        let cursor = cursor_position();
        if !req.visible() || cursor.is_none() {
            if cursor.is_none() && req.visible() {
                // 极少见（会话被断开时系统光标取不到）：留一条诊断，别静默变透明。
                shared.note_error("GetCursorPos 失败，特效暂停跟随");
            }
            if let Some(l) = layer.take() {
                l.close();
            }
            spot.close();
            report_spot_edge(shared, &spot, &mut spot_edge);
            flush_script(shared, &mut script_last, &mut script_pending);
            holding_cursor.take();
            ripples.clear();
            prev_down = false;
            shared.note_hidden();
            std::thread::sleep(IDLE_TICK);
            continue;
        }
        let c = cursor.expect("刚判过非 None");
        let now_ms = t0.elapsed().as_millis() as u64;
        let dpi = monitor_dpi_at(c.0, c.1);
        let scale = scale_from_dpi(dpi);
        // 脚本求值（C3-b 的接线点）：排在算层边长之前，因为它可能改环的内径/环宽——
        // `needed_side` 要用**改过之后**的样式，否则脚本画大圈会被层裁掉一半。
        // 运动量的单位与隔拍口径见 [`motion_logical`]（OCR 批 5C C3 收口轮）。
        if let Some(engine) = js.as_mut() {
            if engine.active() {
                let (dx, dy, speed) = motion_logical(prev_pos, c, now_ms, prev_ms, scale);
                let click = if left_button_down() { 1.0 } else { 0.0 };
                match engine.tick(now_ms as f64, dx, dy, speed, click) {
                    JsEvent::Applied(frame) => req.style = apply_frame(req.style, &frame),
                    // 单次超时不打断画面：本拍沿用上一拍样式（`req.style` 未被覆盖），
                    // 停用要等连 3 拍（`fxjs.rs:TIMEOUT_TRIP_COUNT`）。
                    JsEvent::TimedOut | JsEvent::Loaded => {}
                    JsEvent::Failed(state, reason) => {
                        let st = engine.status(state, Some(reason));
                        // 停用/失败后引擎不再 active，本拍起不再求值；待办由循环末尾统一上行。
                        queue_script(&mut script_last, &mut script_pending, st);
                    }
                }
            }
        }
        prev_pos = Some(c);
        prev_ms = now_ms;
        let side = (needed_side(&req) * scale).round().max(1.0) as u32;

        // 建层 / 改尺寸：层已经存在时走 resize（保留窗口与类，只换 DIB）。
        // 失败时**只让环这一侧不出画**，绝不跳过整拍（OCR 批 5C C2 中危 2）——原实现三处
        // `continue` 会连聚光一起丢掉，而两层各自独立、坏一个另一个照画（`fxspot.rs` 的
        // 注释就是按这个口径写的）。
        // 顺序仍关键：光标隐藏必须排在建层**之后**（OCR 批 5B 高危 2）——先藏再建层的话，
        // 建层失败会留下「系统光标被藏、屏幕上又什么都没画」的状态，比不画特效严重得多。
        // 环层只在真需要时存在：只勾聚光却开一块透明层，等于白送一次整幅上传。
        let want_ring = req.ring || req.ripple;
        let mut ring_ready = false;
        if !want_ring {
            if let Some(l) = layer.take() {
                l.close();
            }
        } else if layer.is_none() {
            let gen = shared.request_gen.load(Ordering::SeqCst);
            if stalled_gen == Some(gen) {
                // 已达上限且控制面没再下发参数：安静地等，不再刷建层尝试。
                ring_ready = false;
            } else {
                open_fails = 0;
                stalled_gen = None;
                match FxLayer::open(side) {
                    Ok(l) => {
                        layer = Some(l);
                        shared.clear_error();
                        ring_ready = true;
                        // 新层是空位图，上一拍的「已交白卷」状态对它不成立。
                        ring_blanked = false;
                    }
                    Err(e) => {
                        open_fails += 1;
                        shared.note_error(format!("FxLayer::open 失败（第 {open_fails} 次）：{e}"));
                        if open_fails >= MAX_OPEN_RETRY {
                            stalled_gen = Some(gen);
                            eprintln!(
                                "[fx] 连续 {MAX_OPEN_RETRY} 次建层失败，暂停重试（再发一次 fx.set 可恢复）"
                            );
                        }
                        std::thread::sleep(RETRY_BACKOFF);
                    }
                }
            }
        } else if let Some(l) = layer.as_mut() {
            ring_ready = true;
            if l.side() != side {
                if let Err(e) = l.resize(side) {
                    shared.note_error(format!("特效层改尺寸失败：{e}"));
                    ring_ready = false;
                    // `resize` 失败会把 DIB 清空（见 `fxlayer::resize`），下一拍必须重画。
                    ring_blanked = false;
                    std::thread::sleep(RETRY_BACKOFF);
                }
            }
        }

        // 光标隐藏位：**只有环真的能上屏时**才动全局 Mag 开关（OCR 批 5C C2 中危 9）。
        // 聚光不能替代这个条件——洞只挪亮区、不画光标，「只开聚光 + 开隐藏光标」若照藏光标，
        // 屏幕上就只剩压暗遮罩而找不到指针，正是批 5B 高危 2 点名的形态。
        // 且只在需要时持有一份引用，翻转时才动计数（热路径不刷 Mag API）。
        let want_hide = req.hide_system_cursor && want_ring && ring_ready && layer.is_some();
        if want_hide && holding_cursor.is_none() {
            holding_cursor = CursorHold::acquire();
            if holding_cursor.is_none() {
                shared.note_error("MagShowSystemCursor(false) 失败，系统光标仍在（特效照画）");
            }
        } else if !want_hide && holding_cursor.is_some() {
            holding_cursor.take();
        }

        let down = left_button_down();
        if click_edge(prev_down, down, req.ripple) {
            ripples.spawn(Ripple {
                x_phys: c.0,
                y_phys: c.1,
                born_ms: now_ms,
            });
        }
        prev_down = down;

        let live = ripples.advance(now_ms, &req.ripple_style, c);
        let params = PaintParams {
            ring: req.ring.then(|| RingFrame {
                style: req.style,
                breath_logical: breath_offset_logical(now_ms),
                phase: 0.0,
            }),
            ripples: &live,
            scale,
        };
        // 空拍只交一次白卷：`params` 既无环又无波纹时画面全透明，继续每拍 `paint_at`
        // 就是白送一次 ULW 并把空帧计进 `health.frames`（OCR 批 5C C2 性能/口径条）。
        // 但关环后**必须有一帧**把它擦干净，否则上一帧的环冻在屏上，故用 `ring_blanked`
        // 记住「已经交过白卷」，建层/改尺寸/上屏失败时重置。
        let ring_has_content = params.ring.is_some() || !live.is_empty();
        if let Some(l) = layer.as_mut() {
            if ring_has_content || !ring_blanked {
                match l.paint_at(c, &params) {
                    Ok(px) => {
                        shared.note_frame(px);
                        ring_blanked = !ring_has_content;
                    }
                    Err(e) => {
                        // 上屏失败：位图内容与屏幕上不一定一致，白卷状态不成立，下一拍重画。
                        ring_blanked = false;
                        shared.note_error(format!("UpdateLayeredWindow 失败：{e}"));
                        shared.note_hidden();
                    }
                }
            }
        }

        // 聚光层：整幅压暗 + 挖洞，与环层各自独立成败（一层坏了另一层照画）。
        if req.spotlight {
            match spot.tick(shared, &req.spot, c, dpi) {
                SpotTick::Painted(px) => shared.note_frame(px),
                // 未变不提交（静止时成本就是一条 `cursor_position()`）；限频让行同理，
                // 两者都不记帧，控制面看到的 `frames` 才是真实上屏次数。
                SpotTick::Unchanged | SpotTick::Deferred => {}
                // 同一句话只记一次（OCR 批 5C C2 中危 5）：跳过态每拍成立，逐拍写
                // `last_error` 会把环层的真错误挤掉，还每拍分配一个 String。
                SpotTick::Skipped(why) => {
                    if spot.should_note_skip(&why) {
                        shared.note_error(why);
                    }
                }
            }
            if let Some(note) = spot.take_note() {
                shared.note_error(note);
            }
            // 带内层序：压暗层上屏就落在置顶带顶部，会盖住高亮环。这里在**同一线程**拿环的
            // 句柄把压暗插到环之下——不能用 `HWND_BOTTOM`，真机探针实测那会清掉本层的
            // `WS_EX_TOPMOST`（见 `gs-win/src/spotlayer.rs` 模块头）。标注层与工具条是 Electron
            // 的窗，由主进程侧重assert（`src/main/src/state.ts` 聚光段）。
            // 标记只在**落位成功**后进 `mark_placed`：本拍还没有环层（只开聚光时正常）
            // 或 `place_below` 失败，都把待办留到下一拍，否则「压暗盖住环」会永久停在
            // 错误层序上（原实现取走即清，OCR 批 5C C2 中危 3）。
            if spot.band_pending() {
                if let Some(l) = layer.as_ref() {
                    if spot.place_below(l.hwnd()) {
                        spot.mark_placed();
                        band_fail_noted = false;
                    } else if !band_fail_noted {
                        shared.note_error("聚光层插到高亮环之下失败（层序观感问题，特效照画）");
                        band_fail_noted = true;
                    }
                }
            }
        } else {
            spot.close();
            band_fail_noted = false;
        }
        // 边沿上报（灭→亮 / 亮→灭 各一条，静止时每拍只是比一个 bool）。放在两层处理完
        // 之后：此刻 `spot` 的层状态才是本拍结束时的真相（建层、退避、关闭都发生在上头）。
        report_spot_edge(shared, &spot, &mut spot_edge);
        flush_script(shared, &mut script_last, &mut script_pending);
        // 环层这一拍不可用且没有聚光要画时退回 IDLE_TICK，别按帧率空转重试建层。
        let pace = if ring_ready || req.spotlight {
            tick_pause(&req, live.len())
        } else {
            IDLE_TICK
        };
        std::thread::sleep(pace);
    }

    if let Some(l) = layer.take() {
        l.close();
    }
    spot.close();
    // 线程退出前把灭沿送出去，否则控制面会一直以为压暗层还在屏上（置顶带一直重排）。
    report_spot_edge(shared, &spot, &mut spot_edge);
    flush_script(shared, &mut script_last, &mut script_pending);
    holding_cursor.take();
    shared.note_hidden();
}

/// 判据：给定上次报出去的态与当前是否在屏，返回该报的边沿（`None` = 本拍不发）。
/// 纯函数、抽出来只为可测——`SpotPainter` 的层状态要真窗口才能变，单测里造不出「刚亮起来」。
/// 代际不在这里算：上屏沿取 [`next_spot_gen()`]，下屏沿沿用最后一次上屏的代际（控制面按
/// `shown:gen` 去重，同一对重复到达才会被丢掉）。
/// 口径：`None`（还没报过）+ 灭 → 不发；灭→亮 → 报 `true`；亮→灭 → 报 `false`。
pub(crate) fn spot_edge_action(prev: Option<bool>, now: bool) -> Option<bool> {
    match prev {
        Some(p) if p == now => None,
        // 首拍就没亮：不发灭沿（控制面的初始态本来就是灭的，发一条只会让它白撤一次待办）。
        None if !now => None,
        Some(true) => Some(false),
        Some(false) | None => Some(true),
    }
}

/// 登记一条脚本状态待办（`script.status`）。与 [`flush_script`] 配对：产出点只入队，
/// 上行由循环末尾统一做。同一状态连续重复（已送达或已在待办里）不再入队——
/// 特效线程 16–33ms 一拍，逐拍发等于刷控制队列。
fn queue_script(
    last: &mut Option<ScriptStatus>,
    pending: &mut Option<ScriptStatus>,
    st: ScriptStatus,
) {
    if pending.as_ref() == Some(&st) || last.as_ref() == Some(&st) {
        return;
    }
    *pending = Some(st);
}

/// 把待办状态送出去：**只有真写进上行队列**才推进 `last` 并清待办。
///
/// 早先的 `push_script` 在事件点直接写，写失败（泵队列满 2048 条、泵已死、管道还没接上）
/// 就没人再试——装载分支早已走过（`gen == js_gen_seen`）、`Disabled` 后 `active()` 为假，
/// 事件点再也不会出现，设置页会永远等在那儿（OCR 批 5C C3 中危）。口径同 [`report_spot_edge`]。
fn flush_script(
    shared: &FxShared,
    last: &mut Option<ScriptStatus>,
    pending: &mut Option<ScriptStatus>,
) {
    let Some(st) = pending.clone() else { return };
    if shared.report_script_status(&st) {
        *last = Some(st);
        pending.take();
    }
}

pub(crate) fn report_spot_edge(shared: &FxShared, spot: &SpotPainter, st: &mut SpotEdgeState) {
    let Some(shown) = spot_edge_action(st.reported, spot.is_live()) else {
        return; // 一致就不发：特效线程 16–33ms 一拍，逐拍发等于每秒 30 条控制帧
    };
    let gen = if shown {
        st.gen = next_spot_gen();
        st.gen
    } else {
        st.gen
    };
    // 只有真写进上行队列才算送达：`write_bytes` 会因泵队列满（2048 条）或泵已死而失败，
    // 那时保留边沿、下一拍重试（OCR 批 5C C2.5 中危 3）。
    if shared.report_spot_shown(shown, gen) {
        st.reported = Some(shown);
    }
}

#[cfg(test)]
#[path = "fxloop_tests.rs"]
mod tests;

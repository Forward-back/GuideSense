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
    let t0 = std::time::Instant::now();

    while !shared.stop.load(Ordering::SeqCst) {
        let req = shared.request();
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

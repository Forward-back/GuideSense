//! WP4 任务 1：`gs_win::pipe` 库层泵压力测试（进程内起真管道，不起 sidecar 进程）。
//!
//! 与同目录 `pipe_ipc.rs`（M1 的进程级集成：spawn sidecar exe + 握手/心跳/重连/RTT）
//! 互补：这里直接驱动 `PipeServer`/`Pump`/`PumpWriter`/`RingReader`，为的是能把
//! 「分片写 / 管道缓冲写满 / 写进行中关闭」这三类形态捏在手里，并保证
//! **任何一条失败都是 25s 内 fail，绝不把整个 test target 挂死**（所有可能阻塞的
//! 读、写、shutdown 都放进线程并用 `recv_timeout` 收口）。
//!
//! 门槛来源（docs/PROGRESS.md M1 收口 + docs/ROADMAP.md P1 + ADR-0007 决策 4）：
//! - 单次 IO 完成包 ≤ 64KiB（`gs_protocol::consts::MAX_IO_CHUNK`）；
//! - 帧稳定段 ≤ 20ms/帧；RTT p95 ≤ 5ms（这两项在 `perf_baseline.rs`）。
//!
//! 结果留痕：设环境变量 `GS_PERF_JSON=1` 才写 `results/perf/pump-*.json`
//! （schema 见 `common/wp4.rs::write_report`：`{name, ts, host, samples, thresholds, pass}`）。
//!
//! solo 命令：
//! ```text
//! cargo test --manifest-path native/Cargo.toml -p gs-sidecar --test pump_stress
//! cargo test --manifest-path native/Cargo.toml -p gs-sidecar --test pump_stress -- --nocapture pump_write_4kib_shards
//! # 复现用（默认跳过）：
//! cargo test --manifest-path native/Cargo.toml -p gs-sidecar --test pump_stress -- --ignored --nocapture repro_pump_push_stall
//! ```
//!
//! ## 这条文件钉住的历史缺陷（2026-12-29 由 gs-win 侧修复，本包是发现方）
//! 修复前三条里两条必红，形态是：服务端把数据灌满管道输出缓冲（128KiB）之后，泵线程
//! 仍存活（写探针返回 `Ok(n)`）但**不再推进**，对端 25s 内收不到后续字节，队列里
//! 剩余条目只能靠对向流量偶尔冲出一条。静态推断落在
//! `native/crates/gs-win/src/pipe.rs` 的等待分支（旧 `:843` 同步完成不 `continue`、
//! 旧 `:862` 因永不完成的 64KiB 挂起读而取 `INFINITE`、旧 `:701` 的 `wake` 是
//! auto-reset 使突发 `SetEvent` 合并成一次唤醒）。
//! 修复后 `wake` 改 manual-reset（现 `native/crates/gs-win/src/pipe.rs:704`）+ 按
//! 「先复位、再清队」消费；本包三条 + `repro_pump_push_stall`（已取消 `#[ignore]`，
//! 作为停摆回归位常驻）全绿：6MiB 分片帧 ~2400 片跨过 2048 条队列水位（`would_block`
//! 真实发生）后按帧边界重组一致、256KiB 灌满缓冲后 49ms 全部到达、写进行中
//! `shutdown()` 1ms 返回且写线程以 "pump closed" 退出。

#[path = "common/wp4.rs"]
mod wp4;

use std::io::{Read, Write};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use gs_protocol::codec::{read_frame, Frame, FrameError};
use gs_protocol::MsgKind;
use gs_win::pipe::{PipeConn, Pump};
use wp4::{fill_pattern, fnv1a, maybe_write_report, shard_write, start_pair, Rng, WriteStats};

/// 慢消费者 + 共享进度计数器：`read_frame` 只在整帧完成时返回，泵停摆时主线程
/// 需要知道「已经到了多少字节」才能区分「完全没动」与「动了一半卡住」。
struct Counted<'a> {
    inner: &'a mut PipeConn,
    chunk: usize,
    pause: Duration,
    bytes: Arc<AtomicUsize>,
    reads: Arc<AtomicUsize>,
}

impl Read for Counted<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = buf.len().min(self.chunk);
        let got = self.inner.read(&mut buf[..n])?;
        self.bytes.fetch_add(got, Ordering::Relaxed);
        self.reads.fetch_add(1, Ordering::Relaxed);
        if !self.pause.is_zero() {
            thread::sleep(self.pause);
        }
        Ok(got)
    }
}

// ---------------------------------------------------------------------------
// 1. 分片写一整帧，读侧按帧边界重组
// ---------------------------------------------------------------------------

/// 一帧 **6MiB** 载荷（上限 8MiB 以内），按随机 1–4KiB 分 ~2400 次 `write` 过
/// `PumpWriter`；读侧线程**先静默 250ms**（让写侧把泵的输出队列填满）再慢消费
/// （每次 ≤16KiB、睡 1ms）。最终必须按帧边界重组出完整且逐字节一致的帧。
///
/// 为什么是 6MiB：泵的输出队列按**条目数**限流（`PUMP_MAX_QUEUE = 2048` 条），
/// 平均 ~2.5KiB 的分片要跨过这条水位需要 >5MiB 的在途数据。512KiB（205 片）
/// 全部落在队列容量内、`would_block` 恒为 0，钉不住背压路径——那才是本包要的
/// 「分片填满缓冲触发阻塞写再继续」。
///
/// 判据：帧 kind/seq/长度/内容逐字节一致；单次完成包 ≤64KiB（这里 ≤4KiB）；
/// `would_block ≥ 1`（队列水位必须被真实打到）；写侧入队总时长 ≤8s（有界退避恢复，
/// 不是死锁）；整帧重组 ≤20s。
#[test]
fn pump_write_4kib_shards() {
    const PAYLOAD: usize = 6 * 1024 * 1024;
    const READER_IDLE: Duration = Duration::from_millis(250);
    let h = start_pair("shards", 0x51);
    let mut pump = h.pump;
    let mut client = h.client;

    let mut data = vec![0u8; PAYLOAD];
    fill_pattern(&mut data, 0xC0FFEE);
    let want_hash = fnv1a(&data);
    let payload_len = data.len();

    // 读侧线程先起来但故意静默 READER_IDLE，再慢消费；写侧在主线程分片入队。
    // 顺序很关键：若等写侧入队完成再起读线程，超过队列容量的载荷会把写侧永久
    // 钉在 WouldBlock 退避里（那测的是死锁，不是背压恢复）。
    let (atx, arx): (
        mpsc::Sender<(Result<Frame, FrameError>, PipeConn)>,
        mpsc::Receiver<(Result<Frame, FrameError>, PipeConn)>,
    ) = mpsc::channel();
    let pbytes = Arc::new(AtomicUsize::new(0));
    let preads = Arc::new(AtomicUsize::new(0));
    let (cb, cr) = (Arc::clone(&pbytes), Arc::clone(&preads));
    let t_read = Instant::now();
    thread::spawn(move || {
        thread::sleep(READER_IDLE);
        let mut counted = Counted {
            inner: &mut client,
            chunk: 16 * 1024,
            pause: Duration::from_millis(1),
            bytes: cb,
            reads: cr,
        };
        let res = read_frame(&mut counted);
        drop(counted);
        let _ = atx.send((res, client));
    });

    // 写侧：6MiB 拆成 1–4KiB 分片入队，队列满时按 1ms 退避重试，直到读侧消费跟上。
    let mut rng = Rng::new(0x5EED_1234);
    let wstats: WriteStats = {
        let mut w = pump.writer();
        // PumpWriter: impl Write，队列满返回 WouldBlock（由 shard_write 退避重试）
        shard_write(
            &mut w,
            MsgKind::ViewFrame,
            0x1001,
            &data,
            &mut rng,
            1024,
            4096,
        )
    };
    eprintln!(
        "[shards] A 入队完成 shards={} bytes={} max_chunk={} min_chunk={} would_block={} slow={} ms={}",
        wstats.shards,
        wstats.bytes,
        wstats.max_chunk,
        wstats.min_chunk,
        wstats.would_block,
        wstats.blocked_writes,
        wstats.elapsed_ms
    );
    assert_eq!(wstats.bytes, payload_len, "统计字节数");
    assert!(
        wstats.shards > 2048,
        "分片数应跨过泵的 2048 条队列水位才谈得上背压，实际 {}",
        wstats.shards
    );
    assert!(
        wstats.max_chunk <= 4096,
        "分片上限被突破: {}",
        wstats.max_chunk
    );
    assert!(wstats.min_chunk >= 1, "出现 0 字节分片");
    // 单次 IO 完成包门槛（ADR/PROGRESS：≤64KiB）
    assert!(
        wstats.max_chunk <= 64 * 1024,
        "单次完成包 {}B 超过 64KiB 门槛",
        wstats.max_chunk
    );
    // 队列水位必须被真实打到（512KiB 版本 would_block 恒 0，等于没测背压）
    assert!(
        wstats.would_block >= 1,
        "6MiB/1–4KiB 分片未触发 PumpWriter 队列退避（would_block={}），\
         说明泵的输出队列未按条目数限流，本包补强失效",
        wstats.would_block
    );
    // 背压不是死锁：入队必须在有界时间内靠读侧消费恢复
    assert!(
        wstats.elapsed_ms <= 8000,
        "入队退避恢复超过 8s 预算: {}ms",
        wstats.elapsed_ms
    );
    let (res, client) = match arx.recv_timeout(Duration::from_secs(25)) {
        Ok(v) => v,
        Err(e) => {
            // 存活性探针：泵已退出会报 BrokenPipe("pump closed")；仍 Ok 则是「活着但不推进」
            let probe = match pump.writer().write(&[0u8; 8]) {
                Ok(n) => format!("Ok({n}) 泵线程存活、队列未满，但不推进"),
                Err(err) => format!("Err({err}) 泵线程已退出/连接已关闭"),
            };
            panic!(
                "[shards] A 段 25s 未收到完整帧（recv: {e:?}）；读侧已收 {}B / {} 次读；写探针 → {probe}。\
                 泵停摆历史缺陷见本文件顶部说明",
                pbytes.load(Ordering::Relaxed),
                preads.load(Ordering::Relaxed)
            );
        }
    };
    let read_ms = t_read.elapsed().as_millis();
    let rbytes = pbytes.load(Ordering::Relaxed);
    let rreads = preads.load(Ordering::Relaxed);
    let f = res.expect("A 段 read_frame 失败");
    assert_eq!(f.kind, MsgKind::ViewFrame.code(), "A 段帧种类");
    assert_eq!(f.seq, 0x1001, "A 段 seq（分片必须按帧边界重组）");
    assert_eq!(f.payload.len(), payload_len, "A 段载荷长度");
    assert_eq!(
        fnv1a(&f.payload),
        want_hash,
        "A 段载荷内容不一致（错位/重复/丢失）"
    );
    eprintln!("[shards] A 段整帧重组成功 reads={rreads} bytes={rbytes} ms={read_ms}");

    // B 段：紧接着再发一小帧（32KiB，1KiB 分片），复用同一连接与同一读句柄，
    // 证明「大帧之后泵仍可正常推进」（这是泵修复后的回归位）。
    let mut small = vec![0u8; 32 * 1024];
    fill_pattern(&mut small, 0xBEEF_0001);
    let want2 = fnv1a(&small);
    let w2 = {
        let mut w = pump.writer();
        let mut r2 = Rng::new(0x99);
        shard_write(
            &mut w,
            MsgKind::ViewFrame,
            0x1002,
            &small,
            &mut r2,
            512,
            1024,
        )
    };
    let (btx, brx) = mpsc::channel();
    thread::spawn(move || {
        let t = Instant::now();
        let mut c = client;
        let res = read_frame(&mut c);
        let _ = btx.send((res, t.elapsed().as_millis()));
    });
    let (res2, b_ms) = brx
        .recv_timeout(Duration::from_secs(10))
        .expect("B 段 10s 内未收到帧（泵在大帧后未恢复推进）");
    let f2 = res2.expect("B 段 read_frame 失败");
    assert_eq!(f2.seq, 0x1002, "B 段 seq");
    assert_eq!(fnv1a(&f2.payload), want2, "B 段载荷不一致");
    eprintln!("[shards] B 段成功 shards={} ms={b_ms}", w2.shards);

    pump.shutdown();

    let samples = serde_json::json!({
        "payload_bytes": payload_len,
        "write_shards": wstats.shards,
        "max_io_chunk_bytes": wstats.max_chunk,
        "min_io_chunk_bytes": wstats.min_chunk,
        "would_block": wstats.would_block,
        "slow_writes_over_1ms": wstats.blocked_writes,
        "enqueue_ms": wstats.elapsed_ms,
        "slow_reader_idle_ms": 250,
        "slow_reader_chunk_bytes": 16 * 1024,
        "slow_reader_pause_ms": 1,
        "frame_reads": rreads,
        "frame_bytes": rbytes,
        "frame_reassemble_ms": read_ms,
        "second_frame_shards": w2.shards,
        "second_frame_ms": b_ms,
    });
    let thresholds = serde_json::json!({
        "max_io_chunk_bytes": 65536,
        "queue_watermark_must_be_hit": true,
        "enqueue_bounded_ms": 8000,
        "reassemble_bounded_ms": 20000,
        "byte_identical": true,
        "frame_boundary_preserved": true,
    });
    let pass = wstats.max_chunk <= 65536
        && wstats.would_block >= 1
        && wstats.elapsed_ms <= 8000
        && read_ms <= 20000;
    maybe_write_report(
        "pump_write_4kib_shards",
        "pump-shards.json",
        samples,
        thresholds,
        pass,
    );
}

// ---------------------------------------------------------------------------
// 2. 写满管道缓冲 → 读侧消费 → 写侧恢复，无丢字节
// ---------------------------------------------------------------------------

/// 不分帧，直接压原始字节流：先把 128KiB 管道输出缓冲写满（>131072B 的分片），
/// 读侧故意不读；然后读侧持续消费，写侧最终必须成功且**字节完全不丢**。
///
/// 判据：写侧总提交字节 == 读侧总收到字节且内容逐字节一致；`WouldBlock`（队列
/// 2048 条上限）允许出现但必须能靠读侧消费退避恢复；全程 ≤25s 有界。
#[test]
fn pump_full_pipe_backpressure_recover() {
    const TOTAL: usize = 256 * 1024;
    const SHARD: usize = 2048;
    let h = start_pair("backpressure", 0x77);
    // pump 会随写侧线程移动，收尾经通道交还（PumpWriter 只借 &Pump）
    let pump = h.pump;
    let mut client = h.client;

    let mut want = vec![0u8; TOTAL];
    fill_pattern(&mut want, 0xABCD_1234);

    // 写侧线程：持续入队，队列满（WouldBlock）就 1ms 退避重试。
    // pump 随线程移动（PumpWriter 借用 &Pump），收尾后经通道交还主线程做 shutdown。
    let (wtx, wrx) = mpsc::channel::<(usize, usize, u128, Pump)>();
    let payload = want.clone();
    let writer: JoinHandle<()> = thread::spawn(move || {
        let mut w = pump.writer();
        let t = Instant::now();
        let mut off = 0usize;
        let mut retries = 0usize;
        while off < payload.len() {
            let n = (payload.len() - off).min(SHARD);
            match w.write(&payload[off..off + n]) {
                Ok(k) => off += k,
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    retries += 1;
                    thread::sleep(Duration::from_millis(1));
                }
                Err(e) => {
                    eprintln!("[backpressure] 写在第 {off} 字节失败: {e}");
                    break;
                }
            }
        }
        drop(w);
        let _ = wtx.send((off, retries, t.elapsed().as_millis(), pump));
    });

    // 读侧先故意静默 400ms：让 128KiB 输出缓冲 + 2048 条队列全部灌满。
    thread::sleep(Duration::from_millis(400));
    let (rtx, rrx) = mpsc::channel::<(Vec<u8>, usize, u128)>();
    thread::spawn(move || {
        let t = Instant::now();
        let mut got = Vec::with_capacity(TOTAL);
        let mut buf = vec![0u8; 8 * 1024];
        let mut reads = 0usize;
        while got.len() < TOTAL {
            match client.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    got.extend_from_slice(&buf[..n]);
                    reads += 1;
                }
            }
            thread::sleep(Duration::from_millis(1));
        }
        let _ = rtx.send((got, reads, t.elapsed().as_millis()));
    });

    let (pushed, retries, push_ms, mut pump) = wrx
        .recv_timeout(Duration::from_secs(20))
        .expect("写侧 20s 未收尾（PumpWriter 未恢复推进）");
    let (got, reads, read_ms) = rrx
        .recv_timeout(Duration::from_secs(20))
        .expect("读侧 20s 未收满（泵在输出缓冲写满后未恢复推进）");

    assert_eq!(pushed, TOTAL, "写侧未能提交全部字节");
    assert_eq!(
        got.len(),
        TOTAL,
        "读侧只收到 {}B（应 {TOTAL}B，丢 {}B）",
        got.len(),
        TOTAL - got.len().min(TOTAL)
    );
    assert_eq!(
        fnv1a(&got),
        fnv1a(&want),
        "字节内容不一致（背压恢复中有错位/丢失）"
    );
    eprintln!(
        "[backpressure] 提交 {pushed}B 用时 {push_ms}ms（队列满退避 {retries} 次）；收到 {}B 用时 {read_ms}ms / {reads} 次读",
        got.len()
    );

    // writer 线程收尾：shutdown 让其在途写以 BrokenPipe 结束（本条写侧已完成，无残留）
    pump.shutdown();
    let _ = writer;

    let samples = serde_json::json!({
        "total_bytes": TOTAL,
        "shard_bytes": SHARD,
        "pipe_out_buffer_bytes": 131072,
        "queue_entry_cap": 2048,
        "pushed_bytes": pushed,
        "received_bytes": got.len(),
        "would_block_retries": retries,
        "push_ms": push_ms,
        "receive_reads": reads,
        "receive_ms": read_ms,
        "byte_identical": true,
    });
    let thresholds = serde_json::json!({
        "no_byte_loss": true,
        "bounded_seconds": 20,
        "shard_bytes_under_io_cap": SHARD <= 65536,
    });
    // 判据只有「不丢字节 + 有界到达」：`would_block_retries` 是观察项而非门槛——
    // 泵的输出队列按**条目数**限流（PUMP_MAX_QUEUE=2048 条，pipe.rs），256KiB/2KiB
    // 只有 128 条，远不到上限，于是整段突发被队列吸收、PumpWriter 一次都不返回
    // WouldBlock；真正撑满管道输出缓冲（131072B）的动作由泵线程代为完成。
    // 队列限流路径由 pump_shutdown_mid_write（8MiB、退避 38 次）覆盖。
    let pass = pushed == TOTAL && got.len() == TOTAL;
    maybe_write_report(
        "pump_full_pipe_backpressure_recover",
        "pump-backpressure.json",
        samples,
        thresholds,
        pass,
    );
}

// ---------------------------------------------------------------------------
// 3. 写进行中 shutdown：线程不悬挂
// ---------------------------------------------------------------------------

/// 写线程正在持续写（管道已满、泵挂起一笔 `WriteFile`）时调用 `Pump::shutdown()`：
/// 判据是**没有人悬挂**——`shutdown()` 5s 内返回、写线程 8s 内以 `"pump closed"` 退出、
/// 客户端读侧有界返回。关闭后对端仍可读到「已在途/已入队」的字节（实测），
/// 故只要求「有界」，并把这些观察写进 JSON 供 M1 侧裁定。
#[test]
fn pump_shutdown_mid_write() {
    let h = start_pair("shutdown", 0x2A);
    let mut pump = h.pump;
    let mut client = h.client;

    // 写侧线程：4KiB 分片持续写满，直到收到泵关闭错误。
    let (wtx, wrx) = mpsc::channel::<(usize, usize, String, u128)>();
    let mut w = pump.writer();
    thread::spawn(move || {
        let buf = vec![0x5Au8; 4096];
        let t = Instant::now();
        let mut n = 0usize;
        let mut would_block = 0usize;
        let last;
        loop {
            match w.write(&buf) {
                Ok(k) => n += k,
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    would_block += 1;
                    thread::sleep(Duration::from_millis(1));
                }
                Err(e) => {
                    last = e.to_string();
                    break;
                }
            }
        }
        let _ = wtx.send((n, would_block, last, t.elapsed().as_millis()));
    });
    // 客户端一个字节都不读 → 128KiB 输出缓冲写满、泵的 WriteFile 挂起，此刻 shutdown
    thread::sleep(Duration::from_millis(60));

    let (stx, srx) = mpsc::channel();
    thread::spawn(move || {
        let t = Instant::now();
        pump.shutdown();
        let _ = stx.send(t.elapsed().as_millis());
    });
    let shutdown_ms = srx
        .recv_timeout(Duration::from_secs(5))
        .expect("Pump::shutdown() 5s 内未返回（泵线程悬挂）");

    let (pushed, would_block, last_err, writer_ms) = wrx
        .recv_timeout(Duration::from_secs(8))
        .expect("PumpWriter 写线程 8s 内未退出（悬挂）");
    assert!(
        last_err.contains("pump closed"),
        "写线程应以 BrokenPipe(\"pump closed\") 收尾，实际终态: {last_err}（已提交 {pushed}B、\
         队列满重试 {would_block} 次、用时 {writer_ms}ms）"
    );
    eprintln!("[shutdown] shutdown_ms={shutdown_ms} 写线程 {writer_ms}ms 退出，提交 {pushed}B，退避 {would_block} 次，终态 \"{last_err}\"");

    // 客户端侧：必须**有界返回**，不得永久阻塞在读上。允许读到在途数据（实测会读到
    // 若干 4096B），这里只做观察与「有界」断言，不断言立刻断管。
    let (ctx, crx) = mpsc::channel::<(Vec<String>, u128)>();
    thread::spawn(move || {
        let t = Instant::now();
        let mut b = [0u8; 4096];
        let mut seq = Vec::new();
        for _ in 0..8 {
            match client.read(&mut b) {
                Ok(0) => {
                    seq.push("EOF(0)".into());
                    break;
                }
                Ok(n) => seq.push(format!("{n}B")),
                Err(e) => {
                    seq.push(format!("err {e}"));
                    break;
                }
            }
        }
        let _ = ctx.send((seq, t.elapsed().as_millis()));
    });
    let (client_reads, client_ms) = crx
        .recv_timeout(Duration::from_secs(6))
        .expect("客户端读在 shutdown 后 6s 内未返回（永久阻塞在读上）");
    eprintln!("[shutdown] 客户端读序列: {client_reads:?}（{client_ms}ms）");

    // 观察项：shutdown 之后客户端的**同步写**是否还能返回（实测会永久阻塞，
    // 这正是泵停摆的外在表现之一）。放进线程 + 超时，保证测试本身不悬挂。
    let (ktx, krx) = mpsc::channel::<()>();
    thread::spawn(move || {
        let mut c = client_probe_conn();
        let _ = c.write_all(&[0x00u8]);
        let _ = ktx.send(());
    });
    let kick_ok = krx.recv_timeout(Duration::from_secs(3)).is_ok();

    let samples = serde_json::json!({
        "bytes_pushed_before_close": pushed,
        "would_block_retries": would_block,
        "shutdown_ms": shutdown_ms,
        "writer_thread_exit_ms": writer_ms,
        "writer_terminal_error": last_err,
        "client_read_sequence": client_reads,
        "client_read_bounded_ms": client_ms,
        "client_write_after_shutdown_returns": kick_ok,
    });
    let thresholds = serde_json::json!({
        "shutdown_join_timeout_ms": 5000,
        "writer_thread_timeout_ms": 8000,
        "client_read_timeout_ms": 6000,
        "writer_terminal_error": "pump closed",
        "no_thread_may_hang": true,
    });
    let pass = shutdown_ms < 5000 && last_err.contains("pump closed");
    maybe_write_report(
        "pump_shutdown_mid_write",
        "pump-shutdown.json",
        samples,
        thresholds,
        pass,
    );
}

/// 观察用：另起一对管道（不与被测连接的关闭时序耦合），只取客户端句柄。
fn client_probe_conn() -> PipeConn {
    let name = wp4::test_pipe_name("probe");
    let token = wp4::test_token(0x11);
    let srv = gs_win::pipe::PipeServer::new(name.clone(), token);
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let _ = tx.send(srv.accept());
    });
    let (client, _ack) = gs_win::pipe::connect_pipe(&name, token, Duration::from_secs(5))
        .expect("probe connect_pipe");
    let _srv_conn: gs_win::pipe::ServerConn = rx
        .recv_timeout(Duration::from_secs(5))
        .expect("probe accept 超时")
        .expect("probe accept 失败");
    // 服务端句柄不转泵：管道两端都开着，客户端的写会落到缓冲/或阻塞——
    // 这正是要观察「对向没有泵在跑时客户端写会怎样」的形态。
    client
}

// ---------------------------------------------------------------------------
// 4. 最小复现（默认跳过，交 gs-win 侧定位用）
// ---------------------------------------------------------------------------

/// 最小复现：证明「一次唤醒只投递一个队列条目」以及「停摆后对向写也卡死」。
///
/// 实测形态（2026-12-29 16:27，debug 构建）：
/// `P1 单条 4096B → 收到 4096B`；`P2 突发 8×1024B → 仅收到 2048B`；
/// `P3 停摆后再入队 1 条 → 恰好再收到 1024B`；`P4 客户端 write_all(1B) → 永不返回`。
///
/// solo：
/// ```text
/// cargo test --manifest-path native/Cargo.toml -p gs-sidecar --test pump_stress -- --ignored --nocapture repro_pump_push_stall
/// ```
/// 常驻回归位：曾用于定位泵推送停摆（见文件头）。修复前实测
/// `P1 4096B→4096B / P2 突发 8×1024B→仅 2048B / P3 再投 1 条→恰好 +1024B /
/// P4 client.write_all(1B) 永不返回`；修复后四阶段应全数到齐。
#[test]
fn repro_pump_push_stall() {
    let h = start_pair("repro", 0x90);
    let pump = h.pump;
    let client = h.client;

    let (tx, rx) = mpsc::channel::<(usize, u128)>();
    thread::spawn(move || {
        let t0 = Instant::now();
        let mut c = client;
        let mut b = [0u8; 8192];
        loop {
            match c.read(&mut b) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if tx.send((n, t0.elapsed().as_millis())).is_err() {
                        break;
                    }
                }
            }
        }
    });
    let drain = |idle_ms: u64| {
        let mut v: Vec<(usize, u128)> = Vec::new();
        while let Ok(x) = rx.recv_timeout(Duration::from_millis(idle_ms)) {
            v.push(x);
        }
        v
    };
    let sum = |v: &[(usize, u128)]| v.iter().map(|x| x.0).sum::<usize>();

    // P1 单条 4096B（M1 产品路径的形状：一帧一个缓冲区）
    // PumpWriter::write 为整块或报错语义（Ok 恒等于请求长度），显式核对入队字节数。
    let n1 = pump.writer().write(&[0xAAu8; 4096]).expect("P1 入队");
    assert_eq!(n1, 4096, "P1 应整块入队");
    let p1 = drain(900);
    // P2 突发 8 条 1024B（控制面连发多条小消息的形状）
    for _ in 0..8 {
        let n2 = pump.writer().write(&[0xBBu8; 1024]).expect("P2 入队");
        assert_eq!(n2, 1024, "P2 应整块入队");
    }
    let p2 = drain(900);
    // P3 停摆之后再投 1 条（外部 SetEvent 触发一次唤醒）
    let n3 = pump.writer().write(&[0xCCu8; 1024]).expect("P3 入队");
    assert_eq!(n3, 1024, "P3 应整块入队");
    let p3 = drain(900);
    // P4 每条之间留 60ms（每条各自触发一次唤醒）
    for _ in 0..8 {
        let n4 = pump.writer().write(&[0xDDu8; 1024]).expect("P4 入队");
        assert_eq!(n4, 1024, "P4 应整块入队");
        thread::sleep(Duration::from_millis(60));
    }
    let p4 = drain(900);

    let probe = match pump.writer().write(&[0u8; 8]) {
        Ok(n) => format!("Ok({n}) 泵线程存活、队列未满"),
        Err(e) => format!("Err({e})"),
    };
    eprintln!("[repro] 停摆期写探针 → {probe}");
    eprintln!(
        "[repro] P1 单条4096B → {}B（期望4096）; P2 突发8x1024B → {}B（期望8192）; P3 再投1条 → {}B（期望1024）; P4 间隔60ms x8 → {}B（期望8192）",
        sum(&p1),
        sum(&p2),
        sum(&p3),
        sum(&p4)
    );
    eprintln!(
        "[repro] 批次毫秒标记: P1={:?} P2={:?} P3={:?} P4={:?}",
        p1.iter().map(|x| (x.0, x.1)).collect::<Vec<_>>(),
        p2.iter().map(|x| (x.0, x.1)).collect::<Vec<_>>(),
        p3.iter().map(|x| (x.0, x.1)).collect::<Vec<_>>(),
        p4.iter().map(|x| (x.0, x.1)).collect::<Vec<_>>()
    );
    let got = sum(&p1) + sum(&p2) + sum(&p3) + sum(&p4);
    assert_eq!(
        got,
        4096 + 8 * 1024 + 1024 + 8 * 1024,
        "泵推送停摆：应送达字节未全部到达（分阶段见上）"
    );
}

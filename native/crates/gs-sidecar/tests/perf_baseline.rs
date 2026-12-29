//! WP4 性能基线留痕（P1 门）：把 ipc-bench spike 的成果转成产品侧可复现的门。
//!
//! 全部用例 `#[ignore]`——30s/百帧级测量不进自动门禁（分层约定见 `tests/README.md`），
//! 手动 solo 跑，结果写 `results/perf/*.json`（统一 schema 见 `tests/common/wp4.rs::write_report`）。
//!
//! 为什么放在 `gs-sidecar/tests`：文件边界规定 `gs-win` 属并行 agent（不可新建它的
//! tests/benches），而 `gs-protocol` 只有编解码、拿不到 `gs_win::pipe`；gs-sidecar 同时
//! 依赖两者，库层管道回环、帧吞吐与真进程心跳三种形态都能在它的集成测试里跑。
//!
//! **必须用 `--release` 跑**：spike 的 S-7 数字（RTT p95 19.4µs、~2103MB/s）是 release
//! 实测；debug 构建的 memcpy/边界检查会把帧吞吐拉到完全不同的量级，所以
//! `codec_frame_throughput` 的 20ms/帧只在 release 判定（debug 只留痕，见该用例注释）。
//! 先构建：`cargo build --manifest-path native/Cargo.toml --release -p gs-sidecar`
//!
//! 门槛与参照值来源：`docs/PROGRESS.md`（M1 收口）、`docs/ROADMAP.md` P1「ipc-bench
//! 基线对照」、ADR-0007 决策 4；数字出处 `spikes/stage0/RESULTS.md` 9.4 节（S-7）：
//! RTT p50/p95/p99/max = 9.3/19.4/28.0/58.7µs（2000 帧、64B，门槛 ≤5ms）；64KiB 批量
//! ~2103MB/s；spawn→握手 43.97ms；正常 shutdown 2.5ms；0 残留子进程。

#[path = "common/wp4.rs"]
mod wp4;

use std::io::Write;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use gs_protocol::codec::{encode_json_frame, read_frame, write_frame, write_header, Frame};
use gs_protocol::consts::FLAG_REPLY;
use gs_protocol::kind::MsgKind;
use gs_protocol::messages::{Health, Hello, Shutdown, SidecarInbound, SidecarOutbound};
use gs_protocol::ViewFrameRecord;
use gs_protocol::VIEW_FRAME_SIZE;
use gs_win::pipe::connect_pipe;
use wp4::{
    fill_pattern, fnv1a_sampled, mean_us, percentile_us, spawn_echo, start_pair, write_report, Rng,
};

/// 一帧 BGRA：1920×1080×4（`docs/ARCHITECTURE.md` 稳定段帧规格）
const FRAME_W: usize = 1920;
const FRAME_H: usize = 1080;
const BPP: usize = 4;
/// 单次 IO 完成包上限（门槛 ≤64KiB，等于 `pipe::PUMP_READ_CHUNK`）
const IO_PACKET_LIMIT: usize = 64 * 1024;
/// 心跳周期 = `ServerConfig::health_interval`（用 `GS_SIDECAR_HEALTH_MS` 显式钉住）
const HEALTH_PERIOD_MS: u64 = 1000;

/// **RTT p95 ≤ 5ms**——库层命名管道回环，40B ping-pong ≥1000 次。
///
/// 形态：同进程起一对真管道（`PipeServer::accept` + 客户端同步句柄），服务端一侧交给
/// `Pump`（`RingReader` → echo → `PumpWriter`），客户端串行写一帧、读一帧并计时。
/// `gs_protocol` 的 18 类帧（ADR-0007）里没有 Ping/Pong，故回环借 `ViewFrame` +
/// `FLAG_REPLY` 哨兵——该协议缺口已写进 WP4 报告。
///
/// 判据：`p95 ≤ 5000µs`、`errors == 0`、回包 seq/payload 全对、样本数 ≥ 请求数。
/// 参照（spike release，64B/2000 帧）：p50 9.3µs / p95 19.4µs / p99 28.0µs / max 58.7µs。
///
/// solo 命令：
/// ```text
/// cargo test --manifest-path native/Cargo.toml --release -p gs-sidecar --test perf_baseline rtt_p95_gate -- --ignored --nocapture
/// ```
/// 样本数：`$env:GS_RTT_FRAMES = "5000"`（默认 2000，与 spike 对齐；下限强制 1000）。
#[test]
#[ignore]
fn rtt_p95_gate() {
    let frames: usize = std::env::var("GS_RTT_FRAMES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(2000)
        .max(1000);
    let req = vec![0xA7u8; 40];

    let h = start_pair("rtt", 0x9001);
    let mut client = h.client;
    let pump = h.pump;
    let echoed = spawn_echo(pump.reader(), pump.writer());

    let mut samples_us: Vec<u64> = Vec::with_capacity(frames);
    let mut errors = 0usize;
    let mut mismatch = 0usize;
    for i in 0..frames {
        let seq = (i as u32) + 1;
        let t = Instant::now();
        let res = write_frame(&mut client, MsgKind::ViewFrame, 0, seq, &req)
            .map_err(|e| e.to_string())
            .and_then(|()| read_frame(&mut client).map_err(|e| e.to_string()));
        match res {
            Ok(rep) => {
                let us = t.elapsed().as_micros() as u64;
                samples_us.push(us);
                if rep.seq != seq || rep.payload != req || rep.flags & FLAG_REPLY == 0 {
                    mismatch += 1;
                }
            }
            Err(e) => {
                errors += 1;
                if errors <= 3 {
                    println!("[rtt] 第 {i} 次往返失败: {e}");
                }
            }
        }
    }
    // 结束哨兵：带 FLAG_REPLY 的帧让 echo 线程退出（见 wp4::spawn_echo）
    let _ = write_frame(
        &mut client,
        MsgKind::ViewFrame,
        FLAG_REPLY,
        0xFFFF_FFFF,
        b"stop",
    );
    let n_echo = echoed.join().unwrap();

    let p50 = percentile_us(&samples_us, 50.0);
    let p90 = percentile_us(&samples_us, 90.0);
    let p95 = percentile_us(&samples_us, 95.0);
    let p99 = percentile_us(&samples_us, 99.0);
    let min = samples_us.iter().min().copied().unwrap_or(0);
    let max = samples_us.iter().max().copied().unwrap_or(0);
    let mean = mean_us(&samples_us);
    let over = samples_us.iter().filter(|&&x| x > 5000).count();

    let samples = serde_json::json!({
        "transport": "gs_win::pipe 库层回环（同进程）",
        "frames_requested": frames,
        "frames_measured": samples_us.len(),
        "payload_bytes": req.len(),
        "errors": errors,
        "seq_or_payload_mismatch": mismatch,
        "echo_thread_frames": n_echo,
        "min_us": min,
        "mean_us": mean,
        "p50_us": p50,
        "p90_us": p90,
        "p95_us": p95,
        "p99_us": p99,
        "max_us": max,
        "over_gate_count": over,
        "raw_us": samples_us,
        "spike_reference": {
            "source": "spikes/stage0/RESULTS.md 9.4 S-7",
            "payload_bytes": 64, "p50_us": 9.3, "p95_us": 19.4, "p99_us": 28.0, "max_us": 58.7
        },
    });
    let thresholds = serde_json::json!({
        "p95_us_max": 5000,
        "frames_min": 1000,
        "errors_max": 0,
    });
    let pass = p95 <= 5000.0 && errors == 0 && mismatch == 0 && samples_us.len() >= frames;
    let path = write_report("rtt-p95-gate", "rtt.json", samples, thresholds, pass);
    println!(
        "[rtt_p95_gate] n={} p50={:.1}µs p95={:.1}µs p99={:.1}µs max={}µs errors={errors} mismatch={mismatch} pass={pass}",
        samples_us.len(), p50, p95, p99, max
    );
    println!("[rtt_p95_gate] json: {}", path.display());
    assert!(
        pass,
        "RTT p95 = {p95:.0}µs（门槛 ≤5000µs），errors={errors} mismatch={mismatch} n={}",
        samples_us.len()
    );
}

/// **帧稳定段 ≤ 20ms/帧**：1920×1080×4 BGRA 帧走 `frame_record` 编码 → 泵 → 解码校验。
///
/// 帧载荷 = 40B `ViewFrameRecord` + 8_294_400B 像素 = 8_294_440B（< `MAX_PAYLOAD` 8MiB）；
/// 服务端一侧 `PumpWriter` 先写 14B 帧头、再按 32–64KiB 随机分片写载荷（每帧 ~150 个
/// 完成包，逐个 ≤64KiB 门槛），客户端一侧 `read_frame` 按帧边界重组，解出
/// `ViewFrameRecord` 并抽样校验像素。
/// 每帧严格串型：读侧发「go」→ 写侧 encode + 分片写 → 读侧计时收完整帧；因此单帧窗口
/// 含编码、入队 memcpy（`to_vec`）、环/管道拷贝、读侧重组与校验，正是「含 memcpy 预算」
/// 的稳定段口径。帧数 ≥100（默认 120）。
///
/// 判据：`avg_ms_per_frame ≤ 20`（仅 release 判定）、`errors == 0`、
/// `max_io_packet ≤ 65536`、每帧 `record.frame_seq`/帧头 seq/长度/像素抽样哈希全对。
///
/// solo 命令：
/// ```text
/// cargo test --manifest-path native/Cargo.toml --release -p gs-sidecar --test perf_baseline codec_frame_throughput -- --ignored --nocapture
/// ```
/// 帧数：`$env:GS_FRAME_COUNT = "240"`（默认 120；下限强制 100）。
#[test]
#[ignore]
fn codec_frame_throughput() {
    let frames: usize = std::env::var("GS_FRAME_COUNT")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(120)
        .max(100);
    let pixels_len = FRAME_W * FRAME_H * BPP;
    let payload_len = VIEW_FRAME_SIZE + pixels_len;

    let mut pixels = vec![0u8; pixels_len];
    fill_pattern(&mut pixels, 0);

    let h = start_pair("frame", 0x9002);
    let mut client = h.client;
    let pump = h.pump;

    // (帧号, encode µs, 入队 ms, 写侧抽样哈希, 完成包数, 最大完成包)
    let (go_tx, go_rx) = mpsc::channel::<()>();
    let (ack_tx, ack_rx) = mpsc::channel::<(usize, u128, u128, u64, usize, usize)>();
    let mut w = pump.writer();
    let writer = thread::spawn(move || {
        let mut rng = Rng::new(0xF0BA_5E00_0000_0009);
        for i in 0..frames {
            if go_rx.recv().is_err() {
                break;
            }
            let rec = ViewFrameRecord {
                frame_seq: i as u32,
                display_id: 1,
                timestamp_ms: (i as u64) * 20,
                scale: 1.75,
                tx: 120.0,
                ty: 80.0,
                cursor_x: 960.5,
                cursor_y: 540.25,
                flags: (i % 3) as u32,
            };
            let t = Instant::now();
            let mut payload = Vec::with_capacity(payload_len);
            payload.extend_from_slice(&rec.to_bytes());
            payload.extend_from_slice(&pixels);
            let encode_us = t.elapsed().as_micros();
            // 帧头（一个完成包，14B）
            write_header(
                &mut w,
                MsgKind::ViewFrame.code(),
                0,
                i as u32,
                payload_len as u32,
            )
            .expect("write_header");
            let t2 = Instant::now();
            let (mut chunks, mut max_chunk, mut i2) = (0usize, 0usize, 0usize);
            while i2 < payload.len() {
                // 分片 32–64KiB：单帧跨 PIPE_BUF_SIZE(128KiB) 多次，逼泵反复挂起 WriteFile，
                // 同时每个完成包仍 ≤64KiB 门槛
                let n = rng
                    .between(32 * 1024, IO_PACKET_LIMIT)
                    .min(payload.len() - i2);
                let r = w.write(&payload[i2..i2 + n]).expect("PumpWriter 写");
                max_chunk = max_chunk.max(r);
                chunks += 1;
                i2 += r;
            }
            let enqueue_ms = t2.elapsed().as_millis();
            let _ = ack_tx.send((
                i,
                encode_us,
                enqueue_ms,
                fnv1a_sampled(&payload, 4096),
                chunks,
                max_chunk,
            ));
        }
    });

    let mut per_frame_ms: Vec<f64> = Vec::with_capacity(frames);
    let mut encode_us_sum = 0u128;
    let mut enqueue_ms_sum = 0u128;
    let mut io_packets = 0usize;
    let mut max_io_packet = 0usize;
    let mut errors = 0usize;
    let t_all = Instant::now();
    for i in 0..frames {
        go_tx.send(()).expect("go");
        let t = Instant::now();
        let f: Frame = match read_frame(&mut client) {
            Ok(f) => f,
            Err(e) => {
                errors += 1;
                println!("[frame] 第 {i} 帧读取失败: {e}");
                break;
            }
        };
        per_frame_ms.push(t.elapsed().as_secs_f64() * 1000.0);
        let (idx, enc, enq, write_hash, chunks, mc) = ack_rx
            .recv_timeout(Duration::from_secs(60))
            .expect("写侧统计未返回");
        assert_eq!(idx, i, "帧号串型错位");
        assert_eq!(f.kind, MsgKind::ViewFrame.code(), "帧种类");
        assert_eq!(f.seq, i as u32, "帧头 seq");
        assert_eq!(f.payload.len(), payload_len, "帧载荷长度");
        let rec = ViewFrameRecord::from_bytes(&f.payload[..VIEW_FRAME_SIZE]).expect("记录解析");
        assert_eq!(rec.frame_seq, i as u32, "record.frame_seq 解码");
        assert_eq!(rec.scale.to_bits(), 1.75f32.to_bits(), "record.scale 回读");
        assert_eq!(
            rec.cursor_y.to_bits(),
            540.25f32.to_bits(),
            "record.cursor_y 回读"
        );
        assert_eq!(
            rec.timestamp_ms,
            (i as u64) * 20,
            "record.timestamp_ms 回读"
        );
        assert_eq!(
            fnv1a_sampled(&f.payload, 4096),
            write_hash,
            "整帧抽样哈希（含 40B 记录头）"
        );
        encode_us_sum += enc;
        enqueue_ms_sum += enq;
        io_packets += chunks + 1; // +1 = 帧头那个完成包
        max_io_packet = max_io_packet.max(mc);
    }
    let total_ms = t_all.elapsed().as_secs_f64() * 1000.0;
    drop(go_tx); // 写线程 recv 失败即退出
    writer.join().unwrap();

    let n = per_frame_ms.len();
    assert!(n > 0, "一帧都没收到");
    let avg = per_frame_ms.iter().sum::<f64>() / n as f64;
    let mut sorted = per_frame_ms.clone();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let p50 = sorted[n / 2];
    let p95 = sorted[(((n - 1) as f64) * 0.95).round() as usize];
    let max_ms = *sorted.last().unwrap();
    let one_way_mbps = (n as f64 * payload_len as f64) / (total_ms / 1000.0) / (1024.0 * 1024.0);

    let samples = serde_json::json!({
        "width": FRAME_W,
        "height": FRAME_H,
        "bytes_per_pixel": BPP,
        "record_bytes": VIEW_FRAME_SIZE,
        "frame_payload_bytes": payload_len,
        "frames_requested": frames,
        "frames_measured": n,
        "errors": errors,
        "avg_ms_per_frame": avg,
        "p50_ms_per_frame": p50,
        "p95_ms_per_frame": p95,
        "max_ms_per_frame": max_ms,
        "encode_avg_us": encode_us_sum as f64 / n as f64,
        "enqueue_avg_ms": enqueue_ms_sum as f64 / n as f64,
        "io_packets_total": io_packets,
        "io_packets_per_frame": io_packets as f64 / n as f64,
        "max_io_packet_bytes": max_io_packet,
        "one_way_MBps": one_way_mbps,
        "total_ms": total_ms,
        "profile": if cfg!(debug_assertions) { "debug" } else { "release" },
        "threshold_note": "20ms/帧 仅在 release 判定；debug 的 memcpy/边界检查会显著抬高",
        "spike_reference": { "source": "spikes/stage0/RESULTS.md 9.4 S-7", "one_way_MBps": 2103.4, "io_packet_bytes": 65536 },
    });
    let thresholds = serde_json::json!({
        "avg_ms_per_frame_max": 20.0,
        "frames_min": 100,
        "max_io_packet_bytes": IO_PACKET_LIMIT,
        "errors_max": 0,
    });
    let pass = avg <= 20.0 && n >= 100 && errors == 0 && max_io_packet <= IO_PACKET_LIMIT;
    let path = write_report(
        "codec-frame-throughput",
        "frame-throughput.json",
        samples,
        thresholds,
        pass,
    );
    println!(
        "[codec_frame_throughput] n={n} avg={avg:.2}ms/帧 p50={p50:.2} p95={p95:.2} max={max_ms:.2} 单向={one_way_mbps:.0}MB/s 完成包≤{max_io_packet}B pass={pass}（{}）",
        if cfg!(debug_assertions) { "debug" } else { "release" }
    );
    println!("[codec_frame_throughput] json: {}", path.display());

    assert_eq!(errors, 0, "读帧错误 {errors} 次");
    assert!(
        max_io_packet <= IO_PACKET_LIMIT,
        "单次 IO 完成包 {max_io_packet}B > 64KiB 门槛"
    );
    assert!(n >= 100, "有效帧数 {n} < 100");
    if cfg!(not(debug_assertions)) {
        assert!(pass, "平均 {avg:.2}ms/帧 > 20ms 门槛（n={n}）");
    } else {
        println!("[codec_frame_throughput] debug 构建：只留痕，不按 20ms/帧 判定（pass 字段仍按门槛计算）");
    }
}

/// **30s 心跳连续性**：起真 `gs-sidecar.exe` 进程，收 1s 周期心跳序列。
///
/// 形态说明：`pipe_ipc.rs` 的两个用例是**同进程** `Server::run_pipe`（不起进程）；
/// 本用例按任务要求补跨进程形态，exe 路径与 env 接线照 `scripts/dev.mjs:67`
/// （`native/target/debug/gs-sidecar.exe` + `GS_IPC_PIPE`/`GS_IPC_TOKEN`），
/// `GS_SIDECAR_HEALTH_MS=1000`、`GS_SIDECAR_DRIVER=1`（产品默认）。驱动开着，于是心跳与
/// 60Hz `view.frame`/`zoom.state` 混流——断言只看 `health` 帧的帧头 seq（心跳线程独占）。
///
/// 判据：窗口内周期 health ≥28 个、帧头 seq 严格 +1 无缺号、相邻间隔与 1000ms 偏差
/// <250ms、`uptime_ms` 增量与本地单调钟偏差 <250ms、进程未自行退出、shutdown 后 5s 内
/// 退出（0 残留，与 spike S-7 同判据）。
///
/// solo 命令（先确保 exe 存在：`pnpm build:sidecar`）：
/// ```text
/// cargo test --manifest-path native/Cargo.toml -p gs-sidecar --test perf_baseline health_continuity_30s -- --ignored --nocapture
/// ```
/// 可调：`$env:GS_SIDECAR_EXE`（exe 路径）、`$env:GS_HEALTH_WINDOW_S`（默认 30，下限 30）。
#[test]
#[ignore]
fn health_continuity_30s() {
    let exe = sidecar_exe();
    let window_s: u64 = std::env::var("GS_HEALTH_WINDOW_S")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(30)
        .max(30);
    let name = wp4::test_pipe_name("health30");
    let token = wp4::test_token(0x9003);

    let t_spawn = Instant::now();
    let child = Command::new(&exe)
        .env("GS_IPC_PIPE", &name)
        .env("GS_IPC_TOKEN", format!("{token}"))
        .env("GS_SIDECAR_HEALTH_MS", HEALTH_PERIOD_MS.to_string())
        .env("GS_SIDECAR_DRIVER", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap_or_else(|e| panic!("起 {} 失败: {e}（先跑 pnpm build:sidecar）", exe.display()));
    let mut guard = ChildGuard::new(child);
    let pid = guard.pid();

    let (mut conn, ack) =
        connect_pipe(&name, token, Duration::from_secs(10)).expect("connect_pipe 失败");
    let handshake_ms = t_spawn.elapsed().as_secs_f64() * 1000.0;
    assert_eq!(
        ack.status,
        gs_protocol::handshake::HandshakeStatus::Ok,
        "握手应成功"
    );
    assert_eq!(ack.server_pid, pid, "ack.server_pid 应为子进程 pid");

    // hello → hello_ack（进入产品真实会话状态，心跳语义才与线上一致）
    let t_hello = Instant::now();
    let hello_bytes = encode_json_frame(
        MsgKind::Hello,
        0,
        1,
        &SidecarInbound::Hello(Hello {
            protocol_version: gs_protocol::PROTOCOL_VERSION,
            app_version: "wp4-perf".into(),
            pid: std::process::id(),
            settings: serde_json::json!({ "theme": "dark" }),
        }),
    )
    .expect("encode hello");
    conn.write_all(&hello_bytes).expect("send hello");
    let ha = wait_kind(&mut conn, MsgKind::HelloAck.code(), Duration::from_secs(5));
    let hello_ack_ms = t_hello.elapsed().as_secs_f64() * 1000.0;
    assert!(matches!(
        serde_json::from_slice::<SidecarOutbound>(&ha.payload).expect("hello_ack json"),
        SidecarOutbound::HelloAck(_)
    ));

    // 读循环放独立线程：主线程带超时收，进程若挂掉由 watchdog kill，测试不会永挂
    let mut rconn = conn.try_clone().expect("try_clone");
    let (tx, rx) = mpsc::channel();
    let watchdog = guard.watchdog(Duration::from_secs(window_s + 25));
    let t0 = Instant::now();
    let reader = thread::spawn(move || {
        let mut health: Vec<(u32, u64, f64)> = Vec::new(); // 帧头 seq, uptime_ms, 本地 t_ms
        let mut other = 0usize;
        let mut read_errors = 0usize;
        while t0.elapsed() < Duration::from_secs(window_s) {
            match read_frame(&mut rconn) {
                Ok(f) if f.kind == MsgKind::Health.code() => {
                    let h: Health = serde_json::from_slice(&f.payload).expect("health 载荷解析");
                    if h.reply_to.is_some() {
                        continue; // 应答型 health 不属于周期序列
                    }
                    health.push((f.seq, h.uptime_ms, t0.elapsed().as_secs_f64() * 1000.0));
                }
                Ok(_) => other += 1,
                Err(e) => {
                    read_errors += 1;
                    println!("[health30] 读帧错误: {e}");
                    break;
                }
            }
        }
        let _ = tx.send((health, other, read_errors));
    });

    let (seqs, other_frames, read_errors) = rx
        .recv_timeout(Duration::from_secs(window_s + 15))
        .expect("读线程未返回（心跳或读路径悬挂）");
    reader.join().unwrap();
    // 采集窗口结束即停表；是否开火要留到收尾一起判定。
    let wd_fired = watchdog.fired();
    watchdog.stop();

    let n = seqs.len();
    let mut gaps: Vec<(u32, u32)> = Vec::new();
    let mut interval_ms: Vec<f64> = Vec::with_capacity(n);
    let mut max_interval_dev = 0f64;
    let mut max_uptime_drift = 0f64;
    for pair in seqs.windows(2) {
        let (a, b) = (pair[0], pair[1]);
        if b.0 != a.0 + 1 {
            gaps.push((a.0, b.0));
        }
        let dt = b.2 - a.2;
        let du = b.1.saturating_sub(a.1) as f64;
        interval_ms.push(dt);
        max_interval_dev = max_interval_dev.max((dt - HEALTH_PERIOD_MS as f64).abs());
        max_uptime_drift = max_uptime_drift.max((du - dt).abs());
    }
    let alive = guard.alive();

    let mut samples = serde_json::json!({
        "window_s": window_s,
        "health_interval_ms": HEALTH_PERIOD_MS,
        "driver_enabled": true,
        "exe": exe.display().to_string(),
        "exe_profile": if exe.to_string_lossy().contains("release") { "release" } else { "debug" },
        "pid": pid,
        "spawn_to_handshake_ms": handshake_ms,
        "hello_ack_rtt_ms": hello_ack_ms,
        "health_frames": n,
        "other_frames": other_frames,
        "read_errors": read_errors,
        "seq_first": seqs.first().map(|s| s.0),
        "seq_last": seqs.last().map(|s| s.0),
        "seq_gaps": gaps,
        "interval_ms": interval_ms,
        "max_interval_dev_ms": max_interval_dev,
        "max_uptime_drift_ms": max_uptime_drift,
        "uptime_first_ms": seqs.first().map(|s| s.1),
        "uptime_last_ms": seqs.last().map(|s| s.1),
        "process_alive_at_end": alive,
        "spike_reference": { "source": "spikes/stage0/RESULTS.md 9.4 S-7", "spawn_to_handshake_ms": 43.97, "normal_shutdown_ms": 2.5, "residual_children": 0 },
    });
    let thresholds = serde_json::json!({
        "health_frames_min": 28,
        "seq_gaps_max": 0,
        "interval_dev_ms_max": 250,
        "uptime_drift_ms_max": 250,
        "residual_process_max": 0,
        "watchdog_must_not_fire": true,
    });

    // 收尾：shutdown → health 应答（reply_to=99），进程必须自行退出
    let t_shutdown = Instant::now();
    let shutdown_sent = conn.write_all(&encode_shutdown(99)).is_ok();
    let ack_ok =
        shutdown_sent && wait_health_reply(&mut conn, 99, Duration::from_secs(5)).is_some();
    let exited = guard.wait_exit(Duration::from_secs(5));
    let shutdown_ms = t_shutdown.elapsed().as_secs_f64() * 1000.0;
    samples["watchdog_fired"] = serde_json::json!(wd_fired);

    let pass = read_errors == 0
        && n >= 28
        && gaps.is_empty()
        && alive
        && max_interval_dev < 250.0
        && max_uptime_drift < 250.0
        && ack_ok
        && exited
        && !wd_fired;
    let path = write_report(
        "health-continuity-30s",
        "health-30s.json",
        samples,
        thresholds,
        pass,
    );
    println!(
        "[health_continuity_30s] health={n} 缺号={} 最大间隔偏差={max_interval_dev:.1}ms 最大漂移={max_uptime_drift:.1}ms 其它帧={other_frames} 握手={handshake_ms:.1}ms shutdown={shutdown_ms:.1}ms 退出={exited} pass={pass}",
        gaps.len()
    );
    println!("[health_continuity_30s] json: {}", path.display());

    assert_eq!(read_errors, 0, "读错误 {read_errors} 次");
    assert!(alive, "sidecar 进程在窗口内退出（心跳中断）");
    assert!(n >= 28, "周期 health 只有 {n} 个（门槛 ≥28 / 30s@1s）");
    assert!(gaps.is_empty(), "health 帧头 seq 缺号: {gaps:?}");
    assert!(
        max_interval_dev < 250.0,
        "心跳间隔偏差 {max_interval_dev:.1}ms ≥ 250ms 门槛"
    );
    assert!(
        max_uptime_drift < 250.0,
        "uptime_ms 与本地钟漂移 {max_uptime_drift:.1}ms ≥ 250ms 门槛"
    );
    assert!(
        ack_ok,
        "shutdown 未收到 reply_to=99 的 health 应答（sent={shutdown_sent}）"
    );
    assert!(exited, "shutdown 后 5s 内进程未退出（残留子进程）");
    assert!(
        !wd_fired,
        "兜底看门狗开火：sidecar 未在 {window_s}s 窗口 + 25s 预算内正常收尾（已被 taskkill），见 health-30s.json"
    );
}

// ---------------------------------------------------------------------------
// 小工具
// ---------------------------------------------------------------------------

/// 读到指定种类的第一个下行帧（跳过混流里的其它帧），带超时——照 `pipe_ipc.rs::wait_for`。
fn wait_kind<R: std::io::Read>(r: &mut R, want: u8, budget: Duration) -> Frame {
    let start = Instant::now();
    loop {
        assert!(start.elapsed() < budget, "等待帧种类 {want:#04x} 超时");
        let f = read_frame(r).expect("read frame");
        if f.kind == want {
            return f;
        }
    }
}

/// 读到 `reply_to == seq` 的 health 应答；超时/断开返回 None。
fn wait_health_reply<R: std::io::Read>(r: &mut R, seq: u32, budget: Duration) -> Option<Frame> {
    let start = Instant::now();
    while start.elapsed() < budget {
        let f = read_frame(r).ok()?;
        if f.kind != MsgKind::Health.code() {
            continue;
        }
        if let Ok(SidecarOutbound::Health(h)) =
            serde_json::from_slice::<SidecarOutbound>(&f.payload)
        {
            if h.reply_to == Some(seq) {
                return Some(f);
            }
        }
    }
    None
}

fn encode_shutdown(seq: u32) -> Vec<u8> {
    encode_json_frame(
        MsgKind::Shutdown,
        0,
        seq,
        &SidecarInbound::Shutdown(Shutdown {
            reason: Some("wp4-perf-done".into()),
        }),
    )
    .expect("shutdown encode")
}

fn sidecar_exe() -> PathBuf {
    if let Ok(v) = std::env::var("GS_SIDECAR_EXE") {
        let p = PathBuf::from(v);
        assert!(
            p.exists(),
            "GS_SIDECAR_EXE 指向的文件不存在: {}",
            p.display()
        );
        return p;
    }
    let profile = if cfg!(debug_assertions) {
        "debug"
    } else {
        "release"
    };
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("target")
        .join(profile)
        .join("gs-sidecar.exe");
    let p = p.canonicalize().unwrap_or(p);
    assert!(
        p.exists(),
        "找不到 sidecar exe: {}（先跑 `pnpm build:sidecar`，或设 GS_SIDECAR_EXE）",
        p.display()
    );
    p
}

/// 子进程守卫：任何退出路径（含 panic 展开）都必须回收，保证 0 残留（spike S-7 判据）。
struct ChildGuard {
    inner: Arc<Mutex<Option<Child>>>,
    pid: u32,
}

struct Watchdog {
    fired: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
}

impl ChildGuard {
    fn new(child: Child) -> Self {
        let pid = child.id();
        Self {
            inner: Arc::new(Mutex::new(Some(child))),
            pid,
        }
    }

    fn pid(&self) -> u32 {
        self.pid
    }

    /// 仍在跑 = true
    fn alive(&mut self) -> bool {
        let mut g = self.inner.lock().unwrap();
        match g.as_mut() {
            Some(c) => c.try_wait().ok().flatten().is_none(),
            None => false,
        }
    }

    /// 兜底看门狗：`delay` 后若仍未收尾就 taskkill（`/T /F` 连子进程一起）。
    /// 用 `Command` 而不是 `Child::kill`，避免与读线程抢 `Mutex<Child>`。
    fn watchdog(&self, delay: Duration) -> Watchdog {
        let stop = Arc::new(AtomicBool::new(false));
        let fired = Arc::new(AtomicBool::new(false));
        let (t_stop, t_fired, pid) = (Arc::clone(&stop), Arc::clone(&fired), self.pid);
        thread::spawn(move || {
            let t = Instant::now();
            while !t_stop.load(Ordering::Acquire) && t.elapsed() < delay {
                thread::sleep(Duration::from_millis(200));
            }
            if !t_stop.load(Ordering::Acquire) {
                t_fired.store(true, Ordering::Release);
                let _ = Command::new("taskkill")
                    .args(["/PID", &pid.to_string(), "/T", "/F"])
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status();
            }
        });
        Watchdog { fired, stop }
    }

    /// 等子进程退出（`wait` 放在独立线程，主线程带超时）。超时则 taskkill 兜底。
    fn wait_exit(&mut self, budget: Duration) -> bool {
        let Some(mut c) = self.inner.lock().unwrap().take() else {
            return true;
        };
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            let _ = c.wait();
            let _ = tx.send(());
        });
        if rx.recv_timeout(budget).is_ok() {
            return true;
        }
        let _ = Command::new("taskkill")
            .args(["/PID", &self.pid.to_string(), "/T", "/F"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        rx.recv_timeout(Duration::from_secs(5)).is_ok()
    }
}

impl Watchdog {
    /// 是否已经开火（强杀过子进程）。
    fn fired(&self) -> bool {
        self.fired.load(Ordering::Acquire)
    }

    fn stop(&self) {
        self.stop.store(true, Ordering::Release);
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        // panic 展开时也要收干净（拿不到锁说明 wait_exit 线程已接管该进程）
        if let Ok(mut g) = self.inner.try_lock() {
            if let Some(mut c) = g.take() {
                let _ = c.kill();
                let _ = c.wait();
            }
        } else {
            let _ = Command::new("taskkill")
                .args(["/PID", &self.pid.to_string(), "/T", "/F"])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
    }
}

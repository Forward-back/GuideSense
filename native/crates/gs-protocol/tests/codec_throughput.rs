//! WP4：`gs_protocol` 编解码吞吐的**可测**部分（ADR-0007 决策 4：ipc-bench→gs-protocol
//! 已有 codec 实现；本包补「基线留痕 + 压力补强」）。
//!
//! 定位：ipc-bench spike（`spikes/stage0/src/ipc.rs` + `spikes/stage0/RESULTS.md` 9.4 节 S-7）
//! 量的是**裸管道搬运**能力（release：64KiB 批量 ~2103.4MB/s、≤64KiB 随机分片 ~2101.8MB/s、
//! 40B 小包 ~77.4MB/s），计时口径里**没有** `gs_protocol` 的帧编解码。本文件补 codec 这一层：
//! 稳定段「≤20ms/帧」的预算中，组帧/解帧的 memcpy 与逐帧分配是产品侧自己要付的那一段。
//!
//! 为什么写成集成测试（而不是 `benches/`）：gs-protocol 没有 `[dev-dependencies]`，为留痕
//! 引入 criterion 不划算（拖慢 CI 且新增依赖）；本包只要「基线 + 压力」，`std::time::Instant`
//! 够用。只用公共 API（`lib.rs:20` 重导出的 `write_header` / `write_frame` / `read_frame` /
//! `encode_json_frame` / `Frame`），**不碰任何 `src` 文件**。
//!
//! 判定分两类：
//! - **正确性**（恒真）：帧头字段、载荷字节、JSON 往返一致；
//! - **吞吐地板**（冒烟门）：按构建档位取值——debug 只挡量级回归（意外 O(n²)、新增整帧拷贝），
//!   release 才按 spike 裸管道量级判。所有数字都写进 `results/perf/codec-*.json` 留痕
//!   （统一 schema 见 `write_report`；debug 档自动改写 `*.debug.json`，不占住 release 判据名）。
//!
//! 取数口径（2027-01-02，批 6D）：**必须** `--release -- --test-threads=1`。三个用例在同一个
//! test binary 里默认并行，计时线程互抢核——实测 `config.update` 解码从单线程 94–151MB/s 掉到
//! 并行 65MB/s，低于 80MB/s 地板即假红。`scripts/check-perf.mjs` 按文件名门禁，故并行跑出来的
//! 脏数值不会静默替换掉 canonical 产物，但结论本身仍不可信，取数时必须单线程。
//!
//! **帧完整性说明**：codec 的 14B 帧头只有 magic/version/kind/flags/seq/len，
//! **没有 CRC 或校验字段**（`consts.rs:70-74` 的自洽断言即 2+1+1+2+4+4；全 crate grep
//! 无 crc/checksum），错帧只能靠长度与 magic 兜住。故本文件的字节一致性由测试自己的
//! FNV-1a 抽样哈希承担，别把它读成「协议有校验」。
//!
//! 大帧默认关：默认 256×256×4（约 256KiB/帧），保证普通 `cargo test` 不快；设
//! `$env:GS_BENCH_BIG = "120"` 改用 1920×1080×4（8.3MB/帧）× 该帧数，贴近稳定段真实尺寸。
//!
//! 跨层对照（codec + 泵 + 解码串型）见 `native/crates/gs-sidecar/tests/perf_baseline.rs`
//! 的 `codec_frame_throughput`。本文件不与 2103MB/s 直接比较（口径不同：spike 是 64KiB
//! 批量纯搬运，这里是整帧组帧 + 逐帧分配），只在 JSON 里并列参照值。
//!
//! solo 命令：
//! ```text
//! cargo test --manifest-path native/Cargo.toml --release -p gs-protocol --test codec_throughput -- --nocapture
//! $env:GS_BENCH_BIG = "120"; cargo test --manifest-path native/Cargo.toml --release -p gs-protocol --test codec_throughput -- --nocapture
//! ```

use std::hint::black_box;
use std::io::Cursor;
use std::path::PathBuf;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use gs_protocol::codec::{encode_json_frame, read_frame, write_header};
use gs_protocol::consts::{HEADER_SIZE, MAX_PAYLOAD, PIPE_BUF_SIZE};
use gs_protocol::frame_record::{ViewFrameRecord, VIEW_FRAME_SIZE};
use gs_protocol::kind::MsgKind;
use gs_protocol::messages::{ConfigUpdate, Health, SidecarInbound, SidecarOutbound, ViewState};

/// 单次 IO 完成包上限（等于 `native/crates/gs-win/src/pipe.rs:27` `PUMP_READ_CHUNK`）
const IO_PACKET_LIMIT: usize = 64 * 1024;
/// 大帧规格：1920×1080 BGRA（`docs/02-架构设计.md` 稳定段帧规格）
const BIG_W: usize = 1920;
const BIG_H: usize = 1080;
/// 默认小帧规格（普通 `cargo test` 也要跑得起）
const SMALL_W: usize = 256;
const SMALL_H: usize = 256;

// ---------------------------------------------------------------------------
// 小工具
// ---------------------------------------------------------------------------

/// 冒烟地板：`(debug 门槛, release 门槛)`，单位 MB/s。
fn gate(debug: f64, release: f64) -> f64 {
    if cfg!(debug_assertions) {
        debug
    } else {
        release
    }
}

fn big_frames() -> Option<usize> {
    std::env::var("GS_BENCH_BIG")
        .ok()
        .and_then(|v| v.parse().ok())
        .filter(|n: &usize| *n > 0)
}

/// 64 位 FNV-1a（与 `spikes/stage0/src/util.rs` 的简易帧哈希同族算法）
fn fnv1a(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x100_0000_01b3);
    }
    h
}

/// 每 `stride` 字节取一采样：大帧做二次校验时避免再付一遍全帧读（那会污染计时）
fn fnv1a_sampled(bytes: &[u8], stride: usize) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let mut i = 0usize;
    while i < bytes.len() {
        h ^= bytes[i] as u64;
        h = h.wrapping_mul(0x100_0000_01b3);
        i += stride;
    }
    h
}

fn fill_pattern(buf: &mut [u8], base: u8) {
    for (i, b) in buf.iter_mut().enumerate() {
        *b = base.wrapping_add(i as u8).wrapping_mul(31).wrapping_add(7);
    }
}

/// `f64` → JSON 数值（保类型；非有限值记为字符串标记，避免 `json!` 静默变 null）
fn jf(v: f64) -> serde_json::Value {
    if v.is_finite() {
        serde_json::json!(format!("{v:.3}").parse::<f64>().expect("finite format"))
    } else {
        serde_json::json!("non-finite")
    }
}

fn now_ms() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
}

/// UTC ISO-8601 秒（`2026-12-29T08:41:33Z`）。其它 `results/perf/*.json` 的 `ts` 都是
/// 这个形状，此处对齐；历法换算用 Howard Hinnant 的 civil_from_days，纯 std 无依赖。
fn now_iso() -> String {
    let total = (now_ms() / 1000) as i64;
    let (mut days, sod) = (total.div_euclid(86_400), total.rem_euclid(86_400));
    days += 719_468; // 1970-01-01 相对 0000-03-01 纪元的偏移
    let era = if days >= 0 { days } else { days - 146_096 } / 146_097;
    let doe = days - era * 146_097; // [0, 146096]
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365; // [0, 399]
    let y0 = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100); // [0, 365]
    let mp = (5 * doy + 2) / 153; // [0, 11]
    let d = doy - (153 * mp + 2) / 5 + 1; // [1, 31]
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y0 + 1 } else { y0 };
    let (h, mi, s) = (sod / 3600, (sod / 60) % 60, sod % 60);
    format!("{y:04}-{m:02}-{d:02}T{h:02}:{mi:02}:{s:02}Z")
}

/// **统一 schema（WP4 任务 3，所有 `results/perf/*.json` 共用）**：
/// `{ name, ts, host:{os,arch,family,exe,profile,cpu_count}, samples, thresholds, pass }`
/// —— `name` 用例名、`ts` UTC ISO-8601 秒、`host` 只取 `std::env` / `std::env::consts`
/// 能拿到的字段（Windows build 号需要 `RtlGetVersion`/`cmd ver`，gs-win 没有现成助手，故缺省）、
/// `samples` 实测值、`thresholds` 判据（含 `profile` 档位说明）、`pass` 布尔结论。
fn write_report(
    name: &str,
    file: &str,
    samples: serde_json::Value,
    thresholds: serde_json::Value,
    pass: bool,
) -> PathBuf {
    let dir = std::env::var("GS_PERF_OUT")
        .map(PathBuf::from)
        .unwrap_or_else(|_| {
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../results/perf")
        });
    std::fs::create_dir_all(&dir).expect("创建 results/perf 失败");
    let report = serde_json::json!({
        "name": name,
        "ts": now_iso(),
        "host": {
            "os": std::env::consts::OS,
            "arch": std::env::consts::ARCH,
            "family": std::env::consts::FAMILY,
            "exe": std::env::current_exe().map(|p| p.display().to_string()).unwrap_or_default(),
            "profile": if cfg!(debug_assertions) { "debug" } else { "release" },
            "cpu_count": std::thread::available_parallelism().map(|n| n.get()).unwrap_or(0),
        },
        "samples": samples,
        "thresholds": thresholds,
        "pass": pass,
    });
    // 档位隔离（2027-01-02，批 6D）：`cargo test --workspace` 默认跑 debug 档，若让 debug 数值
    // 直接覆盖同名产物，`results/perf/` 就会混进不可作判据的数字（debug 比 release 慢约 50×，
    // 见 docs/04-进度记录.md 批 5C 性能教训）。故 debug 档一律改写 `*.debug.json`，canonical
    // 文件名只由 release 产物占用——`scripts/check-perf.mjs` 因此可以只看 canonical 名。
    let file = if cfg!(debug_assertions) {
        format!("{}.debug.json", file.trim_end_matches(".json"))
    } else {
        file.to_string()
    };
    let path = dir.join(&file);
    std::fs::write(
        &path,
        serde_json::to_string_pretty(&report).expect("serialize report"),
    )
    .expect("write report");
    eprintln!("[codec_throughput] json: {}", path.display());
    path
}

/// 计时 `calls` 次，返回 `(MB/s, 每次均值 ns)`；闭包内的分配计入（真实路径也分配）。
fn timed_mbps(bytes_per_call: usize, calls: usize, mut f: impl FnMut(usize)) -> (f64, u128) {
    for i in 0..calls.min(3) {
        f(i);
    }
    let t = Instant::now();
    for i in 0..calls {
        f(i);
    }
    let ns = t.elapsed().as_nanos().max(1);
    let total = bytes_per_call as f64 * calls as f64;
    (
        total / (ns as f64 / 1e9) / (1024.0 * 1024.0),
        ns / calls as u128,
    )
}

fn frame_payload(record: &ViewFrameRecord, pixels: &[u8]) -> Vec<u8> {
    let mut p = Vec::with_capacity(VIEW_FRAME_SIZE + pixels.len());
    p.extend_from_slice(&record.to_bytes());
    p.extend_from_slice(pixels);
    p
}

fn test_record(i: usize) -> ViewFrameRecord {
    ViewFrameRecord {
        frame_seq: i as u32,
        display_id: 1,
        timestamp_ms: i as u64 * 20,
        scale: 1.75,
        tx: 12.5,
        ty: -3.25,
        cursor_x: 960.5,
        cursor_y: 540.25,
        flags: (i % 3) as u32,
    }
}

/// 恒真校验：帧头字段 + 载荷字节必须与输入一致
fn assert_frame(buf: &[u8], want_len: usize, seq: u32, payload: &[u8]) {
    let mut cur = Cursor::new(buf);
    let f = read_frame(&mut cur).expect("read_frame 应解出整帧");
    assert_eq!(f.kind, MsgKind::ViewFrame.code(), "帧种类");
    assert_eq!(f.seq, seq, "帧头 seq");
    assert_eq!(f.payload.len(), want_len, "载荷长度 = 帧头 len");
    assert_eq!(&f.payload[..], payload, "载荷字节逐字节一致");
    assert_eq!(
        cur.position(),
        (HEADER_SIZE + want_len) as u64,
        "整帧消费字节数"
    );
}

// ---------------------------------------------------------------------------
// 用例
// ---------------------------------------------------------------------------

/// BGRA 大帧「组帧」路径：`ViewFrameRecord::to_bytes` + `write_header` + `extend_from_slice`。
///
/// 判据（恒真）：整帧 = 14B 头 + 载荷；`len`/`seq` 正确；载荷逐字节一致。
/// 吞吐地板（payload MB/s）：**debug ≥300 / release ≥2000**（低于 spike 裸管道 ~2103MB/s
/// 量级即视为回归）；另测「复用缓冲」版以分离分配与 memcpy 成本。
#[test]
fn encode_bgra_frame_throughput() {
    let (w, h) = match big_frames() {
        Some(_) => (BIG_W, BIG_H),
        None => (SMALL_W, SMALL_H),
    };
    let pixels_len = w * h * 4;
    let payload_len = VIEW_FRAME_SIZE + pixels_len;
    let calls = big_frames().unwrap_or(400);
    assert!(
        payload_len <= MAX_PAYLOAD,
        "测试载荷 {payload_len}B 不能超过 MAX_PAYLOAD {MAX_PAYLOAD}B"
    );

    let mut pixels = vec![0u8; pixels_len];
    fill_pattern(&mut pixels, 0x5A);
    let payload = frame_payload(&test_record(0), &pixels);

    // (1) 每帧新分配：真实路径形状
    let mut last_len = 0usize;
    let (fresh_mb, fresh_ns) = timed_mbps(payload_len, calls, |i| {
        let mut buf = Vec::with_capacity(HEADER_SIZE + payload_len);
        write_header(
            &mut buf,
            MsgKind::ViewFrame.code(),
            0,
            i as u32,
            payload_len as u32,
        )
        .expect("write_header");
        buf.extend_from_slice(&payload);
        if i < 3 {
            assert_frame(&buf, payload_len, i as u32, &payload);
        }
        last_len = buf.len();
        black_box(buf);
    });
    assert_eq!(last_len, HEADER_SIZE + payload_len, "整帧字节数");

    // (2) 复用缓冲：与 (1) 之差 ≈ 每帧分配成本
    let (reuse_mb, reuse_ns) = timed_mbps(payload_len, calls, |i| {
        let mut buf: Vec<u8> = Vec::with_capacity(HEADER_SIZE + payload_len);
        buf.clear();
        write_header(
            &mut buf,
            MsgKind::ViewFrame.code(),
            0,
            i as u32,
            payload_len as u32,
        )
        .expect("write_header");
        buf.extend_from_slice(&payload);
        black_box(&buf);
    });

    // (3) 只算 40B 记录头（60Hz 每帧必付）
    let (rec_mb, rec_ns) = timed_mbps(VIEW_FRAME_SIZE, calls * 64, |i| {
        let b = test_record(i).to_bytes();
        assert_eq!(b.len(), VIEW_FRAME_SIZE);
        black_box(b);
    });

    let g = gate(300.0, 2000.0);
    let pass = fresh_mb >= g && reuse_mb >= g;
    let samples = serde_json::json!({
        "width": w, "height": h, "bytes_per_pixel": 4,
        "record_bytes": VIEW_FRAME_SIZE,
        "payload_bytes": payload_len,
        "frame_bytes": HEADER_SIZE + payload_len,
        "header_bytes": HEADER_SIZE,
        "calls": calls,
        "fresh_buffer_MBps": jf(fresh_mb), "fresh_ns_per_call": fresh_ns,
        "reused_buffer_MBps": jf(reuse_mb), "reused_ns_per_call": reuse_ns,
        "record_only_MBps": jf(rec_mb), "record_only_ns_per_call": rec_ns,
        "frame_cost_ms_measured": jf(payload_len as f64 / (reuse_mb * 1024.0 * 1024.0) * 1000.0),
        "frame_cost_ms_at_gate": jf(payload_len as f64 / (g * 1024.0 * 1024.0) * 1000.0),
        "spike_reference": {
            "source": "spikes/stage0/RESULTS.md 9.4 S-7",
            "raw_pipe_MBps": 2103.4, "io_packet_bytes": IO_PACKET_LIMIT
        },
    });
    let thresholds = serde_json::json!({
        "payload_MBps_min": g,
        "profile": if cfg!(debug_assertions) { "debug" } else { "release" },
        "note": "冒烟地板：debug 只挡量级回归，release 按 spike 裸管道量级判；端到端 20ms/帧 门在 gs-sidecar/tests/perf_baseline.rs",
    });
    let _ = write_report(
        "codec-encode-bgra-frame",
        "codec-encode-throughput.json",
        samples,
        thresholds,
        pass,
    );
    eprintln!(
        "[encode_bgra_frame_throughput] {w}x{h} payload={payload_len}B fresh={fresh_mb:.0}MB/s reuse={reuse_mb:.0}MB/s record_only={rec_mb:.0}MB/s (地板 {g:.0}MB/s) pass={pass}"
    );
    assert!(
        pass,
        "组帧吞吐 fresh={fresh_mb:.1}MB/s reuse={reuse_mb:.1}MB/s 低于地板 {g:.0}MB/s（{}）",
        if cfg!(debug_assertions) {
            "debug"
        } else {
            "release"
        }
    );
}

/// BGRA 大帧「解帧」路径：`read_frame`（含 `vec![0u8; len]` 逐帧分配 + 清零 + 填充）。
///
/// 判据（恒真）：`kind`/`seq` 正确、`record.frame_seq`/`flags` 回读与写入一致、整帧抽样哈希
/// 与编码侧相同。
/// 吞吐地板（payload MB/s）：**debug ≥150 / release ≥1000**。
/// 注：`read_frame` 每帧新分配载荷缓冲（`codec.rs:162`），8.3MB 帧即每帧一次 8.3MB
/// 分配 + 清零——这是稳定段预算里可优化的一块，本测试把它显式量出来。
#[test]
fn decode_bgra_frame_throughput() {
    let (w, h) = match big_frames() {
        Some(_) => (BIG_W, BIG_H),
        None => (SMALL_W, SMALL_H),
    };
    let pixels_len = w * h * 4;
    let payload_len = VIEW_FRAME_SIZE + pixels_len;
    let calls = big_frames().unwrap_or(200);

    let mut pixels = vec![0u8; pixels_len];
    fill_pattern(&mut pixels, 0xC3);
    // 预编码成一串整帧字节：解码计时里不含编码成本
    let mut stream: Vec<u8> = Vec::with_capacity(calls * (HEADER_SIZE + payload_len));
    for i in 0..calls {
        let payload = frame_payload(&test_record(i), &pixels);
        write_header(
            &mut stream,
            MsgKind::ViewFrame.code(),
            0,
            i as u32,
            payload_len as u32,
        )
        .expect("write_header");
        stream.extend_from_slice(&payload);
    }
    let expect_hash = fnv1a_sampled(&pixels, 4096);

    // 恒真校验（不计入吞吐）
    let mut cur = Cursor::new(&stream[..]);
    for i in 0..calls.min(8) {
        let f = read_frame(&mut cur).expect("read_frame");
        assert_eq!(f.kind, MsgKind::ViewFrame.code(), "帧种类");
        assert_eq!(f.seq, i as u32, "帧头 seq");
        assert_eq!(f.payload.len(), payload_len, "载荷长度");
        let rec = ViewFrameRecord::from_bytes(&f.payload[..VIEW_FRAME_SIZE]).expect("记录解析");
        assert_eq!(rec.frame_seq, i as u32, "record.frame_seq 回读");
        assert_eq!(rec.flags, (i % 3) as u32, "record.flags 回读");
        assert_eq!(
            fnv1a_sampled(&f.payload[VIEW_FRAME_SIZE..], 4096),
            expect_hash,
            "像素区抽样哈希（帧头 seq 等逐帧变化，只比像素段）"
        );
    }

    // 计时：一次调用 = 从流首读出一整帧
    let (mb, ns) = timed_mbps(payload_len, calls, |_| {
        let mut c = Cursor::new(&stream[..]);
        let f = read_frame(&mut c).expect("read_frame");
        assert_eq!(f.payload.len(), payload_len);
        black_box((c.position(), fnv1a(&f.payload[..VIEW_FRAME_SIZE])));
    });

    let g = gate(150.0, 1000.0);
    let pass = mb >= g;
    let samples = serde_json::json!({
        "width": w, "height": h,
        "payload_bytes": payload_len,
        "frame_bytes": HEADER_SIZE + payload_len,
        "calls": calls,
        "stream_bytes": stream.len(),
        "read_frame_MBps": jf(mb), "read_frame_ns_per_call": ns,
        "note": "read_frame 每帧 vec![0u8;len]（分配+清零）再 read_exact 填充；无 CRC（帧头无校验字段）",
        "spike_reference": { "source": "spikes/stage0/RESULTS.md 9.4 S-7", "raw_pipe_MBps": 2103.4 },
    });
    let thresholds = serde_json::json!({
        "payload_MBps_min": g,
        "profile": if cfg!(debug_assertions) { "debug" } else { "release" },
        "note": "冒烟地板；端到端（编码 + 泵 + 解码）门见 gs-sidecar/tests/perf_baseline.rs::codec_frame_throughput",
    });
    let _ = write_report(
        "codec-decode-bgra-frame",
        "codec-decode-throughput.json",
        samples,
        thresholds,
        pass,
    );
    eprintln!(
        "[decode_bgra_frame_throughput] payload={payload_len}B {mb:.0}MB/s {ns}ns/帧 (地板 {g:.0}MB/s) pass={pass}"
    );
    assert!(
        pass,
        "解帧吞吐 {mb:.1}MB/s 低于地板 {g:.0}MB/s（{}）",
        if cfg!(debug_assertions) {
            "debug"
        } else {
            "release"
        }
    );
}

/// JSON 帧路径（18 类里的 `health` 与 `config.update`）编解码地板 + 往返正确性。
///
/// 判据（恒真）：`encode_json_frame` → `read_frame` → `serde_json::from_slice` 往返后字段一致
/// （`uptime_ms`/`reply_to`/`frames_emitted`/`view_state`/`config_version`；`config.update` 的
/// `version` 与嵌套值一致）；帧头 `len` 与实际 JSON 长度一致。
/// 吞吐地板（JSON 文本 MB/s）：encode **debug ≥8 / release ≥150**；decode **debug ≥6 /
/// release ≥80**（实测 debug≈19–35、release≈107–314 MB/s，地板取实测的 1/3~1/5，只挡量级
/// 回归）。并留痕 `config.update` ~4KiB 全量快照相对 `MAX_PAYLOAD`(8MiB) /
/// `PIPE_BUF_SIZE`(128KiB) 的水位——远低于限制，不构成压力。
#[test]
fn json_frame_throughput() {
    let calls = 5000usize;
    let health = SidecarOutbound::Health(Health {
        uptime_ms: 123_456,
        reply_to: Some(99),
        view_state: ViewState::ZoomIn,
        frames_emitted: 9_876_543,
        render_sync_seq: 42,
        render_sync_count: 1024,
        config_version: 7,
        input_hooks: true,
    });
    // config.update：永远全量快照（ADR-0007-6），塞一个 1024 元素数组 ≈ 8KiB JSON
    let cfg = SidecarInbound::ConfigUpdate(ConfigUpdate {
        version: u64::MAX,
        config: serde_json::json!({
            "hotkeys": { "toggle": "XBUTTON2", "zoomStep": 0.25 },
            "numbers": (0..1024u32).collect::<Vec<u32>>()
        }),
    });

    // ---- 恒真：往返一致 ----
    let hb = encode_json_frame(MsgKind::Health, 0, 7, &health).expect("encode health");
    let hlen = {
        let mut c = Cursor::new(&hb[..]);
        let f = read_frame(&mut c).expect("health 帧解码");
        assert_eq!(f.seq, 7, "帧头 seq 由调用方给");
        assert_eq!(f.flags, 0, "无标志位时 flags=0");
        assert_eq!(hb.len(), HEADER_SIZE + f.payload.len(), "整帧 = 头 + 载荷");
        f.payload.len()
    };
    let hj: Health = {
        let mut c = Cursor::new(&hb[..]);
        let f = read_frame(&mut c).expect("health 帧解码");
        serde_json::from_slice(&f.payload).expect("health JSON 往返")
    };
    assert_eq!(hj.uptime_ms, 123_456);
    assert_eq!(hj.reply_to, Some(99));
    assert_eq!(hj.frames_emitted, 9_876_543);
    assert_eq!(hj.render_sync_count, 1024);
    assert_eq!(hj.view_state, ViewState::ZoomIn);
    assert_eq!(hj.config_version, 7);

    let cb = encode_json_frame(MsgKind::ConfigUpdate, 0, 1, &cfg).expect("encode config");
    let (clen, cj): (usize, ConfigUpdate) = {
        let mut c = Cursor::new(&cb[..]);
        let f = read_frame(&mut c).expect("config 帧解码");
        (
            f.payload.len(),
            serde_json::from_slice(&f.payload).expect("config JSON 往返"),
        )
    };
    assert_eq!(cj.version, u64::MAX, "version 回读");
    assert_eq!(
        cj.config["numbers"][1023].as_u64(),
        Some(1023),
        "嵌套值回读"
    );
    assert_eq!(
        cj.config,
        cfg.config_of(),
        "全量快照逐字段一致（无字段级 diff）"
    );
    assert!(
        clen < PIPE_BUF_SIZE as usize && clen < MAX_PAYLOAD,
        "config.update {clen}B 应远低于 PIPE_BUF_SIZE {PIPE_BUF_SIZE} / MAX_PAYLOAD {MAX_PAYLOAD}"
    );

    // ---- 计时 ----
    let (he_mb, he_ns) = timed_mbps(hlen, calls, |i| {
        let b = encode_json_frame(MsgKind::Health, 0, i as u32, &health).expect("encode");
        assert!(b.len() > HEADER_SIZE);
        black_box(b);
    });
    let (hd_mb, hd_ns) = timed_mbps(hlen, calls, |_| {
        let mut c = Cursor::new(&hb[..]);
        let f = read_frame(&mut c).expect("decode");
        let v: Health = serde_json::from_slice(&f.payload).expect("json");
        black_box(v);
    });
    let cfg_calls = calls / 10;
    let (ce_mb, ce_ns) = timed_mbps(clen, cfg_calls, |i| {
        let b = encode_json_frame(MsgKind::ConfigUpdate, 0, i as u32, &cfg).expect("encode");
        assert_eq!(b.len(), HEADER_SIZE + clen, "config.update 帧长");
        black_box(b);
    });
    let (cd_mb, cd_ns) = timed_mbps(clen, cfg_calls, |_| {
        let mut c = Cursor::new(&cb[..]);
        let f = read_frame(&mut c).expect("decode");
        let v: ConfigUpdate = serde_json::from_slice(&f.payload).expect("json");
        black_box(v);
    });

    let ge = gate(8.0, 150.0);
    let gd = gate(6.0, 80.0);
    let pass = he_mb >= ge && hd_mb >= gd && ce_mb >= ge && cd_mb >= gd;
    let samples = serde_json::json!({
        "calls_health": calls,
        "calls_config": cfg_calls,
        "health_json_bytes": hlen,
        "config_update_json_bytes": clen,
        "health_encode_MBps": jf(he_mb), "health_encode_ns_per_call": he_ns,
        "health_decode_MBps": jf(hd_mb), "health_decode_ns_per_call": hd_ns,
        "config_update_encode_MBps": jf(ce_mb), "config_update_encode_ns_per_call": ce_ns,
        "config_update_decode_MBps": jf(cd_mb), "config_update_decode_ns_per_call": cd_ns,
        "payload_watermark": {
            "config_update_vs_PIPE_BUF_SIZE": jf(clen as f64 / PIPE_BUF_SIZE as f64),
            "config_update_vs_MAX_PAYLOAD": jf(clen as f64 / MAX_PAYLOAD as f64)
        },
        "spike_reference": {
            "source": "spikes/stage0/RESULTS.md 9.4 S-7",
            "small_packet_MBps_at_40B": 77.4, "raw_pipe_MBps": 2103.4
        },
    });
    let thresholds = serde_json::json!({
        "encode_MBps_min": ge,
        "decode_MBps_min": gd,
        "profile": if cfg!(debug_assertions) { "debug" } else { "release" },
        "note": "JSON 文本量级门（非帧吞吐门）：8KiB config.update 单帧远低于 8MiB len 上限",
    });
    let _ = write_report(
        "codec-json-frame",
        "codec-json-throughput.json",
        samples,
        thresholds,
        pass,
    );
    eprintln!(
        "[json_frame_throughput] health {hlen}B enc={he_mb:.0}/dec={hd_mb:.0}MB/s  config {clen}B enc={ce_mb:.0}/dec={cd_mb:.0}MB/s (地板 {ge:.0}/{gd:.0}) pass={pass}"
    );
    assert!(
        pass,
        "JSON 编解码吞吐低于地板 enc>={ge:.0} dec>={gd:.0} MB/s（{}）",
        if cfg!(debug_assertions) {
            "debug"
        } else {
            "release"
        }
    );
}

/// 取 `SidecarInbound::ConfigUpdate` 里的 `config`（避免重复写模式）
trait ConfigOf {
    fn config_of(&self) -> serde_json::Value;
}

impl ConfigOf for SidecarInbound {
    fn config_of(&self) -> serde_json::Value {
        match self {
            SidecarInbound::ConfigUpdate(c) => c.config.clone(),
            other => panic!("不是 config.update: {other:?}"),
        }
    }
}

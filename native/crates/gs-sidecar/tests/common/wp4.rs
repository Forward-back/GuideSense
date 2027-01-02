//! WP4 性能/压力测试的共用件（**不是测试 target**：cargo 只把 `tests/*.rs` 编成
//! target，`tests/<目录>/` 里的文件需要被 `#[path]` 引用才会编译）。
//!
//! 被引用方：`tests/pump_stress.rs`、`tests/perf_baseline.rs`。
//!
//! 这里集中放三样东西，避免两份文件各写一套：
//! 1. `gs_win::pipe` 库层的测试脚手架（唯一管道名、起一对 client/pump、分片写、
//!    慢消费者、伪随机与字节校验）；
//! 2. 统一的结果留痕 schema（见 `write_report`）；
//! 3. 不依赖 chrono 的时间戳与百分位计算。
//!
//! 门槛来源：docs/04-进度记录.md M1 收口 + docs/03-路线图.md P1「ipc-bench 基线对照」+
//! ADR-0007 决策 4（spikes/stage0/src/ipc.rs 的阈值来自 ARCHITECTURE §9.2.0）：
//! RTT p95 ≤ 5ms；帧稳定段 ≤ 20ms/帧；单次 IO 完成包 ≤ 64KiB。

// 共用件在两个测试 target 里各被 `#[path]` 引用一次，各自只用其中一部分。
#![allow(dead_code)]

use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use gs_protocol::codec::write_header;
use gs_protocol::consts::FLAG_REPLY;
use gs_protocol::handshake::HandshakeStatus;
use gs_protocol::kind::MsgKind;
use gs_win::pipe::{connect_pipe, PipeConn, PipeServer, Pump};

/// `shard_write` 遇到 `WouldBlock` 时的退避总预算。超预算即 panic 带诊断——
/// 背压应当恢复，不恢复就是泵停摆（本包要钉的缺陷），测试必须红而不是挂死。
const SHARD_WRITE_BUDGET: Duration = Duration::from_secs(20);

/// 同一次 `cargo test` 里并行的测试用不同管道名（pid + 进程内自增）。
static NAME_SEQ: AtomicU32 = AtomicU32::new(0);

pub fn test_pipe_name(tag: &str) -> String {
    let id = NAME_SEQ.fetch_add(1, Ordering::Relaxed);
    format!(r"\\.\pipe\gs-wp4-{}-{}-{}", tag, std::process::id(), id)
}

/// 握手 token：任意非零值即可（`PipeServer` 只比对是否相等）。
pub fn test_token(seed: u64) -> u64 {
    (seed << 32) | u64::from(std::process::id()) ^ 0x5EED_D00D
}

// ---------------------------------------------------------------------------
// 确定性的数据与分片
// ---------------------------------------------------------------------------

/// xorshift64：分片大小要“随机”但可复现（失败时能照同样序列重跑）。
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Self(seed | 1)
    }
    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
    /// `lo..=hi` 闭区间取值
    pub fn between(&mut self, lo: usize, hi: usize) -> usize {
        debug_assert!(lo <= hi);
        lo + (self.next_u64() as usize % (hi - lo + 1))
    }
}

/// 与位置相关的字节图案：任何错位/重复/丢失都会改变内容。
pub fn fill_pattern(buf: &mut [u8], base: usize) {
    for (i, b) in buf.iter_mut().enumerate() {
        let j = (base + i) as u64;
        *b = ((j.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 21) as u8) ^ ((j >> 9) as u8);
    }
}

pub fn fnv1a(bytes: &[u8]) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

/// 抽样哈希（每 `stride` 字节取一个）：大帧在 debug 构建里逐字节 FNV 会盖过被测路径本身。
pub fn fnv1a_sampled(bytes: &[u8], stride: usize) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    let mut i = 0usize;
    while i < bytes.len() {
        h ^= u64::from(bytes[i]);
        h = h.wrapping_mul(0x0100_0000_01b3);
        i += stride.max(1);
    }
    h
}

// ---------------------------------------------------------------------------
// 库层管道对：服务端 Pump（单 IO 线程泵）+ 客户端同步句柄
// ---------------------------------------------------------------------------

pub struct Harness {
    pub client: PipeConn,
    pub pump: Pump,
}

/// 起一对真管道（同进程内）：`PipeServer::accept` 在线程里等，客户端 `connect_pipe`
/// 带超时；服务端立刻 `into_pump()`。返回的 `pump` 被 drop 时 `shutdown()` 会 join 泵线程。
pub fn start_pair(tag: &str, seed: u64) -> Harness {
    let name = test_pipe_name(tag);
    let token = test_token(seed);
    let srv = PipeServer::new(name.clone(), token);
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || tx.send(srv.accept()));
    let (client, ack) = connect_pipe(&name, token, Duration::from_secs(5))
        .unwrap_or_else(|e| panic!("[{tag}] connect_pipe 失败: {e}"));
    assert_eq!(ack.status, HandshakeStatus::Ok, "[{tag}] 握手应成功");
    let conn = rx
        .recv_timeout(Duration::from_secs(5))
        .expect("accept 结果超时")
        .unwrap_or_else(|e| panic!("[{tag}] accept 失败: {e}"));
    Harness {
        client,
        pump: conn.into_pump(),
    }
}

// ---------------------------------------------------------------------------
// 分片写 + 慢消费者
// ---------------------------------------------------------------------------

#[derive(Default, Clone)]
pub struct WriteStats {
    /// 成功入队/提交的写次数（一次 = 一个 IO 完成包）
    pub shards: usize,
    /// 单个完成包的最大字节数（门槛：≤ 64KiB）
    pub max_chunk: usize,
    /// 单个完成包的最小非零字节数（0 = 未记录）：证明「确实被拆碎」而不是整块写出
    pub min_chunk: usize,
    pub bytes: usize,
    /// `PumpWriter` 队列满（>PUMP_MAX_QUEUE 条）返回 WouldBlock 的次数
    pub would_block: usize,
    /// 单次 write 耗时 ≥1ms 的次数：真阻塞的证据（管道/环满）
    pub blocked_writes: usize,
    pub max_write_us: u128,
    pub elapsed_ms: u128,
}

/// 把一帧的载荷按 `lo..=hi` 随机分片写出（先写 14B 帧头）。
/// 对 `PumpWriter` 与同步 `PipeConn` 通用；WouldBlock 按 1ms 退避重试。
///
/// 退避有总预算（`SHARD_WRITE_BUDGET`）：泵不推进时必须 panic 出诊断，
/// 绝不让测试把 `cargo test` 挂死（本项目吃过 2h47m 挂起的亏）。
pub fn shard_write<W: Write>(
    w: &mut W,
    kind: MsgKind,
    seq: u32,
    payload: &[u8],
    rng: &mut Rng,
    lo: usize,
    hi: usize,
) -> WriteStats {
    let t0 = Instant::now();
    let mut s = WriteStats {
        bytes: payload.len(),
        ..Default::default()
    };
    write_header(w, kind.code(), 0, seq, payload.len() as u32)
        .unwrap_or_else(|e| panic!("write_header 失败: {e}"));
    let mut i = 0usize;
    while i < payload.len() {
        let n = rng.between(lo, hi).min(payload.len() - i);
        let t = Instant::now();
        match w.write(&payload[i..i + n]) {
            Ok(k) => {
                let d = t.elapsed().as_micros();
                s.max_write_us = s.max_write_us.max(d);
                if d >= 1000 {
                    s.blocked_writes += 1;
                }
                s.shards += 1;
                s.max_chunk = s.max_chunk.max(k);
                if k > 0 && (s.min_chunk == 0 || k < s.min_chunk) {
                    s.min_chunk = k;
                }
                assert_ne!(k, 0, "write 返回 0 字节（不应发生）");
                i += k;
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                s.would_block += 1;
                if t0.elapsed() > SHARD_WRITE_BUDGET {
                    panic!(
                        "分片写背压未在 {:?} 预算内恢复：已写 {i}/{}B（{} 片），would_block 退避 {} 次",
                        SHARD_WRITE_BUDGET,
                        s.bytes,
                        s.shards,
                        s.would_block
                    );
                }
                thread::sleep(Duration::from_millis(1));
            }
            Err(e) => panic!("分片写在第 {i} 字节失败: {e}"),
        }
    }
    s.elapsed_ms = t0.elapsed().as_millis();
    s
}

#[derive(Default, Clone)]
pub struct ReadStats {
    pub reads: usize,
    pub bytes: u64,
    pub max_read_us: u128,
}

/// 慢消费者：每次 `read` 最多要 `chunk` 字节，并在返回后睡 `pause`。
/// 用它把「读侧故意慢」注入到 `read_frame`，从而制造真实背压。
pub struct SlowReader<R: Read> {
    pub inner: R,
    pub chunk: usize,
    pub pause: Duration,
    pub stats: ReadStats,
}

impl<R: Read> Read for SlowReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = buf.len().min(self.chunk);
        let t = Instant::now();
        let got = self.inner.read(&mut buf[..n])?;
        self.stats.reads += 1;
        self.stats.bytes += got as u64;
        self.stats.max_read_us = self.stats.max_read_us.max(t.elapsed().as_micros());
        if !self.pause.is_zero() {
            thread::sleep(self.pause);
        }
        Ok(got)
    }
}

/// echo 服务端：把收到的每帧原样回发（加 `FLAG_REPLY`），收到带 `FLAG_REPLY` 的
/// 哨兵帧就退出。库层没有 Ping/Pong 帧种类（ADR-0007 帧目录 18 类里没有），
/// 性能门禁用它做回环，见 WP4 报告。
pub fn spawn_echo(
    reader: Box<gs_win::pipe::RingReader>,
    writer: gs_win::pipe::PumpWriter,
) -> thread::JoinHandle<usize> {
    thread::spawn(move || {
        let mut rx = reader;
        let mut tx = writer;
        let mut n = 0usize;
        while let Ok(f) = gs_protocol::read_frame(&mut rx) {
            if f.flags & FLAG_REPLY != 0 {
                break; // 结束哨兵
            }
            if gs_protocol::write_frame(&mut tx, MsgKind::ViewFrame, FLAG_REPLY, f.seq, &f.payload)
                .is_err()
            {
                break;
            }
            n += 1;
        }
        n
    })
}

// ---------------------------------------------------------------------------
// 统一的结果留痕 schema
// ---------------------------------------------------------------------------

/// 仓库根：`native/crates/gs-sidecar` 往上三级（可用 `GS_PERF_OUT` 覆盖输出目录）。
pub fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("..")
}

/// 统一 schema（WP4 任务 3）：
/// `{name, ts, host:{os,arch,profile,computer,os_build?,cpus}, samples, thresholds, pass}`
/// - `samples`：各项测量值（数组或分场景对象），是留痕的主体；
/// - `thresholds`：与 `samples` 同键的判据值，便于人眼与脚本对照；
/// - `pass`：由被测代码算出的布尔（不是硬编码 true）；失败时测试会先 panic，
///   所以落盘的 JSON 只描述「跑完且达标」的样本。
///
/// `host.os_build` 只填 `OS` 环境变量：拿真实 build 号要 `RtlGetVersion`，
/// gs-win 未导出该助手（gs-win 是他人文件，不改）——已记入 WP4 报告。
pub fn write_report(
    name: &str,
    file: &str,
    samples: serde_json::Value,
    thresholds: serde_json::Value,
    pass: bool,
) -> PathBuf {
    let dir = match std::env::var("GS_PERF_OUT") {
        Ok(v) => PathBuf::from(v),
        Err(_) => repo_root().join("results").join("perf"),
    };
    std::fs::create_dir_all(&dir).unwrap_or_else(|e| panic!("创建 {} 失败: {e}", dir.display()));
    let path = dir.join(file);
    let doc = serde_json::json!({
        "name": name,
        "ts": now_iso8601(),
        "host": host_info(),
        "samples": samples,
        "thresholds": thresholds,
        "pass": pass,
    });
    let text = serde_json::to_string_pretty(&doc).expect("JSON 序列化");
    std::fs::write(&path, format!("{text}\n"))
        .unwrap_or_else(|e| panic!("写 {} 失败: {e}", path.display()));
    path
}

/// 自动门禁用：默认不写盘（跑一次改一次工作树），设 `GS_PERF_JSON=1` 才留痕。
pub fn maybe_write_report(
    name: &str,
    file: &str,
    samples: serde_json::Value,
    thresholds: serde_json::Value,
    pass: bool,
) -> Option<PathBuf> {
    if std::env::var("GS_PERF_JSON").is_err() {
        return None;
    }
    // 档位隔离（批 6D，同 gs-protocol/tests/codec_throughput.rs 的 write_report）：debug 档数值
    // 不得占住 canonical 产物名（慢约 50×），一律加 `.debug` 后缀，让 `scripts/check-perf.mjs`
    // 能按文件名直接筛掉不可判据的产物。
    let suffixed = if cfg!(debug_assertions) {
        format!("{}.debug.json", file.trim_end_matches(".json"))
    } else {
        file.to_string()
    };
    Some(write_report(name, &suffixed, samples, thresholds, pass))
}

pub fn host_info() -> serde_json::Value {
    serde_json::json!({
        "os": std::env::consts::OS,
        "arch": std::env::consts::ARCH,
        "profile": if cfg!(debug_assertions) { "debug" } else { "release" },
        "computer": std::env::var("COMPUTERNAME").unwrap_or_else(|_| "unknown".into()),
        "os_build": std::env::var("OS").ok(),
        "cpus": thread::available_parallelism().map(|n| n.get()).unwrap_or(0),
    })
}

/// ISO-8601 UTC 秒级时间戳（不引 chrono）。
pub fn now_iso8601() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64;
    let days = secs.div_euclid(86_400);
    let sod = secs.rem_euclid(86_400);
    let (y, m, d) = civil_from_days(days);
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z",
        y,
        m,
        d,
        sod / 3600,
        (sod / 60) % 60,
        sod % 60
    )
}

/// Howard Hinnant 的 civil_from_days（公历 proleptic，days 以 1970-01-01 为 0）。
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// 百分位：索引 `round((n-1)·p)`（**与 spike `src/util.rs::stats` 同法**，
/// 这样 `results/perf/*.json` 的数字可以和 `spikes/stage0/RESULTS.md` 9.4 的
/// S-7 数字直接对照，不要换成最近秩法）。
pub fn percentile_us(samples: &[u64], p: f64) -> f64 {
    if samples.is_empty() {
        return 0.0;
    }
    let mut v = samples.to_vec();
    v.sort_unstable();
    let n = v.len();
    let idx = (((n as f64) - 1.0) * (p / 100.0)).round() as usize;
    v[idx.min(n - 1)] as f64
}

pub fn mean_us(samples: &[u64]) -> f64 {
    if samples.is_empty() {
        return 0.0;
    }
    samples.iter().map(|&x| x as f64).sum::<f64>() / samples.len() as f64
}

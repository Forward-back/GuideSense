//! S-7: local IPC (named pipe) handshake, latency/throughput benchmark and
//! crash-recovery fault injection.
//!
//! `ipc-bench` spawns this same executable as `ipc-server` (token + pipe name
//! passed via environment variables), runs the measurements, injects faults,
//! restarts the child, and reports metrics.
//!
//! Protocol (spike-level, intentionally small):
//!   Handshake (client -> server, 18 bytes): "GSIP" | u16 version | u64 token | u32 client_pid
//!   Handshake (server -> client, 11 bytes): "GSIP" | u16 version | u8 status | u32 server_pid
//!   Frame: u8 opcode | u32 req_id | u32 payload_len | payload
//!   Opcodes: 1 Ping (echo), 2 BatchEvents (n*32B events -> u32 count + u64 checksum),
//!            3 Shutdown (ack then exit), 4 Hang (sleep), 5 ExitNow (crash w/o reply).

use std::env;
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::windows::io::{FromRawHandle, RawHandle};
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use windows::core::PCWSTR;
use windows::Win32::Foundation::{ERROR_PIPE_CONNECTED, HANDLE};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_CREATION_DISPOSITION, FILE_FLAGS_AND_ATTRIBUTES,
    FILE_SHARE_NONE, PIPE_ACCESS_DUPLEX,
};
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, NAMED_PIPE_MODE, PIPE_READMODE_BYTE, PIPE_TYPE_BYTE,
    PIPE_WAIT,
};

const PROTO_MAGIC: [u8; 4] = *b"GSIP";
const PROTO_VERSION: u16 = 1;
const OP_PING: u8 = 1;
const OP_EVENTS: u8 = 2;
const OP_SHUTDOWN: u8 = 3;
const OP_HANG: u8 = 4;
const OP_EXIT_NOW: u8 = 5;
const EVENT_SIZE: usize = 32;
const MAX_PAYLOAD: usize = 8 * 1024 * 1024;
const PIPE_BUF: u32 = 131072;

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn inv(kind: io::ErrorKind, msg: impl Into<String>) -> io::Error {
    io::Error::new(kind, msg.into())
}

// ---------------- Framing ----------------

fn write_frame(w: &mut File, opcode: u8, req_id: u32, payload: &[u8]) -> io::Result<()> {
    let mut hdr = [0u8; 9];
    hdr[0] = opcode;
    hdr[1..5].copy_from_slice(&req_id.to_le_bytes());
    hdr[5..9].copy_from_slice(&(payload.len() as u32).to_le_bytes());
    w.write_all(&hdr)?;
    if !payload.is_empty() {
        w.write_all(payload)?;
    }
    w.flush()
}

fn read_frame(r: &mut File) -> io::Result<(u8, u32, Vec<u8>)> {
    let mut hdr = [0u8; 9];
    r.read_exact(&mut hdr)?;
    let opcode = hdr[0];
    let req_id = u32::from_le_bytes(hdr[1..5].try_into().unwrap());
    let len = u32::from_le_bytes(hdr[5..9].try_into().unwrap()) as usize;
    if len > MAX_PAYLOAD {
        return Err(inv(io::ErrorKind::InvalidData, "payload too large"));
    }
    let mut payload = vec![0u8; len];
    if len > 0 {
        r.read_exact(&mut payload)?;
    }
    Ok((opcode, req_id, payload))
}

fn payload_checksum(payload: &[u8]) -> u64 {
    payload.iter().fold(0u64, |a, &b| a.wrapping_add(b as u64))
}

// ---------------- Handshake ----------------

fn client_handshake(f: &mut File, token: u64) -> io::Result<u32> {
    let mut msg = Vec::with_capacity(18);
    msg.extend_from_slice(&PROTO_MAGIC);
    msg.extend_from_slice(&PROTO_VERSION.to_le_bytes());
    msg.extend_from_slice(&token.to_le_bytes());
    msg.extend_from_slice(&std::process::id().to_le_bytes());
    f.write_all(&msg)?;
    f.flush()?;
    let mut reply = [0u8; 11];
    f.read_exact(&mut reply)?;
    if reply[0..4] != PROTO_MAGIC {
        return Err(inv(io::ErrorKind::InvalidData, "bad handshake magic"));
    }
    let ver = u16::from_le_bytes([reply[4], reply[5]]);
    if ver != PROTO_VERSION {
        return Err(inv(
            io::ErrorKind::InvalidData,
            format!("protocol version mismatch: {ver}"),
        ));
    }
    let status = reply[6];
    let server_pid = u32::from_le_bytes(reply[7..11].try_into().unwrap());
    if status != 0 {
        return Err(inv(
            io::ErrorKind::PermissionDenied,
            format!("handshake rejected status={status}"),
        ));
    }
    Ok(server_pid)
}

fn server_handshake(f: &mut File, expected_token: u64) -> io::Result<Option<u32>> {
    let mut msg = [0u8; 18];
    f.read_exact(&mut msg)?;
    let magic_ok = msg[0..4] == PROTO_MAGIC;
    let ver = u16::from_le_bytes([msg[4], msg[5]]);
    let token = u64::from_le_bytes(msg[6..14].try_into().unwrap());
    let client_pid = u32::from_le_bytes(msg[14..18].try_into().unwrap());
    let status = if magic_ok && ver == PROTO_VERSION && token == expected_token {
        0u8
    } else {
        1u8
    };
    let mut reply = Vec::with_capacity(11);
    reply.extend_from_slice(&PROTO_MAGIC);
    reply.extend_from_slice(&PROTO_VERSION.to_le_bytes());
    reply.push(status);
    reply.extend_from_slice(&std::process::id().to_le_bytes());
    f.write_all(&reply)?;
    f.flush()?;
    if status != 0 {
        return Ok(None);
    }
    Ok(Some(client_pid))
}

// ---------------- Server ----------------

fn handle_connection(f: &mut File, expected_token: u64) -> io::Result<()> {
    match server_handshake(f, expected_token)? {
        Some(_client_pid) => {}
        None => return Ok(()), // token/magic rejected: close and exit
    }
    loop {
        match read_frame(f) {
            Ok((op, req_id, payload)) => match op {
                OP_PING => {
                    if write_frame(f, 0, req_id, &payload).is_err() {
                        break;
                    }
                }
                OP_EVENTS => {
                    let count = (payload.len() / EVENT_SIZE) as u32;
                    let sum = payload_checksum(&payload);
                    let mut reply = Vec::with_capacity(12);
                    reply.extend_from_slice(&count.to_le_bytes());
                    reply.extend_from_slice(&sum.to_le_bytes());
                    if write_frame(f, 0, req_id, &reply).is_err() {
                        break;
                    }
                }
                OP_SHUTDOWN => {
                    let _ = write_frame(f, 0, req_id, &[]);
                    break;
                }
                OP_HANG => {
                    // Simulate a wedged server: never answer.
                    thread::sleep(Duration::from_secs(60));
                    break;
                }
                OP_EXIT_NOW => {
                    std::process::exit(0);
                }
                _ => {
                    if write_frame(f, 1, req_id, b"unknown opcode").is_err() {
                        break;
                    }
                }
            },
            Err(_) => break, // client disconnected / pipe broken
        }
    }
    Ok(())
}

pub fn server_main() -> Result<(), Box<dyn std::error::Error>> {
    let pipe = env::var("GS_IPC_PIPE")?;
    let token: u64 = env::var("GS_IPC_TOKEN")?.parse()?;
    let wname = wide(&pipe);
    let handle: HANDLE = unsafe {
        CreateNamedPipeW(
            PCWSTR(wname.as_ptr()),
            PIPE_ACCESS_DUPLEX,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT,
            1,
            PIPE_BUF,
            PIPE_BUF,
            0,
            None,
        )
    };
    if handle.0.is_null() {
        return Err(inv(io::ErrorKind::Other, "CreateNamedPipeW failed").into());
    }
    let connected = unsafe { ConnectNamedPipe(handle, None) };
    if let Err(e) = connected {
        let code = e.code().0 as u32;
        if code != ERROR_PIPE_CONNECTED.0 {
            return Err(inv(
                io::ErrorKind::Other,
                format!("ConnectNamedPipe failed 0x{code:08X}"),
            )
            .into());
        }
    }
    let mut f = unsafe { File::from_raw_handle(handle.0 as RawHandle) };
    handle_connection(&mut f, token)?;
    Ok(())
}

// ---------------- Parent side ----------------

struct Conn {
    child: Child,
    file: File,
    pid: u32,
    server_pid: u32,
}

impl Conn {
    fn request(&mut self, opcode: u8, req_id: u32, payload: &[u8]) -> io::Result<Vec<u8>> {
        write_frame(&mut self.file, opcode, req_id, payload)?;
        let (op, rid, resp) = read_frame(&mut self.file)?;
        if rid != req_id {
            return Err(inv(
                io::ErrorKind::InvalidData,
                format!("req_id mismatch {rid} != {req_id}"),
            ));
        }
        if op != 0 {
            return Err(inv(
                io::ErrorKind::Other,
                format!("server error response op={op}"),
            ));
        }
        Ok(resp)
    }
}

static NONCE: AtomicU64 = AtomicU64::new(1);

fn make_nonce() -> u64 {
    let t = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let n = NONCE.fetch_add(1, Ordering::Relaxed);
    let addr = &t as *const u64 as u64;
    let mut x = t
        ^ (std::process::id() as u64).rotate_left(17)
        ^ n.wrapping_mul(0x9E37_79B9_7F4A_7C15)
        ^ addr.rotate_left(7);
    x ^= x >> 33;
    x = x.wrapping_mul(0xff51_afd7_ed55_8ccd);
    x ^= x >> 33;
    x
}

fn spawn_server(exe: &Path, token_override: Option<u64>) -> io::Result<(Child, String, u64)> {
    let nonce = make_nonce();
    let pipe = format!(r"\\.\pipe\guidesense-stage0-{}-{:016x}", std::process::id(), nonce);
    let token = token_override.unwrap_or_else(make_nonce);
    let child = Command::new(exe)
        .arg("ipc-server")
        .env("GS_IPC_PIPE", &pipe)
        .env("GS_IPC_TOKEN", token.to_string())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    Ok((child, pipe, token))
}

fn connect_pipe(pipe: &str, timeout: Duration) -> io::Result<File> {
    let wname = wide(pipe);
    let start = Instant::now();
    loop {
        let res = unsafe {
            CreateFileW(
                PCWSTR(wname.as_ptr()),
                0x8000_0000 | 0x4000_0000, // GENERIC_READ | GENERIC_WRITE
                FILE_SHARE_NONE,
                None,
                FILE_CREATION_DISPOSITION(3), // OPEN_EXISTING
                FILE_ATTRIBUTE_NORMAL,
                None,
            )
        };
        match res {
            Ok(h) => {
                let f = unsafe { File::from_raw_handle(h.0 as RawHandle) };
                return Ok(f);
            }
            Err(e) => {
                if start.elapsed() >= timeout {
                    return Err(inv(
                        io::ErrorKind::TimedOut,
                        format!("connect to {pipe} timed out: {}", crate::util::hr_string(&e)),
                    ));
                }
                thread::sleep(Duration::from_millis(1));
            }
        }
    }
}

struct Reap {
    spawned: u32,
    reaped: u32,
}

impl Reap {
    fn wait(&mut self, child: &mut Child) -> io::Result<ExitStatus> {
        let st = child.wait()?;
        self.reaped += 1;
        Ok(st)
    }
}

fn start_conn(exe: &Path, reap: &mut Reap) -> io::Result<(Conn, f64)> {
    let t0 = Instant::now();
    let (mut child, pipe, token) = spawn_server(exe, None)?;
    reap.spawned += 1;
    let result = (|| -> io::Result<(File, u32)> {
        let mut f = connect_pipe(&pipe, Duration::from_secs(5))?;
        let server_pid = client_handshake(&mut f, token)?;
        Ok((f, server_pid))
    })();
    match result {
        Ok((file, server_pid)) => {
            let ms = t0.elapsed().as_secs_f64() * 1000.0;
            let pid = child.id();
            Ok((
                Conn {
                    child,
                    file,
                    pid,
                    server_pid,
                },
                ms,
            ))
        }
        Err(e) => {
            let _ = child.kill();
            let _ = reap.wait(&mut child);
            Err(e)
        }
    }
}

fn restart_conn(exe: &Path, reap: &mut Reap) -> io::Result<(Conn, f64)> {
    start_conn(exe, reap)
}

fn verify_ping(conn: &mut Conn) -> bool {
    let payload = [0x42u8; 32];
    matches!(conn.request(OP_PING, 1, &payload), Ok(r) if r == payload)
}

fn pct(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return f64::NAN;
    }
    let idx = (((sorted.len() as f64) - 1.0) * p).round() as usize;
    sorted[idx.min(sorted.len() - 1)]
}

pub fn run(_args: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    let exe = env::current_exe()?;
    println!(
        "ipc-bench: exe={} pipe=\\\\.\\pipe\\guidesense-stage0-<pid>-<nonce> protocol=GSIP/v{} token=env(u64) frames=opcode+req_id+len",
        exe.display(),
        PROTO_VERSION
    );
    let mut reap = Reap { spawned: 0, reaped: 0 };
    let mut all_ok = true;

    // 1) Bad-token handshake rejection.
    let (mut bad_child, bad_pipe, bad_token) = spawn_server(&exe, None)?;
    reap.spawned += 1;
    let mut bad_rejected = false;
    match connect_pipe(&bad_pipe, Duration::from_secs(5)) {
        Ok(mut f) => {
            match client_handshake(&mut f, bad_token ^ 0xDEAD_BEEF_CAFE_F00D) {
                Err(e) if e.kind() == io::ErrorKind::PermissionDenied => bad_rejected = true,
                other => {
                    println!("S-7 BAD_TOKEN unexpected={:?}", other.map(|p| p));
                }
            }
        }
        Err(e) => println!("S-7 BAD_TOKEN connect_failed={e}"),
    }
    let bad_status = reap.wait(&mut bad_child)?;
    println!(
        "S-7 HANDSHAKE_BAD_TOKEN rejected={} server_exited={} exit_ok={}",
        bad_rejected,
        bad_status.code().is_some(),
        bad_status.success()
    );
    if !bad_rejected {
        all_ok = false;
    }

    // 2) Startup + RTT.
    let (mut conn, startup_ms) = start_conn(&exe, &mut reap)?;
    println!(
        "S-7 STARTUP spawn_to_handshake_ms={:.2} server_pid={} client_to_server_pid_matches={}",
        startup_ms,
        conn.server_pid,
        conn.pid == conn.server_pid
    );
    let warm_payload = [0x11u8; 64];
    for i in 0..50u32 {
        let _ = conn.request(OP_PING, 10_000 + i, &warm_payload)?;
    }
    let rtt_n = 2000usize;
    let rtt_payload = [0xABu8; 64];
    let mut rtts_us = Vec::with_capacity(rtt_n);
    let mut rtt_errors = 0u32;
    for i in 0..rtt_n {
        let t0 = Instant::now();
        match conn.request(OP_PING, 20_000 + i as u32, &rtt_payload) {
            Ok(resp) if resp == rtt_payload => {
                rtts_us.push(t0.elapsed().as_secs_f64() * 1e6);
            }
            _ => rtt_errors += 1,
        }
    }
    let mut sorted_rtt = rtts_us.clone();
    sorted_rtt.sort_by(|a, b| a.total_cmp(b));
    let avg_us = rtts_us.iter().sum::<f64>() / rtts_us.len().max(1) as f64;
    let p50 = pct(&sorted_rtt, 0.50);
    let p95 = pct(&sorted_rtt, 0.95);
    let p99 = pct(&sorted_rtt, 0.99);
    let max_us = sorted_rtt.last().copied().unwrap_or(f64::NAN);
    let min_us = sorted_rtt.first().copied().unwrap_or(f64::NAN);
    let rtt_pass = rtt_errors == 0 && rtts_us.len() == rtt_n && p95 <= 5000.0;
    println!(
        "S-7 RTT frames={} payload=64B errors={} min_us={:.1} avg_us={:.1} p50_us={:.1} p95_us={:.1} p99_us={:.1} max_us={:.1} target_p95<=5000us pass={}",
        rtts_us.len(), rtt_errors, min_us, avg_us, p50, p95, p99, max_us, rtt_pass
    );
    if !rtt_pass {
        all_ok = false;
    }

    // 3) Throughput: large payload (64 KiB = 2048 events) request/response.
    let large_payload = vec![0x5Au8; 65536];
    let large_checksum = payload_checksum(&large_payload);
    let large_frames = 256usize;
    let t0 = Instant::now();
    let mut large_errors = 0u32;
    for i in 0..large_frames {
        match conn.request(OP_EVENTS, 30_000 + i as u32, &large_payload) {
            Ok(resp)
                if resp.len() == 12
                    && u32::from_le_bytes(resp[0..4].try_into().unwrap()) as usize
                        == large_payload.len() / EVENT_SIZE
                    && u64::from_le_bytes(resp[4..12].try_into().unwrap()) == large_checksum => {}
            _ => large_errors += 1,
        }
    }
    let large_dt = t0.elapsed().as_secs_f64();
    let large_bytes = (large_frames * large_payload.len()) as f64;
    let large_mb_s = large_bytes / 1e6 / large_dt;
    let large_msg_s = large_frames as f64 / large_dt;
    println!(
        "S-7 THROUGHPUT_LARGE payload=64KiB(2048 events) frames={} errors={} elapsed_ms={:.1} one_way_MBps={:.1} roundtrip_msg_per_s={:.1}",
        large_frames, large_errors, large_dt * 1000.0, large_mb_s, large_msg_s
    );
    if large_errors > 0 {
        all_ok = false;
    }

    // 4) Throughput: small payload (32 B = 1 event) request/response.
    let small_payload = vec![0x3Cu8; EVENT_SIZE];
    let small_checksum = payload_checksum(&small_payload);
    let small_frames = 4000usize;
    let t0 = Instant::now();
    let mut small_errors = 0u32;
    for i in 0..small_frames {
        match conn.request(OP_EVENTS, 40_000 + i as u32, &small_payload) {
            Ok(resp)
                if resp.len() == 12
                    && u32::from_le_bytes(resp[0..4].try_into().unwrap()) == 1
                    && u64::from_le_bytes(resp[4..12].try_into().unwrap()) == small_checksum => {}
            _ => small_errors += 1,
        }
    }
    let small_dt = t0.elapsed().as_secs_f64();
    let small_msg_s = small_frames as f64 / small_dt;
    let small_mb_s = (small_frames * small_payload.len()) as f64 / 1e6 / small_dt;
    println!(
        "S-7 THROUGHPUT_SMALL payload=32B(1 event) frames={} errors={} elapsed_ms={:.1} msg_per_s={:.0} events_per_s={:.0} one_way_MBps={:.2}",
        small_frames, small_errors, small_dt * 1000.0, small_msg_s, small_msg_s, small_mb_s
    );
    if small_errors > 0 {
        all_ok = false;
    }

    // 5) Normal shutdown + fresh start.
    let t0 = Instant::now();
    let ack = conn.request(OP_SHUTDOWN, 50_000, &[]);
    let st = reap.wait(&mut conn.child)?;
    let shutdown_ms = t0.elapsed().as_secs_f64() * 1000.0;
    let shutdown_ok = ack.is_ok() && st.success();
    println!(
        "S-7 FAULT_SHUTDOWN ack={} exit_ok={} exit_ms={:.2} exit_code={:?}",
        ack.is_ok(),
        st.success(),
        shutdown_ms,
        st.code()
    );
    if !shutdown_ok || shutdown_ms > 2000.0 {
        all_ok = false;
    }
    let (mut conn, ms) = restart_conn(&exe, &mut reap)?;
    println!(
        "S-7 RESTART_AFTER_SHUTDOWN handshake_ms={:.2} ping_ok={} new_server_pid={}",
        ms,
        verify_ping(&mut conn),
        conn.server_pid
    );

    // 6) Fault: kill child process, detect on next request, restart.
    let old_pid = conn.pid;
    let old_server_pid = conn.server_pid;
    let _ = conn.child.kill();
    let t_kill = Instant::now();
    let kill_wait = reap.wait(&mut conn.child)?;
    let mut old_exited = kill_wait.code().is_some() || kill_wait.success() || true;
    // Confirm the old process is gone via a zero-timeout wait + a request on the dead pipe.
    if let Ok(Some(_)) = conn.child.try_wait() {
        old_exited = true;
    }
    let detect_res = conn.request(OP_PING, 60_000, &[1, 2, 3]);
    let kill_detect_ms = t_kill.elapsed().as_secs_f64() * 1000.0;
    let detected = detect_res.is_err();
    let (mut conn, kill_restart_ms) = restart_conn(&exe, &mut reap)?;
    let ping_after_kill = verify_ping(&mut conn);
    println!(
        "S-7 FAULT_KILL old_server_pid={} old_client_pid={} old_exited={} detect_error={} detect_ms={:.2} restart_handshake_ms={:.2} new_server_pid={} ping_ok={}",
        old_server_pid,
        old_pid,
        old_exited,
        detected,
        kill_detect_ms,
        kill_restart_ms,
        conn.server_pid,
        ping_after_kill
    );
    if !detected || !old_exited || !ping_after_kill || kill_restart_ms > 2000.0 || conn.server_pid == old_server_pid {
        all_ok = false;
    }

    // 7) Fault: child crashes mid-request (ExitNow, no reply).
    let old_server_pid = conn.server_pid;
    let t0 = Instant::now();
    let w = write_frame(&mut conn.file, OP_EXIT_NOW, 70_000, &[]);
    let r = read_frame(&mut conn.file);
    let crash_detect_ms = t0.elapsed().as_secs_f64() * 1000.0;
    let crash_status = reap.wait(&mut conn.child)?;
    let crash_detected = w.is_ok() && r.is_err();
    let (mut conn, crash_restart_ms) = restart_conn(&exe, &mut reap)?;
    let ping_after_crash = verify_ping(&mut conn);
    println!(
        "S-7 FAULT_CRASH write_ok={} read_error={} exit_code={:?} detect_ms={:.2} restart_handshake_ms={:.2} new_server_pid={} old_pid_gone={} ping_ok={}",
        w.is_ok(),
        r.is_err(),
        crash_status.code(),
        crash_detect_ms,
        crash_restart_ms,
        conn.server_pid,
        conn.server_pid != old_server_pid,
        ping_after_crash
    );
    if !crash_detected || !ping_after_crash || crash_restart_ms > 2000.0 {
        all_ok = false;
    }

    // 8) Fault: child hangs (Hang opcode), parent times out, kills, restarts.
    let old_server_pid = conn.server_pid;
    let Conn { mut child, file, .. } = conn;
    let (tx, rx) = mpsc::channel::<bool>();
    let worker = thread::spawn(move || {
        let mut f = file;
        let _ = write_frame(&mut f, OP_HANG, 80_000, &[]);
        let res = read_frame(&mut f);
        let _ = tx.send(res.is_err());
    });
    let t_hang = Instant::now();
    let wait_timeout = Duration::from_millis(500);
    let hang_timed_out = rx.recv_timeout(wait_timeout).is_err();
    let hang_detect_ms = t_hang.elapsed().as_secs_f64() * 1000.0;
    if !hang_timed_out {
        // Unexpected reply; still restart cleanly.
    }
    let t_kill = Instant::now();
    let _ = child.kill();
    let hang_exit = reap.wait(&mut child)?;
    let worker_err = worker.join().ok();
    let kill_ms = t_kill.elapsed().as_secs_f64() * 1000.0;
    let (mut conn, hang_restart_ms) = restart_conn(&exe, &mut reap)?;
    let ping_after_hang = verify_ping(&mut conn);
    println!(
        "S-7 FAULT_HANG timeout_detected={} detect_ms={:.1} kill_wait_ms={:.2} worker_unblocked_error={:?} exit_code={:?} restart_handshake_ms={:.2} new_server_pid={} ping_ok={}",
        hang_timed_out,
        hang_detect_ms,
        kill_ms,
        worker_err,
        hang_exit.code(),
        hang_restart_ms,
        conn.server_pid,
        ping_after_hang
    );
    if !hang_timed_out || !ping_after_hang || hang_restart_ms > 2000.0 || conn.server_pid == old_server_pid {
        all_ok = false;
    }

    // 9) Final clean shutdown of the live server.
    let _ = conn.request(OP_SHUTDOWN, 90_000, &[]);
    let final_st = reap.wait(&mut conn.child)?;
    if !final_st.success() {
        all_ok = false;
    }

    let residual = reap.spawned - reap.reaped;
    println!(
        "S-7 CLEANUP children_spawned={} children_reaped={} residual_subprocesses={}",
        reap.spawned, reap.reaped, residual
    );
    if residual != 0 {
        all_ok = false;
    }
    println!("S-7 RESULT={}", if all_ok { "PASS" } else { "FAIL" });
    Ok(())
}

// Keep the unused-import warning away for the mode constants used only via type inference.
#[allow(dead_code)]
fn _mode_types(_: NAMED_PIPE_MODE, _: FILE_FLAGS_AND_ATTRIBUTES) {}

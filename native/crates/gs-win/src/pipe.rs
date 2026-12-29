//! 命名管道传输（迁移自 spikes/stage0/src/ipc.rs 的 S-7 已验证代码，泛化 + 加 ACL）。
//!
//! 模式分工（§9.2.0，2026-12-29 overlapped 重写）：
//! - **服务端**：管道实例以 `FILE_FLAG_OVERLAPPED` 创建；握手（accept）用事件阻塞
//!   单线程完成，握手后句柄**只能**经 `ServerConn::into_pump()` 由单 IO 线程泵读/写。
//!   其它线程一律通过 `RingReader`（impl Read）与 `PumpWriter`（impl Write，只入队）
//!   间接 I/O，杜绝“同一实例并发同步读/写互卡”（pipe.rs 旧复现用例的根因）。
//! - **客户端**（Electron TS 侧 / 集成测试）：`connect_pipe` 打开的是同步句柄，
//!   维持 std Read/Write 旧行为，不受服务端 overlapped 化影响。
//!
//! 传输层握手（GSIP，§9.1 之外的 18B/11B 前导帧，spike 原格式）：
//!   client→server `"GSIP" | u16 version | u64 token | u32 client_pid`（18B）
//!   server→client `"GSIP" | u16 version | u8 status | u32 server_pid`（11B）
//! 之后进入 gs_protocol::codec 的帧流。token 不符 → 回 TokenRejected 后断开，
//! 继续服务下一个客户端（§9.5 崩溃/重连语义）。
//!
//! 安全：管道 DACL 由**当前进程 token 的用户 SID** 现算 SDDL（`D:P(A;;GA;;;SY)(A;;GA;;;<user-sid>)`），
//! 仅 SYSTEM + 本用户可访问；SID 查询失败时退回默认 SD（spike 原行为），配合 token 握手双保险。
//! 注：SDDL 没有“当前用户”别名（如 `ID` 是非法写法，转换会报 ERROR_INVALID_SECURITY_DESCR），
//! 必须先取真实 SID 再拼接。

use std::collections::VecDeque;
use std::ffi::OsStr;
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, RawHandle};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::{
    CloseHandle, GetLastError, LocalFree, ERROR_HANDLE_EOF, ERROR_IO_PENDING, ERROR_MORE_DATA,
    ERROR_PIPE_CONNECTED, HANDLE, HLOCAL, INVALID_HANDLE_VALUE, WAIT_TIMEOUT,
};
use windows::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
};
use windows::Win32::Security::{
    GetTokenInformation, TokenUser, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES, TOKEN_QUERY,
    TOKEN_USER,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, GetFileType, ReadFile, WriteFile, FILE_ATTRIBUTE_NORMAL,
    FILE_CREATION_DISPOSITION, FILE_FLAG_OVERLAPPED, FILE_SHARE_MODE, FILE_TYPE_PIPE,
    PIPE_ACCESS_DUPLEX,
};
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_READMODE_BYTE, PIPE_TYPE_BYTE,
    PIPE_WAIT,
};
use windows::Win32::System::Threading::{
    CreateEventW, GetCurrentProcess, OpenProcessToken, ResetEvent, SetEvent,
    WaitForMultipleObjects, WaitForSingleObject, INFINITE,
};
use windows::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};

use gs_protocol::consts::{
    HANDSHAKE_ACK_SIZE, HANDSHAKE_REQ_SIZE, HANDSHAKE_VERSION, PIPE_BUF_SIZE,
};
use gs_protocol::handshake::{HandshakeAck, HandshakeReq, HandshakeStatus, TransportError};

/// DACL 前缀：无 SACL，P=不继承；ACE1=SYSTEM 全通，ACE2=当前用户 SID（[current_user_sddl] 拼接）。
pub const PIPE_SDDL_USER_PREFIX: &str = "D:P(A;;GA;;;SY)(A;;GA;;;";

/// 取当前进程 token 的用户 SID 拼成 SDDL；任何一步失败返回 None（调用方退回默认 SD）。
fn current_user_sddl() -> Option<String> {
    // unsafe 不变量：GetCurrentProcess 是永久有效的伪句柄（只查询、绝不 CloseHandle）；
    // token 成功后在本函数内关闭；SID 字符串由系统分配，拷贝后立即 LocalFree。
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).ok()?;
        let mut needed = 0u32;
        // 第一遍只取所需长度（返回 ERROR_INSUFFICIENT_BUFFER 属预期）。
        let _ = GetTokenInformation(token, TokenUser, None, 0, &mut needed);
        let mut buf = vec![0u8; needed.max(1) as usize];
        let got = GetTokenInformation(
            token,
            TokenUser,
            Some(buf.as_mut_ptr().cast()),
            needed,
            &mut needed,
        );
        let _ = CloseHandle(token);
        got.ok()?;
        // SAFETY: buf 按 TokenUser 类填充成功，TOKEN_USER 头部完整落在缓冲内。
        let sid_raw = (&*(buf.as_ptr() as *const TOKEN_USER)).User.Sid;
        let mut pstr = PWSTR::null();
        ConvertSidToStringSidW(sid_raw, &mut pstr).ok()?;
        // SAFETY: pstr 指向系统分配的以 NUL 结尾的 UTF-16 串。
        let mut n = 0usize;
        while *pstr.0.add(n) != 0 {
            n += 1;
        }
        let sid = String::from_utf16(std::slice::from_raw_parts(pstr.0 as *const u16, n)).ok()?;
        let _ = LocalFree(Some(HLOCAL(pstr.0 as *mut core::ffi::c_void)));
        Some(format!("{PIPE_SDDL_USER_PREFIX}{sid})"))
    }
}

/// 构建一次性管道 SD。返回 (SECURITY_ATTRIBUTES, psd)：psd.0 为空指针表示
/// 走系统默认 SD；调用方在 CreateNamedPipeW 返回后负责 LocalFree（系统内部已复制）。
fn build_pipe_sd() -> Result<(Option<SECURITY_ATTRIBUTES>, PSECURITY_DESCRIPTOR), PipeError> {
    let Some(sddl) = current_user_sddl() else {
        return Ok((None, PSECURITY_DESCRIPTOR::default()));
    };
    let sw = wide(&sddl);
    let mut psd = PSECURITY_DESCRIPTOR::default();
    // unsafe 不变量：sw 为 NUL 结尾宽字符串且活过本调用；psd 出参指向存活局部变量，
    // 所有权移交调用方（唯一一次 LocalFree）。
    unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(PCWSTR(sw.as_ptr()), 1, &mut psd, None)
    }
    .map_err(|e| PipeError::Win32(format!("SDDL convert {}", e.code().0)))?;
    let attrs = SECURITY_ATTRIBUTES {
        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: psd.0,
        bInheritHandle: Default::default(),
    };
    Ok((Some(attrs), psd))
}

/// 传输层错误。
#[derive(Debug)]
pub enum PipeError {
    /// Win32 调用失败（含错误码）
    Win32(String),
    /// 握手层错误
    Transport(TransportError),
    /// 握手被拒（token/version/格式），服务端已回对应 ack 并断开
    Rejected(HandshakeStatus),
    /// 管道已关闭/对端退出
    Closed,
}

impl From<TransportError> for PipeError {
    fn from(e: TransportError) -> Self {
        PipeError::Transport(e)
    }
}

impl std::fmt::Display for PipeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PipeError::Win32(s) => write!(f, "win32: {s}"),
            PipeError::Transport(t) => write!(f, "transport: {t}"),
            PipeError::Rejected(s) => write!(f, "handshake rejected: {s:?}"),
            PipeError::Closed => write!(f, "pipe closed"),
        }
    }
}

impl std::error::Error for PipeError {}

fn wide(s: &str) -> Vec<u16> {
    OsStr::new(s)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

fn last_err(what: &str) -> PipeError {
    // unsafe 不变量：仅在线程内 Win32 调用失败后立即调用 GetLastError（纯查询）。
    let code = unsafe { GetLastError() };
    PipeError::Win32(format!("{what} failed ({})", code.0))
}

/// 已握手的管道连接（读端与写端同一句柄，双工）。
pub struct PipeConn {
    file: File,
}

impl PipeConn {
    /// 接管句柄所有权（此后 File drop 时 CloseHandle）。
    ///
    /// # Safety
    /// `handle` 必须是 CreateNamedPipeW/CreateFileW 成功后、尚未被其他对象拥有的
    /// 有效管道句柄；本函数把它转为 File，保证唯一所有者（不会双重关闭）。
    pub unsafe fn from_handle(handle: HANDLE) -> Self {
        // SAFETY: 调用方保证 handle 有效且唯一转移（见文档注释的 # Safety）。
        Self {
            file: unsafe { File::from_raw_handle(handle.0 as RawHandle) },
        }
    }

    /// 克隆句柄给旁路线程（心跳用）。std File::try_clone 对管道句柄会
    /// DuplicateHandle，产生独立游标，安全。
    pub fn try_clone(&self) -> io::Result<Self> {
        Ok(Self {
            file: self.file.try_clone()?,
        })
    }

    /// 主动断开（DisconnectNamedPipe），句柄所有权仍归本对象。
    pub fn disconnect(&self) -> Result<(), PipeError> {
        // unsafe 不变量：self.file 持有有效管道句柄，断开后不再用于 I/O。
        let h = HANDLE(self.file.as_raw_handle() as _);
        unsafe { DisconnectNamedPipe(h) }
            .map_err(|e| PipeError::Win32(format!("DisconnectNamedPipe {}", e.code().0)))
    }
}

impl std::os::windows::io::AsRawHandle for PipeConn {
    fn as_raw_handle(&self) -> std::os::windows::io::RawHandle {
        self.file.as_raw_handle()
    }
}

impl Read for PipeConn {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.file.read(buf)
    }
}

impl Write for PipeConn {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.file.write(buf)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

/// 读满 n 字节（阻塞；EOF 返回 Transport(Truncated)）。
/// 从管道句柄直接 ReadFile n 字节（握手前导专用）。
/// 不经 std File::read：msvcrt `_read` 对管道句柄可能做用户态缓冲，一次
/// ReadFile 吸走多于请求字节 → 后续帧头被吞（pipe_ipc 集成实测踩过）。
/// `handle` 必须是已握手的阻塞模式管道句柄。
pub fn read_exact_raw(handle: RawHandle, n: usize) -> Result<Vec<u8>, String> {
    let mut buf = vec![0u8; n];
    let mut done = 0usize;
    while done < n {
        let mut got = 0u32;
        let ok = unsafe {
            // unsafe 不变量：buf 存活且切片尾部切片长度正确；阻塞句柄无 overlapped。
            ReadFile(
                HANDLE(handle),
                Some(&mut buf[done..]).as_deref_mut(),
                Some(&mut got),
                None,
            )
        };
        match ok {
            Ok(()) => {
                if got == 0 {
                    return Err("eof".into());
                }
                done += got as usize;
            }
            Err(e) => {
                // EOF/短读边界：ERROR_HANDLE_EOF 视为截断；其余错误透传文本。
                let c = e.code();
                if c == ERROR_HANDLE_EOF.to_hresult() || c == ERROR_MORE_DATA.to_hresult() {
                    return Err("eof".into());
                }
                return Err(format!("readfile: {e}"));
            }
        }
    }
    Ok(buf)
}

/// 服务端：持有管道名 + token，循环 accept。
pub struct PipeServer {
    name: String,
    token: u64,
}

impl PipeServer {
    pub fn new(name: String, token: u64) -> Self {
        Self { name, token }
    }

    /// 从环境变量约定读取管道名与 token（与 S-7 spike 一致：GS_IPC_PIPE / GS_IPC_TOKEN）。
    pub fn from_env() -> Result<Self, PipeError> {
        let name = std::env::var(gs_protocol::consts::ENV_PIPE).map_err(|_| {
            PipeError::Win32(format!("env {} missing", gs_protocol::consts::ENV_PIPE))
        })?;
        let token = std::env::var(gs_protocol::consts::ENV_TOKEN)
            .map_err(|_| {
                PipeError::Win32(format!("env {} missing", gs_protocol::consts::ENV_TOKEN))
            })?
            .parse::<u64>()
            .map_err(|_| PipeError::Win32("GS_IPC_TOKEN not u64".into()))?;
        Ok(Self::new(name, token))
    }

    pub fn name(&self) -> &str {
        &self.name
    }
    pub fn token(&self) -> u64 {
        self.token
    }

    /// 阻塞等待一个客户端并完成 GSIP 握手（overlapped 句柄上以事件阻塞，单线程无并发）。
    /// token 错误时回 TokenRejected 并返回 Err——调用方循环重试即可继续服务。
    /// 返回的 ServerConn 只能经 `into_pump()` 做后续 I/O（§9.2.0）。
    pub fn accept(&self) -> Result<ServerConn, PipeError> {
        let wname = wide(&self.name);
        // 一次性 SD：CreateNamedPipeW 内部复制，返回后立即 LocalFree（含失败路径）。
        let (sa, psd) = build_pipe_sd()?;
        let sa_ptr = sa.as_ref().map(|a| a as *const SECURITY_ATTRIBUTES);

        // PIPE_TYPE_BYTE 等常量本身即 NAMED_PIPE_MODE，直接位或。
        let pipe_mode = PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT;
        let handle = unsafe {
            // unsafe 不变量：wname/sa_ptr 在本调用期间存活；返回句柄从此由
            // conn_handle（Arc<OwnedHandle>，Drop 唯一一次 CloseHandle）接管，含全部
            // 错误路径。FILE_FLAG_OVERLAPPED 意味着本句柄后续 I/O 必须携带
            // OVERLAPPED，同步 Read/Write 一律禁止（§9.2.0 泵约束）。
            CreateNamedPipeW(
                PCWSTR(wname.as_ptr()),
                PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED,
                pipe_mode,
                1, // 单实例：同一时刻仅一个控制平面连接
                PIPE_BUF_SIZE,
                PIPE_BUF_SIZE,
                0,
                sa_ptr,
            )
        };
        if !psd.0.is_null() {
            // SAFETY: CreateNamedPipeW 已返回，系统复制完成；psd 是本函数唯一持有者。
            unsafe { LocalFree(Some(HLOCAL(psd.0))) };
        }
        if handle == INVALID_HANDLE_VALUE {
            return Err(last_err("CreateNamedPipeW"));
        }
        let conn_handle = Arc::new(OwnedHandle(handle));

        let mut ovl = Ovl::new()?;
        match unsafe {
            // unsafe 不变量：handle 为刚创建的有效管道实例句柄；ovl 的 OVERLAPPED
            // 与 hEvent 在本次调用及其 wait/result 期间保持存活。
            ConnectNamedPipe(handle, Some(&mut ovl.ov))
        } {
            Ok(()) => {}
            // 客户端可能已先完成连接：ERROR_PIPE_CONNECTED 视为成功（spike 同款处理）。
            Err(e) if e.code() == ERROR_PIPE_CONNECTED.to_hresult() => {}
            Err(e) if e.code() == ERROR_IO_PENDING.to_hresult() => {
                ovl.wait();
                // 连接完成但结果异常（如被取消）：不可继续握手，报错让调用方重建实例。
                ovl.result(handle)
                    .map_err(|gle| PipeError::Win32(format!("ConnectNamedPipe result {gle}")))?;
            }
            Err(e) => {
                return Err(PipeError::Win32(format!(
                    "ConnectNamedPipe {}",
                    e.code().0 as u32
                )));
            }
        }

        // 握手字节直达 OS（不经 CRT 缓冲，旧教训见 read_exact_raw 注释）；
        // overlapped 句柄用事件阻塞版，read_exact_raw 仅服务客户端同步句柄。
        let req_bytes = match ov_read_exact(handle, HANDSHAKE_REQ_SIZE) {
            Ok(b) => b,
            Err(e) => return Err(PipeError::Win32(format!("req read: {e}"))),
        };
        let req = match HandshakeReq::decode(&req_bytes) {
            Ok(r) => r,
            Err(e) => {
                let ack = HandshakeAck {
                    version: HANDSHAKE_VERSION,
                    status: HandshakeStatus::Malformed,
                    server_pid: std::process::id(),
                };
                let _ = ov_write_all(handle, &ack.encode());
                return Err(PipeError::from(e));
            }
        };
        let status = if req.version != HANDSHAKE_VERSION {
            HandshakeStatus::VersionRejected
        } else if req.token != self.token {
            HandshakeStatus::TokenRejected
        } else {
            HandshakeStatus::Ok
        };
        let ack = HandshakeAck {
            version: HANDSHAKE_VERSION,
            status,
            server_pid: std::process::id(),
        };
        if ov_write_all(handle, &ack.encode()).is_err() {
            return Err(PipeError::Closed);
        }
        if status != HandshakeStatus::Ok {
            // 拒绝：conn_handle Drop 关句柄，调用方继续 accept 下一个客户端。
            return Err(PipeError::Rejected(status));
        }
        Ok(ServerConn {
            handle: conn_handle,
        })
    }
}

/// 客户端：带超时重连的 CreateFileW（spike connect_pipe 迁移）+ GSIP 握手。
/// 返回连接与握手 ack（调用方按 ack.status 判定 token 是否正确）。
pub fn connect_pipe(
    name: &str,
    token: u64,
    timeout: Duration,
) -> Result<(PipeConn, HandshakeAck), PipeError> {
    let wname = wide(name);
    let start = Instant::now();
    let handle = loop {
        let res = unsafe {
            // unsafe 不变量：wname 存活；成功后句柄立即转移给 PipeConn，失败则无泄漏。
            CreateFileW(
                PCWSTR(wname.as_ptr()),
                0x8000_0000 | 0x4000_0000, // GENERIC_READ | GENERIC_WRITE
                FILE_SHARE_MODE(0),
                None,
                FILE_CREATION_DISPOSITION(3), // OPEN_EXISTING
                FILE_ATTRIBUTE_NORMAL,
                None,
            )
        };
        match res {
            Ok(h) => break h,
            Err(_) => {
                if start.elapsed() >= timeout {
                    return Err(PipeError::Win32(format!("connect {name} timed out")));
                }
                std::thread::sleep(Duration::from_millis(2));
            }
        }
    };
    // SAFETY: 刚成功打开的句柄，唯一转移给 PipeConn。
    let mut conn = unsafe { PipeConn::from_handle(handle) };

    let req = HandshakeReq {
        version: HANDSHAKE_VERSION,
        token,
        client_pid: std::process::id(),
    };
    if conn.write_all(&req.encode()).is_err() {
        return Err(PipeError::Closed);
    }
    let ack_bytes = read_exact_raw(conn.as_raw_handle(), HANDSHAKE_ACK_SIZE)
        .map_err(|msg| PipeError::Win32(format!("ack read: {msg}")))?;
    let ack = HandshakeAck::decode(&ack_bytes)?;
    Ok((conn, ack))
}

/// stdio 回退检测：stdin 是管道时返回 true（Electron 以 stdio 拉起 sidecar 的场景，
/// M1 的 pipe_ipc 之外的备用 transport；sidecar main 用于选择 transport）。
pub fn stdin_is_pipe() -> bool {
    use std::os::windows::io::AsRawHandle;
    // unsafe 不变量：GetFileType 对标准输入句柄纯查询，无所有权/生命周期影响。
    let h = HANDLE(std::io::stdin().as_raw_handle() as *mut _);
    unsafe { GetFileType(h) == FILE_TYPE_PIPE }
}

// ---------------------------------------------------------------------------
// §9.2.0 服务端 overlapped 单线程泵（2026-12-29）
//
// 服务端管道句柄是 FILE_FLAG_OVERLAPPED 的：同一句柄上绝不允许两个线程各挂
// 同步 Read/Write（旧复现用例证明会互卡——挂起 read 占住句柄、写既不回 Ok 也
// 不回 Err）。全部 I/O 由唯一 pump 线程以 OVERLAPPED 发起；其它线程只经
// RingReader（读回传）与 PumpWriter（写入队）间接通信。客户端同步句柄不受
// 影响（async 模式是 per-handle，服务端 overlapped + 客户端同步合法）。
// ---------------------------------------------------------------------------

/// pump 每次投递给 ReadFile 的缓冲大小。
const PUMP_READ_CHUNK: usize = 64 * 1024;
/// 读环形缓冲高水位：超过则 pump 暂停投递新读（TCP 式反压；帧远小于此，仅防御）。
const RING_HIGH_WATER: usize = 4 * 1024 * 1024;
/// 写队列深度上限（帧级突发防御；正常流量 = 心跳 1/250ms + 视图帧率，远低于此）。
const PUMP_MAX_QUEUE: usize = 2048;

/// 所有权包装的管道句柄（服务端 overlapped 实例句柄；Drop 唯一一次 CloseHandle）。
/// 命名避开 std::os::windows::io::RawHandle（同模块已导入）。
pub struct OwnedHandle(HANDLE);

// SAFETY: 句柄为内核对象；跨线程使用严格限定在 pump 线程（同步）或
// CancelIoEx（可任意线程），Send/Sync 只授予包装本身。
unsafe impl Send for OwnedHandle {}
unsafe impl Sync for OwnedHandle {}

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // unsafe 不变量：本类型是句柄唯一所有者（Arc 引用计数保证只 drop 一次）。
            let _ = unsafe { CloseHandle(self.0) };
        }
    }
}

/// 一次性 OVERLAPPED + 自持 auto-reset 事件（每次重发 IO 前 reset 事件）。
struct Ovl {
    ev: HANDLE,
    ov: OVERLAPPED,
}

impl Ovl {
    fn new() -> Result<Self, PipeError> {
        // unsafe 不变量：manual_reset=false（等待方各自 reset 复用）、initially_reset=true。
        let ev = unsafe { CreateEventW(None, false, true, PCWSTR::null()) }
            .map_err(|e| PipeError::Win32(format!("CreateEventW {}", e.code().0)))?;
        Ok(Self {
            ev,
            ov: OVERLAPPED {
                hEvent: ev,
                ..Default::default()
            },
        })
    }

    fn reset(&mut self) {
        self.ov = OVERLAPPED {
            hEvent: self.ev,
            ..Default::default()
        };
    }

    fn wait(&self) {
        // unsafe 不变量：ev 由本 Ovl 持有且存活；同步路径（accept 握手）INFINITE 可接受，
        // pump 线程不得用本方法（用 WFMO，避免 stop 时卡死）。
        unsafe {
            WaitForSingleObject(self.ev, INFINITE);
        }
    }

    /// 取完成结果（事件已置位、bWait=false 快速路径）；Err(u32)=Win32 错误码。
    fn result(&mut self, h: HANDLE) -> Result<u32, u32> {
        let mut got = 0u32;
        // unsafe 不变量：ov 是与 h 上某次未完成/已完成 IO 一一对应的 OVERLAPPED。
        match unsafe { GetOverlappedResult(h, &self.ov, &mut got, false) } {
            Ok(()) => Ok(got),
            Err(e) => Err(e.code().0 as u32),
        }
    }
}

/// 在 overlapped 句柄上阻塞读满 n 字节（accept 握手专用，单线程调用）。
fn ov_read_exact(h: HANDLE, n: usize) -> Result<Vec<u8>, PipeError> {
    let mut buf: Vec<u8> = Vec::with_capacity(n);
    let mut ovl = Ovl::new()?;
    while buf.len() < n {
        ovl.reset();
        let want = n - buf.len();
        let mut got = 0u32;
        // unsafe 不变量：ovl 存活至 result 取回；缓冲用裸指针切片绕开 Vec 借用
        // （与 async 写路径同套路），写入范围 [buf.len(), n) 总在本函数管理内。
        let issued = unsafe {
            ReadFile(
                h,
                Some(std::slice::from_raw_parts_mut(
                    buf.as_mut_ptr().add(buf.len()),
                    want,
                )),
                Some(&mut got),
                Some(&mut ovl.ov),
            )
        };
        match issued {
            Err(e) if e.code() != ERROR_IO_PENDING.to_hresult() => {
                return Err(PipeError::Win32(format!("readfile {}", e.code().0)));
            }
            _ => {}
        }
        ovl.wait();
        match ovl.result(h) {
            Ok(0) | Err(_) => return Err(PipeError::Closed),
            Ok(k) => unsafe {
                // SAFETY: ReadFile 已把 [len, len+k) 初始化；len+k <= n == capacity。
                buf.set_len(buf.len() + k as usize);
            },
        }
    }
    Ok(buf)
}

/// 在 overlapped 句柄上阻塞写完整段（accept 握手应答专用）。
fn ov_write_all(h: HANDLE, bytes: &[u8]) -> Result<(), PipeError> {
    let mut off = 0usize;
    let mut ovl = Ovl::new()?;
    while off < bytes.len() {
        ovl.reset();
        let mut got = 0u32;
        // unsafe 不变量：bytes 由调用方保证存活至本函数返回。
        let issued =
            unsafe { WriteFile(h, Some(&bytes[off..]), Some(&mut got), Some(&mut ovl.ov)) };
        match issued {
            Err(e) if e.code() != ERROR_IO_PENDING.to_hresult() => {
                return Err(PipeError::Win32(format!("writefile {}", e.code().0)));
            }
            _ => {}
        }
        ovl.wait();
        match ovl.result(h) {
            Ok(0) | Err(_) => return Err(PipeError::Closed),
            Ok(k) => off += k as usize,
        }
    }
    Ok(())
}

/// pump → RingReader 的读回传缓冲。
struct RingState {
    buf: VecDeque<u8>,
    closed: bool,
}

struct Ring {
    st: Mutex<RingState>,
    cv: Condvar,
}

/// 泵读端的消费视图（供 message_loop 等按帧同步读取；非管道句柄，纯内存）。
pub struct RingReader {
    ring: Arc<Ring>,
}

impl Read for RingReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let mut st = self.ring.st.lock().unwrap_or_else(|e| e.into_inner());
        // 阻塞直到有数据；缓冲关闭且排空后返回 Ok(0)=EOF（上层 read_frame 转 UnexpectedEof）。
        while st.buf.is_empty() && !st.closed {
            st = self.ring.cv.wait(st).unwrap_or_else(|e| e.into_inner());
        }
        if st.buf.is_empty() {
            return Ok(0);
        }
        let n = buf.len().min(st.buf.len());
        for (i, b) in st.buf.drain(..n).enumerate() {
            buf[i] = b;
        }
        Ok(n)
    }
}

/// 泵写端的入队视图（impl Write；write_all 即整段入队）。
pub struct PumpWriter {
    q: Arc<Mutex<VecDeque<Vec<u8>>>>,
    wake: Arc<OwnedHandle>,
    alive: Arc<AtomicBool>,
}

// SAFETY: 成员本身全部线程安全（Arc/Mutex/AtomicBool/RawHandle 已声明 unsafe Send+Sync）。
unsafe impl Send for PumpWriter {}
unsafe impl Sync for PumpWriter {}

impl Write for PumpWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if !self.alive.load(Ordering::SeqCst) {
            return Err(io::Error::new(io::ErrorKind::BrokenPipe, "pump closed"));
        }
        let mut q = self.q.lock().unwrap_or_else(|e| e.into_inner());
        if q.len() >= PUMP_MAX_QUEUE {
            return Err(io::Error::new(io::ErrorKind::WouldBlock, "pump queue full"));
        }
        q.push_back(buf.to_vec());
        drop(q);
        // unsafe 不变量：wake.0 为 pump 与写者共同持有的有效 manual-reset 事件句柄。
        let _ = unsafe { SetEvent(self.wake.0) };
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// 已完成 GSIP 握手的服务端连接：句柄唯一所有者，只能 into_pump 消费。
pub struct ServerConn {
    handle: Arc<OwnedHandle>,
}

impl ServerConn {
    /// 启动单 IO 线程泵并交出读写视图（§9.2.0 句柄使用约束的唯一合规入口）。
    pub fn into_pump(self) -> Pump {
        Pump::start(self.handle)
    }
}

/// 服务端连接的 overlapped 单线程泵（ARCHITECTURE §9.2.0）。
pub struct Pump {
    handle: Arc<OwnedHandle>,
    ring: Arc<Ring>,
    q: Arc<Mutex<VecDeque<Vec<u8>>>>,
    wake: Arc<OwnedHandle>,
    alive: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
}

impl Pump {
    fn start(handle: Arc<OwnedHandle>) -> Self {
        let ring = Arc::new(Ring {
            st: Mutex::new(RingState {
                buf: VecDeque::new(),
                closed: false,
            }),
            cv: Condvar::new(),
        });
        let q: Arc<Mutex<VecDeque<Vec<u8>>>> = Arc::new(Mutex::new(VecDeque::new()));
        // wake：写者入队后 SetEvent 的 manual-reset 事件。auto-reset 会把连续多次
        // SetEvent 折叠成一次唤醒，队列剩余条目将失去唤醒源（2026-12-29 pump 停摆
        // 事故根因之一）；manual-reset 下 pump 按「先复位、再清队」顺序消费，
        // 复位后的任何新入队都重新置位，不丢唤醒。
        let wake = match unsafe { CreateEventW(None, true, false, PCWSTR::null()) } {
            Ok(ev) => Arc::new(OwnedHandle(ev)),
            Err(_) => Arc::new(OwnedHandle(HANDLE::default())),
        };
        let alive = Arc::new(AtomicBool::new(true));
        let stop = Arc::new(AtomicBool::new(false));
        let th = {
            let (h, ring, q, wake, alive, stop) = (
                handle.clone(),
                ring.clone(),
                q.clone(),
                wake.clone(),
                alive.clone(),
                stop.clone(),
            );
            thread::spawn(move || pump_thread(h, ring, q, wake, alive, stop))
        };
        Self {
            handle,
            ring,
            q,
            wake,
            alive,
            stop,
            join: Some(th),
        }
    }

    /// 读回传视图（每个连接建一个即可；多读者会瓜分同一字节流）。
    pub fn reader(&self) -> Box<RingReader> {
        Box::new(RingReader {
            ring: self.ring.clone(),
        })
    }

    /// 写入视图（可 try_clone 式多持：直接新建共享同一队列/事件/存活性）。
    pub fn writer(&self) -> PumpWriter {
        PumpWriter {
            q: self.q.clone(),
            wake: self.wake.clone(),
            alive: self.alive.clone(),
        }
    }

    /// 停止泵线程并关闭连接（幂等；调用后所有 writer 报 BrokenPipe）。
    pub fn shutdown(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        // unsafe 不变量：wake.0 为有效事件句柄（CreateEventW 失败时为 INVALID，SetEvent 无害失败）。
        let _ = unsafe { SetEvent(self.wake.0) };
        // CancelIoEx 兜底唤醒卡在 IO 完成上的 pump（事件等待本身被 wake 打破）。
        let _ = unsafe { CancelIoEx(self.handle.0, None) };
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

impl Drop for Pump {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// pump 唯一 IO 线程：同一时刻至多一个未完成读 + 一个未完成写；全部经事件收割。
fn pump_thread(
    handle: Arc<OwnedHandle>,
    ring: Arc<Ring>,
    q: Arc<Mutex<VecDeque<Vec<u8>>>>,
    wake: Arc<OwnedHandle>,
    alive: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
) {
    let h = handle.0;
    // pump 出口公共段：置死、关环、唤醒读方。
    fn dead_end(ring: &Ring, alive: &AtomicBool) {
        alive.store(false, Ordering::SeqCst);
        let mut st = ring.st.lock().unwrap_or_else(|e| e.into_inner());
        st.closed = true;
        drop(st);
        ring.cv.notify_all();
    }

    let (mut ro, mut wo) = match (Ovl::new(), Ovl::new()) {
        (Ok(a), Ok(b)) => (a, b),
        _ => {
            dead_end(&ring, &alive);
            return;
        }
    };
    // 读缓冲由 pump 线程长期持有：OVERLAPPED IO 的内存必须活到完成/取消收割
    // 之后（§9.2.0），本函数返回时才随作用域回收。
    let mut rbuf = vec![0u8; PUMP_READ_CHUNK];
    let mut rpending = false;
    let mut wpending = false;
    let mut wcur: Vec<u8> = Vec::new();

    'pump: loop {
        if stop.load(Ordering::SeqCst) {
            break;
        }
        // manual-reset wake 消费协议：先复位、后清队（见 Pump::start 注释）。
        // 复位与 WFMO 之间任何入队都会重新置位事件，下一次 WFMO 立即返回——不丢唤醒。
        // SAFETY: wake.0 为 Pump::start 创建的有效事件句柄，随 Arc 存活。
        let _ = unsafe { ResetEvent(wake.0) };
        // 补投递：读（未挂起且环形缓冲低于高水位）与写（未挂起且队列非空）各至多一次。
        if !rpending {
            let cnt = {
                let st = ring.st.lock().unwrap_or_else(|e| e.into_inner());
                st.buf.len()
            };
            if cnt < RING_HIGH_WATER {
                ro.reset();
                let mut got = 0u32;
                // unsafe 不变量：rbuf 在本函数作用域内存活且地址稳定（不 resize）；
                // 同一时刻至多一个未完成读，ro.ov 与之唯一对应。
                let issued =
                    unsafe { ReadFile(h, Some(&mut rbuf), Some(&mut got), Some(&mut ro.ov)) };
                match issued {
                    Ok(()) => {
                        // 罕见：同步即刻完成（管道缓冲区恰有数据且驱动即返）。
                        if got > 0 {
                            let mut st = ring.st.lock().unwrap_or_else(|e| e.into_inner());
                            st.buf.extend(&rbuf[..got as usize]);
                            drop(st);
                            ring.cv.notify_all();
                        }
                    }
                    Err(e) if e.code() == ERROR_IO_PENDING.to_hresult() => rpending = true,
                    Err(_) => break,
                }
            }
        }
        // 排空写队列：写槽同一时刻至多一条；同步即刻完成的快路径必须继续取下一条，
        // 否则队列滞留（旧实现每轮只 pop 一条，连发批次在管道缓冲有余量时停摆）。
        // 本段出口不变式：wpending，或队列已空，或头部残段已回队（下方 partial 路径）
        // 且 stop 已置——INFINITE 等待下队列不可能有休眠条目。
        while !wpending {
            if stop.load(Ordering::SeqCst) {
                // @840：stop 竞窗下不得无界自旋（OCR @840）——每轮重查，配合 WFMO 段的
                // stop 检查与 shutdown 的 CancelIoEx 保证泵线程必然收敛。
                break 'pump;
            }
            let next = q.lock().unwrap_or_else(|e| e.into_inner()).pop_front();
            let Some(bytes) = next else { break };
            wo.reset();
            let mut got = 0u32;
            // SAFETY: wcur 持有 bytes 直到收割；同一时刻至多一个未完成写，wo.ov 唯一对应。
            let issued = unsafe { WriteFile(h, Some(&bytes), Some(&mut got), Some(&mut wo.ov)) };
            match issued {
                Err(e) if e.code() == ERROR_IO_PENDING.to_hresult() => {
                    wcur = bytes;
                    wpending = true;
                    break;
                }
                Ok(()) => {
                    // PIPE_TYPE_BYTE 下 WriteFile 允许同步返回且 got < len（缓冲区余量
                    // 不足但未零）：OCR @849——原实现当全量写完，残字节静默丢失。
                    // 余量回队头，本轮排空结束，交给下一轮（含 10ms 兜底）重驱，不自旋。
                    let n = got as usize;
                    if n < bytes.len() {
                        q.lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .push_front(bytes[n..].to_vec());
                        break;
                    }
                    // @856 冗余 is_empty 短路删除：下一条由 pop_front→None 自然出口。
                }
                Err(_) => break 'pump,
            }
        }
        // 等待：wake / 读完成 / 写完成 任一；无挂起 IO 时用 10ms 轮询兜底。
        let mut hs: Vec<HANDLE> = vec![wake.0];
        let ri = if rpending {
            hs.push(ro.ev);
            Some(hs.len() - 1)
        } else {
            None
        };
        let wi = if wpending {
            hs.push(wo.ev);
            Some(hs.len() - 1)
        } else {
            None
        };
        let timeout = if ri.is_some() || wi.is_some() {
            INFINITE
        } else {
            10
        };
        // unsafe 不变量：hs 内事件句柄全部由 ro/wo/wake 持有且存活；WFMO 只读等待。
        let ev = unsafe { WaitForMultipleObjects(&hs, false, timeout) };
        if ev == WAIT_TIMEOUT {
            continue;
        }
        let k = ev.0 as usize; // WAIT_OBJECT_0 == 0
        if ri == Some(k) {
            rpending = false;
            match ro.result(h) {
                Ok(got) if got > 0 => {
                    let mut st = ring.st.lock().unwrap_or_else(|e| e.into_inner());
                    st.buf.extend(&rbuf[..got as usize]);
                    drop(st);
                    ring.cv.notify_all();
                }
                // 0 字节 / 错误 = 对端断开或 IO 被取消（取消只在退出路径发生）
                _ => break,
            }
        } else if wi == Some(k) {
            wpending = false;
            if wo.result(h).is_err() {
                break;
            }
            wcur.clear();
        }
    }

    // 退出：取消并收割全部挂起 IO（OVERLAPPED/缓冲必须在完成或取消后才可回收），再关连接。
    if rpending || wpending {
        // unsafe 不变量：句柄仍有效；CancelIoEx 会完成挂起 IO（事件置位、结果 ERROR_OPERATION_ABORTED）。
        let _ = unsafe { CancelIoEx(h, None) };
        if rpending {
            ro.wait();
            let _ = ro.result(h);
        }
        if wpending {
            wo.wait();
            let _ = wo.result(h);
        }
    }
    // rbuf/ro/wo 在 kernel 完成或取消全部 IO 后才可回收——上面的收割保证了这一点，
    // 本函数返回时它们随作用域安全释放。
    dead_end(&ring, &alive);
    q.lock().unwrap_or_else(|e| e.into_inner()).clear();
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 真机上必须能从进程 token 取到用户 SID 并拼出合法 SDDL。
    #[test]
    fn current_user_sddl_shape() {
        let s = current_user_sddl().expect("当前会话应能解析用户 SID");
        assert!(s.starts_with(PIPE_SDDL_USER_PREFIX), "{s}");
        assert!(s.contains("(A;;GA;;;S-1-5-"), "应含用户 SID ACE: {s}");
        assert!(s.ends_with(')'));
    }

    #[test]
    fn wide_terminated() {
        let w = wide("ab");
        assert_eq!(w, vec![b'a' as u16, b'b' as u16, 0]);
    }

    /// §9.2.0 回归用例（原 S-M1 互卡复现，overlapped 泵落地后改为「泵工作正常」断言）：
    /// 服务端单管道实例上，读线程永久阻塞（ring 等数据）期间，另一线程经 PumpWriter
    /// 写 5 字节——客户端必须 2s 内收到。旧同步 I/O 版此断言实测为红（写卡在
    /// WriteFile 无返回）；现在读线程只阻塞在内存 ring 上，pump 独占句柄发 IO。
    #[test]
    fn concurrent_read_write_same_pipe() {
        let name = format!(r"\\.\pipe\gs-rwtest-{}", std::process::id());
        let srv = PipeServer::new(name.clone(), 0xABCD);
        // accept 后台跑（管道实例在 accept 内才创建，先 connect 会超时）。
        let (ctx, crx) = std::sync::mpsc::channel::<Result<ServerConn, PipeError>>();
        std::thread::spawn(move || {
            let _ = ctx.send(srv.accept());
        });
        let (mut client, ack) =
            connect_pipe(&name, 0xABCD, Duration::from_secs(2)).expect("connect ok");
        assert_eq!(ack.status, HandshakeStatus::Ok);

        let conn = crx
            .recv_timeout(Duration::from_secs(2))
            .expect("accept pending")
            .expect("accept ok");
        let mut pump = conn.into_pump();

        // 读端挂起：客户端此后不再发任何字节 → 该 read 一直阻塞在 ring 上。
        let mut reader = pump.reader();
        let rt = std::thread::spawn(move || {
            let mut buf = [0u8; 8];
            let _ = reader.read(&mut buf);
        });
        // 150ms 后另一线程经 PumpWriter 写 5 字节（模拟心跳线程）。
        let wx = pump.writer();
        let wt = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(150));
            let mut w = wx;
            w.write_all(b"hello")
        });
        wt.join().unwrap().expect("PumpWriter 入队应成功");

        let (gtx, grx) = std::sync::mpsc::channel::<bool>();
        std::thread::spawn(move || {
            let mut buf = [0u8; 5];
            let ok = client.read_exact(&mut buf).is_ok() && &buf == b"hello";
            let _ = gtx.send(ok);
        });
        assert!(
            grx.recv_timeout(Duration::from_secs(2)).unwrap_or(false),
            "客户端 2s 内未收到泵写入的数据（互卡回归点，旧版此处必红）"
        );
        pump.shutdown();
        rt.join().unwrap();
    }

    /// 回归钉（2026-12-29 pump 停摆事故）：客户端握手后完全静默（服务端投递读永不
    /// 完成 ⇒ 泵进 INFINITE 等待）时，PumpWriter 连发 N 条小帧必须全部到达。
    /// 旧实现 auto-reset wake 折叠唤醒 + 每轮只 pop 一条 ⇒ 队列滞留、泵「存活但不
    /// 推进」；新实现 manual-reset + 排空写队列（先复位后清队）后此场景必绿。
    #[test]
    fn pump_burst_small_frames_all_delivered() {
        let name = format!(r"\\.\pipe\gs-burst-{}", std::process::id());
        let srv = PipeServer::new(name.clone(), 0xBEEF);
        let (ctx, crx) = std::sync::mpsc::channel::<Result<ServerConn, PipeError>>();
        std::thread::spawn(move || {
            let _ = ctx.send(srv.accept());
        });
        let (mut client, ack) =
            connect_pipe(&name, 0xBEEF, Duration::from_secs(2)).expect("connect ok");
        assert_eq!(ack.status, HandshakeStatus::Ok);
        let conn = crx
            .recv_timeout(Duration::from_secs(2))
            .expect("accept pending")
            .expect("accept ok");
        let mut pump = conn.into_pump();

        let n = 64usize;
        let mut w = pump.writer();
        for i in 0..n {
            w.write_all(&[b'F', i as u8]).expect("入队应成功");
        }
        // 客户端全程不向服务端发字节：旧实现下泵将在个位数条交付后停摆。
        let (gtx, grx) = std::sync::mpsc::channel::<usize>();
        std::thread::spawn(move || {
            let mut got = [0u8; 2];
            for i in 0..n {
                if client.read_exact(&mut got).is_err() || got != [b'F', i as u8] {
                    let _ = gtx.send(i);
                    return;
                }
            }
            let _ = gtx.send(n);
        });
        let delivered = grx
            .recv_timeout(Duration::from_secs(5))
            .expect("5s 内读侧未收敛（泵疑似停摆）");
        assert_eq!(delivered, n, "连发 {n} 条仅送达 {delivered} 条");
        pump.shutdown();
    }
}

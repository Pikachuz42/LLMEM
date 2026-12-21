//! OS helpers: platform tag, engine binary, detached processes, pid checks, GPU info.

use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

pub const IS_WINDOWS: bool = cfg!(windows);

/// Release asset platform tag, e.g. windows-x64 / linux-x64 / linux-arm64.
pub fn platform_tag() -> Result<&'static str, String> {
    let arch = std::env::consts::ARCH;
    let arm = arch == "aarch64" || arch == "arm64";
    if cfg!(windows) {
        Ok(if arm { "windows-arm64" } else { "windows-x64" })
    } else if cfg!(target_os = "linux") {
        Ok(if arm { "linux-arm64" } else { "linux-x64" })
    } else {
        Err(format!(
            "unsupported platform: {} ({})",
            std::env::consts::OS,
            arch
        ))
    }
}

/// Path of bin/basalt(.exe) inside an engine directory.
pub fn engine_binary(engine_dir: &Path) -> PathBuf {
    engine_dir.join("bin").join(if cfg!(windows) {
        "basalt.exe"
    } else {
        "basalt"
    })
}

/// True when a process with this pid exists.
pub fn pid_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    #[cfg(windows)]
    {
        win::pid_alive(pid)
    }
    #[cfg(unix)]
    {
        Path::new("/proc").join(pid.to_string()).exists()
    }
}

#[cfg(windows)]
mod win {
    use windows_sys::Win32::Foundation::{CloseHandle, SetHandleInformation};
    use windows_sys::Win32::System::Console::{
        GetConsoleMode, GetStdHandle, SetConsoleMode, ENABLE_VIRTUAL_TERMINAL_PROCESSING,
        STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE,
    };
    use windows_sys::Win32::System::Threading::{
        GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };

    pub fn pid_alive(pid: u32) -> bool {
        unsafe {
            let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if h.is_null() {
                return false;
            }
            let mut code: u32 = 0;
            let ok = GetExitCodeProcess(h, &mut code as *mut u32);
            CloseHandle(h);
            ok != 0 && code == 259 // STILL_ACTIVE
        }
    }

    /// Turn on ANSI escape processing for the current console (no-op when not a console).
    pub fn enable_vt() {
        unsafe {
            let h = GetStdHandle(STD_OUTPUT_HANDLE);
            if h.is_null() {
                return;
            }
            let mut mode: u32 = 0;
            if GetConsoleMode(h, &mut mode as *mut u32) != 0 {
                SetConsoleMode(h, mode | ENABLE_VIRTUAL_TERMINAL_PROCESSING);
            }
        }
    }

    /// Clear the inherit flag on our own stdin/stdout/stderr handles.
    ///
    /// Rust's `Command` enables handle inheritance without a handle whitelist, so a detached
    /// grandchild would otherwise keep a caller's pipe (e.g. `bman start | tail`) open forever.
    pub fn disinherit_stdio() {
        unsafe {
            for id in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
                let h = GetStdHandle(id);
                if h.is_null() || h as isize == -1 {
                    continue;
                }
                SetHandleInformation(h, 1 /* HANDLE_FLAG_INHERIT */, 0);
            }
        }
    }
}

/// Enable colour output support on the current terminal.
pub fn init_terminal() {
    #[cfg(windows)]
    win::enable_vt();
}

/// Hide the console window of a child process on Windows.
///
/// A GUI-subsystem parent (`basalt-manager.exe`) has no console, so spawning a console tool
/// (nvidia-smi, basalt.exe --version, uv, taskkill, ...) without CREATE_NO_WINDOW makes
/// Windows flash a fresh console window for every call — the GUI status poll runs every 2 s,
/// which is very visible. Call this on every `Command` before spawning.
pub fn hide_window(cmd: &mut Command) -> &mut Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

/// Terminate a detached process and its children. Returns true when it is gone.
pub fn terminate_tree(pid: u32, timeout: Duration) -> bool {
    if !pid_alive(pid) {
        return true;
    }
    #[cfg(windows)]
    {
        let mut cmd = Command::new("taskkill");
        cmd.args(["/PID", &pid.to_string(), "/T", "/F"])
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        hide_window(&mut cmd);
        let _ = cmd.status();
    }
    #[cfg(unix)]
    {
        let group = format!("-{pid}");
        let _ = Command::new("kill")
            .args(["-TERM", "--", &group])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if !pid_alive(pid) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    #[cfg(unix)]
    {
        let group = format!("-{pid}");
        let _ = Command::new("kill")
            .args(["-KILL", "--", &group])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        let hard = Instant::now() + Duration::from_secs(5);
        while Instant::now() < hard {
            if !pid_alive(pid) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    }
    !pid_alive(pid)
}

/// Configure a Command to run detached, with stdout/stderr appended to `log_path`.
///
/// Windows: `CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP` (hidden console, own process
/// group, survives the caller; the Python serve front-end still gets valid stdout handles —
/// DETACHED_PROCESS leaves the log file empty). Unix: `process_group(0)` (new session group).
pub fn spawn_detached(cmd: &mut Command, log_path: &Path) -> std::io::Result<Child> {
    if let Some(dir) = log_path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log_path)?;
    let err = log.try_clone()?;
    cmd.stdin(Stdio::null())
        .stdout(Stdio::from(log))
        .stderr(Stdio::from(err));
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        win::disinherit_stdio();
        cmd.creation_flags(CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    cmd.spawn()
}

/// Private desktop evidence; a PID alone is never authority to stop a process.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct ProcessIdentity {
    pub pid: u32,
    pub executable: PathBuf,
    creation: String,
}

impl ProcessIdentity {
    pub fn read(pid: u32) -> Option<Self> {
        (pid != 0).then(|| desktop_os::identity(pid)).flatten()
    }

    pub fn is_current(&self) -> bool {
        Self::read(self.pid).as_ref() == Some(self)
    }

    pub fn serves(&self, socket: SocketAddr) -> bool {
        self.is_current() && desktop_os::owns_listener(self.pid, socket) && self.is_current()
    }

    pub fn terminate(&self, confirm: impl FnOnce() -> bool) -> bool {
        desktop_os::terminate(self, confirm)
    }
}

pub(crate) fn desktop_ips() -> Vec<IpAddr> {
    desktop_os::interface_ips()
}

/// Check that an address can be bound without ever listening on it.
pub(crate) fn desktop_bind_available(addr: SocketAddr) -> bool {
    desktop_os::bind_available(addr)
}

#[cfg(any(target_os = "linux", windows))]
#[repr(C, align(4))]
struct RawSocketAddress([u8; 28]);

#[cfg(any(target_os = "linux", windows))]
fn socket_address(addr: SocketAddr, inet6: u16) -> (RawSocketAddress, std::ffi::c_int) {
    let mut raw = [0; 28];
    raw[2..4].copy_from_slice(&addr.port().to_be_bytes());
    let len = match addr {
        SocketAddr::V4(addr) => {
            raw[..2].copy_from_slice(&2u16.to_ne_bytes());
            raw[4..8].copy_from_slice(&addr.ip().octets());
            16
        }
        SocketAddr::V6(addr) => {
            raw[..2].copy_from_slice(&inet6.to_ne_bytes());
            raw[4..8].copy_from_slice(&addr.flowinfo().to_be_bytes());
            raw[8..24].copy_from_slice(&addr.ip().octets());
            raw[24..28].copy_from_slice(&addr.scope_id().to_ne_bytes());
            28
        }
    };
    (RawSocketAddress(raw), len)
}

pub(crate) fn desktop_process_gone(pid: u32) -> bool {
    pid != 0 && desktop_os::gone(pid)
}

fn listener_matches(listener: SocketAddr, peer: SocketAddr) -> bool {
    let ip = listener.ip();
    listener.port() == peer.port()
        && (ip == peer.ip()
            || (ip.is_unspecified() && (ip.is_ipv6() || peer.is_ipv4()))
            || matches!(ip, IpAddr::V6(v6) if v6.to_ipv4_mapped().map(IpAddr::V4) == Some(peer.ip())))
}

#[cfg(target_os = "linux")]
mod desktop_os {
    use super::*;
    use std::collections::HashSet;
    use std::ffi::{c_int, c_long, c_void};
    use std::net::{Ipv4Addr, Ipv6Addr};
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    use std::os::unix::fs::MetadataExt;
    use std::sync::OnceLock;

    pub(super) fn identity(pid: u32) -> Option<ProcessIdentity> {
        fn start(proc: &Path) -> Option<String> {
            let stat = std::fs::read_to_string(proc.join("stat")).ok()?;
            let (_, fields) = stat.rsplit_once(") ")?;
            let mut fields = fields.split_whitespace();
            if matches!(fields.next()?, "Z" | "X") {
                return None;
            }
            Some(fields.nth(18)?.to_owned()) // field 22, after the command and state
        }
        static BOOT: OnceLock<Option<String>> = OnceLock::new();
        let boot = BOOT
            .get_or_init(|| std::fs::read_to_string("/proc/sys/kernel/random/boot_id").ok())
            .as_ref()?;
        let proc = Path::new("/proc").join(pid.to_string());
        let ticks = start(&proc)?;
        let image = proc.join("exe");
        let executable = std::fs::read_link(&image).ok()?;
        let meta = std::fs::metadata(image).ok()?;
        if start(&proc)? != ticks {
            return None;
        }
        Some(ProcessIdentity {
            pid,
            executable,
            creation: format!("{}:{ticks}:{}:{}", boot.trim(), meta.dev(), meta.ino()),
        })
    }

    fn tcp_rows(text: &str, ipv6: bool) -> impl Iterator<Item = (SocketAddr, u64)> + '_ {
        text.lines().skip(1).filter_map(move |line| {
            let mut f = line.split_whitespace();
            let (address, port) = f.nth(1)?.split_once(':')?;
            if f.nth(1)? != "0A" {
                return None;
            }
            let ip = if ipv6 {
                let mut octets = [0; 16];
                for (i, word) in octets.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                    word.copy_from_slice(
                        &u32::from_str_radix(address.get(i * 8..i * 8 + 8)?, 16)
                            .ok()?
                            .to_ne_bytes(),
                    );
                }
                IpAddr::V6(Ipv6Addr::from(octets))
            } else {
                IpAddr::V4(Ipv4Addr::from(
                    u32::from_str_radix(address, 16).ok()?.to_ne_bytes(),
                ))
            };
            let addr = SocketAddr::new(ip, u16::from_str_radix(port, 16).ok()?);
            Some((addr, f.nth(5)?.parse().ok()?))
        })
    }

    pub(super) fn owns_listener(pid: u32, socket: SocketAddr) -> bool {
        let Ok(fds) = std::fs::read_dir(format!("/proc/{pid}/fd")) else {
            return false;
        };
        let inodes: HashSet<u64> = fds
            .filter_map(|entry| std::fs::read_link(entry.ok()?.path()).ok())
            .filter_map(|link| {
                link.to_str()?
                    .strip_prefix("socket:[")?
                    .strip_suffix(']')?
                    .parse()
                    .ok()
            })
            .collect();
        let Ok(v4) = std::fs::read_to_string("/proc/net/tcp") else {
            return false;
        };
        let v6 = match std::fs::read_to_string("/proc/net/tcp6") {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(_) => return false,
        };
        owned_matches(
            tcp_rows(&v4, false)
                .chain(tcp_rows(&v6, true))
                .map(|(addr, inode)| (addr, inodes.contains(&inode))),
            socket,
        )
    }

    #[repr(C)]
    struct PollFd {
        fd: c_int,
        events: i16,
        revents: i16,
    }

    #[repr(C)]
    struct IfAddr {
        next: *const IfAddr,
        name: *const std::ffi::c_char,
        flags: u32,
        addr: *const u8,
        netmask: *const u8,
        dst: *const u8,
        data: *const c_void,
    }

    extern "C" {
        fn syscall(number: c_long, ...) -> c_long;
        fn poll(fds: *mut PollFd, nfds: std::ffi::c_ulong, timeout: c_int) -> c_int;
        fn getifaddrs(list: *mut *const IfAddr) -> c_int;
        fn freeifaddrs(list: *const IfAddr);
        fn socket(family: c_int, kind: c_int, protocol: c_int) -> c_int;
        fn setsockopt(fd: c_int, level: c_int, name: c_int, value: *const c_int, len: u32)
            -> c_int;
        fn bind(fd: c_int, addr: *const u8, len: u32) -> c_int;
    }

    fn pidfd(pid: u32) -> std::io::Result<OwnedFd> {
        // Linux x64 and arm64 share these pidfd syscall numbers.
        if !cfg!(any(target_arch = "x86_64", target_arch = "aarch64")) {
            return Err(std::io::ErrorKind::Unsupported.into());
        }
        // SAFETY: pidfd_open returns an owned descriptor pinned to one process.
        let raw = unsafe { syscall(434, pid, 0u32) };
        if raw < 0 {
            Err(std::io::Error::last_os_error())
        } else {
            Ok(unsafe { OwnedFd::from_raw_fd(raw as c_int) })
        }
    }

    fn exited(fd: &OwnedFd, timeout: c_int) -> bool {
        let mut watch = PollFd {
            fd: fd.as_raw_fd(),
            events: 1,
            revents: 0,
        };
        // SAFETY: valid single-element fd array; POLLIN on a pidfd confirms exit.
        unsafe { poll(&mut watch, 1, timeout) > 0 && watch.revents & 1 != 0 }
    }

    pub(super) fn gone(pid: u32) -> bool {
        match pidfd(pid) {
            Ok(fd) => exited(&fd, 0),
            Err(e) => e.raw_os_error() == Some(3), // ESRCH, not restricted or missing /proc
        }
    }

    pub(super) fn terminate(expected: &ProcessIdentity, confirm: impl FnOnce() -> bool) -> bool {
        let Ok(fd) = pidfd(expected.pid) else {
            return false;
        };
        if !expected.is_current() || !confirm() || !expected.is_current() {
            return false;
        }
        // SAFETY: signal the pinned fd, never the PID or a process group. No siginfo payload.
        if unsafe { syscall(424, fd.as_raw_fd(), 15i32, std::ptr::null::<c_void>(), 0u32) } != 0 {
            return false;
        }
        exited(&fd, 10_000)
    }

    pub(super) fn bind_available(addr: SocketAddr) -> bool {
        let (raw, len) = socket_address(addr, 10);
        // SAFETY: open a TCP socket with SOCK_CLOEXEC, then own the returned fd.
        let fd = unsafe { socket(if addr.is_ipv4() { 2 } else { 10 }, 1 | 0o2000000, 0) };
        if fd < 0 {
            return false;
        }
        let fd = unsafe { OwnedFd::from_raw_fd(fd) };
        // SAFETY: valid option and sockaddr buffers. SO_REUSEADDR permits TIME_WAIT,
        // not an active TCP listener. SO_REUSEPORT is deliberately not used.
        unsafe {
            setsockopt(fd.as_raw_fd(), 1, 2, &1, 4) == 0
                && bind(fd.as_raw_fd(), raw.0.as_ptr(), len as u32) == 0
        }
    }

    pub(super) fn interface_ips() -> Vec<IpAddr> {
        let mut list = std::ptr::null();
        let mut result = Vec::new();
        // SAFETY: getifaddrs owns the list until freeifaddrs. Check the family before
        // reading the address at the sockaddr_in / sockaddr_in6 ABI offset.
        unsafe {
            if getifaddrs(&mut list) != 0 {
                return result;
            }
            let mut cur = list;
            while let Some(row) = cur.as_ref() {
                cur = row.next;
                if row.flags & 1 == 0 || row.addr.is_null() {
                    continue;
                }
                match row.addr.cast::<u16>().read_unaligned() {
                    2 => result.push(
                        Ipv4Addr::from(row.addr.add(4).cast::<[u8; 4]>().read_unaligned()).into(),
                    ),
                    10 => {
                        let ip =
                            Ipv6Addr::from(row.addr.add(8).cast::<[u8; 16]>().read_unaligned());
                        if !ip.is_unicast_link_local() {
                            result.push(ip.into());
                        }
                    }
                    _ => {}
                }
            }
            freeifaddrs(list);
        }
        result
    }
}

#[cfg(windows)]
mod desktop_os {
    use super::*;
    use std::ffi::{c_int, c_void, OsString};
    use std::net::{Ipv4Addr, Ipv6Addr};
    use std::os::windows::ffi::OsStringExt;
    use std::os::windows::io::{
        AsRawHandle, FromRawHandle, FromRawSocket, OwnedHandle, OwnedSocket,
    };
    use windows_sys::Win32::Foundation::{
        GetLastError, ERROR_INVALID_PARAMETER, FILETIME, WAIT_OBJECT_0, WAIT_TIMEOUT,
    };
    use windows_sys::Win32::System::Threading::{
        GetProcessTimes, OpenProcess, QueryFullProcessImageNameW, TerminateProcess,
        WaitForSingleObject, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
        PROCESS_TERMINATE,
    };

    fn open(pid: u32, access: u32) -> Option<OwnedHandle> {
        // SAFETY: the returned non-null handle belongs to the caller.
        let raw = unsafe {
            OpenProcess(
                access | PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
                0,
                pid,
            )
        };
        (!raw.is_null()).then(|| unsafe { OwnedHandle::from_raw_handle(raw) })
    }

    fn read(pid: u32, handle: &OwnedHandle) -> Option<ProcessIdentity> {
        let raw = handle.as_raw_handle();
        let mut times: [FILETIME; 4] = std::array::from_fn(|_| FILETIME {
            dwLowDateTime: 0,
            dwHighDateTime: 0,
        });
        let [created, exited, kernel, user] = &mut times;
        let mut image = vec![0u16; 32768];
        let mut len = image.len() as u32;
        // SAFETY: all out parameters point to writable storage of the indicated size.
        if unsafe {
            WaitForSingleObject(raw, 0) != WAIT_TIMEOUT
                || GetProcessTimes(raw, created, exited, kernel, user) == 0
                || QueryFullProcessImageNameW(raw, 0, image.as_mut_ptr(), &mut len) == 0
        } {
            return None;
        }
        let executable = PathBuf::from(OsString::from_wide(image.get(..len as usize)?))
            .canonicalize()
            .ok()?;
        Some(ProcessIdentity {
            pid,
            executable,
            creation: format!("{}:{}", created.dwHighDateTime, created.dwLowDateTime),
        })
    }

    pub(super) fn identity(pid: u32) -> Option<ProcessIdentity> {
        read(pid, &open(pid, 0)?)
    }

    pub(super) fn gone(pid: u32) -> bool {
        // SAFETY: wait on a valid handle, or inspect the failed OpenProcess error.
        unsafe {
            match open(pid, 0) {
                Some(handle) => WaitForSingleObject(handle.as_raw_handle(), 0) == WAIT_OBJECT_0,
                None => GetLastError() == ERROR_INVALID_PARAMETER,
            }
        }
    }

    pub(super) fn terminate(expected: &ProcessIdentity, confirm: impl FnOnce() -> bool) -> bool {
        let Some(handle) = open(expected.pid, PROCESS_TERMINATE) else {
            return false;
        };
        if read(expected.pid, &handle).as_ref() != Some(expected)
            || !confirm()
            || read(expected.pid, &handle).as_ref() != Some(expected)
        {
            return false;
        }
        // SAFETY: only the verified handle to the recorded process is used, not a PID.
        unsafe {
            TerminateProcess(handle.as_raw_handle(), 1) != 0
                && WaitForSingleObject(handle.as_raw_handle(), 10_000) == WAIT_OBJECT_0
        }
    }

    #[link(name = "ws2_32")]
    extern "system" {
        fn WSASocketW(
            family: c_int,
            kind: c_int,
            protocol: c_int,
            info: *const c_void,
            group: u32,
            flags: u32,
        ) -> usize;
        fn setsockopt(
            fd: usize,
            level: c_int,
            name: c_int,
            value: *const c_int,
            len: c_int,
        ) -> c_int;
        fn bind(fd: usize, addr: *const u8, len: c_int) -> c_int;
    }

    pub(super) fn bind_available(addr: SocketAddr) -> bool {
        let (raw, len) = socket_address(addr, 23);
        // Initialize Winsock through std. No TCP listener is created by this check.
        let Ok(_winsock) = std::net::UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)) else {
            return false;
        };
        // SAFETY: own the returned socket; use exclusive bind and valid ABI buffers.
        unsafe {
            let fd = WSASocketW(
                if addr.is_ipv4() { 2 } else { 23 },
                1,
                6,
                std::ptr::null(),
                0,
                0x80, // WSA_FLAG_NO_HANDLE_INHERIT
            );
            if fd == usize::MAX {
                return false;
            }
            let _socket = OwnedSocket::from_raw_socket(fd as _);
            setsockopt(fd, 0xffff, -5, &1, 4) == 0 && bind(fd, raw.0.as_ptr(), len) == 0
        }
    }

    // MIB_UNICASTIPADDRESS_ROW and the table header from IP Helper. The
    // sockaddr union is 28 bytes; the first row follows the aligned count.
    #[repr(C)]
    struct AddressRow {
        address: RawSocketAddress,
        luid: u64,
        index: u32,
        prefix_origin: i32,
        suffix_origin: i32,
        valid_lifetime: u32,
        preferred_lifetime: u32,
        prefix_len: u8,
        skip_as_source: u8,
        dad_state: i32,
        scope: u32,
        created: i64,
    }

    #[repr(C)]
    struct AddressTable {
        count: u32,
        rows: [AddressRow; 0],
    }

    #[link(name = "iphlpapi")]
    extern "system" {
        fn GetExtendedTcpTable(
            table: *mut c_void,
            size: *mut u32,
            sort: i32,
            family: u32,
            class: i32,
            reserved: u32,
        ) -> u32;
        fn GetUnicastIpAddressTable(family: u16, table: *mut *mut AddressTable) -> u32;
        fn FreeMibTable(table: *mut c_void);
    }

    fn table(call: impl Fn(*mut c_void, &mut u32) -> u32, words: usize) -> Option<Vec<u32>> {
        let mut bytes = 0;
        if call(std::ptr::null_mut(), &mut bytes) != 122 {
            // ERROR_INSUFFICIENT_BUFFER
            return None;
        }
        let mut data = vec![0u32; (bytes as usize).div_ceil(4)];
        if call(data.as_mut_ptr().cast(), &mut bytes) != 0 {
            return None;
        }
        let end = 1 + *data.first()? as usize * words;
        (end <= data.len()).then(|| {
            data.truncate(end);
            data
        })
    }

    pub(super) fn owns_listener(pid: u32, socket: SocketAddr) -> bool {
        let mut rows = Vec::new();
        for (family, words) in [(2, 6), (23, 14)] {
            // SAFETY: size query with null, then an aligned buffer. Class 3 is OWNER_PID_LISTENER.
            let Some(table) = table(
                |buf, size| unsafe { GetExtendedTcpTable(buf, size, 0, family, 3, 0) },
                words,
            ) else {
                return false;
            };
            for row in table[1..].chunks_exact(words) {
                let addr = if family == 2 {
                    SocketAddr::new(
                        Ipv4Addr::from(row[1].to_ne_bytes()).into(),
                        u16::from_be(row[2] as u16),
                    )
                } else {
                    let mut octets = [0; 16];
                    for (out, word) in octets.as_chunks_mut::<4>().0.iter_mut().zip(row) {
                        out.copy_from_slice(&word.to_ne_bytes());
                    }
                    SocketAddr::new(Ipv6Addr::from(octets).into(), u16::from_be(row[5] as u16))
                };
                rows.push((addr, row[words - 1] == pid));
            }
        }
        owned_matches(rows.into_iter(), socket)
    }

    pub(super) fn interface_ips() -> Vec<IpAddr> {
        let mut table = std::ptr::null_mut();
        // SAFETY: AF_UNSPEC requests both families. The returned allocation owns
        // `count` consecutive ABI rows and remains valid until FreeMibTable.
        unsafe {
            if GetUnicastIpAddressTable(0, &mut table) != 0 || table.is_null() {
                return Vec::new();
            }
            let first = std::ptr::addr_of!((*table).rows).cast::<AddressRow>();
            let rows = std::slice::from_raw_parts(first, (*table).count as usize);
            let ips = rows
                .iter()
                .filter_map(|row| {
                    let raw = &row.address.0;
                    match u16::from_ne_bytes(raw[..2].try_into().ok()?) {
                        2 => Some(Ipv4Addr::from(<[u8; 4]>::try_from(&raw[4..8]).ok()?).into()),
                        23 => {
                            let ip = Ipv6Addr::from(<[u8; 16]>::try_from(&raw[8..24]).ok()?);
                            (!ip.is_unicast_link_local()).then_some(ip.into())
                        }
                        _ => None,
                    }
                })
                .collect();
            FreeMibTable(table.cast());
            ips
        }
    }
}

#[cfg(not(any(target_os = "linux", windows)))]
mod desktop_os {
    use super::*;
    pub(super) fn bind_available(_: SocketAddr) -> bool {
        false
    }
    pub(super) fn gone(_: u32) -> bool {
        false
    }
    pub(super) fn identity(_: u32) -> Option<ProcessIdentity> {
        None
    }
    pub(super) fn owns_listener(_: u32, _: SocketAddr) -> bool {
        false
    }
    pub(super) fn terminate(_: &ProcessIdentity, _: impl FnOnce() -> bool) -> bool {
        false
    }
    pub(super) fn interface_ips() -> Vec<IpAddr> {
        Vec::new()
    }
}

#[cfg(any(target_os = "linux", windows))]
fn owned_matches(rows: impl Iterator<Item = (SocketAddr, bool)>, socket: SocketAddr) -> bool {
    let mut found = false;
    for (addr, owned) in rows {
        if listener_matches(addr, socket) {
            if !owned {
                return false; // Includes competing SO_REUSEPORT listeners.
            }
            found = true;
        }
    }
    found
}

fn push_ip(ips: &mut Vec<String>, ip: &str) {
    if !ip.is_empty()
        && !ip.starts_with("127.")
        && !ip.starts_with("169.254.")
        && !ips.iter().any(|x| x == ip)
    {
        ips.push(ip.to_string());
    }
}

/// Likely LAN IPv4 addresses of this machine (best effort, never fails).
pub fn lan_ipv4s() -> Vec<String> {
    let mut ips: Vec<String> = Vec::new();
    if let Ok(sock) = std::net::UdpSocket::bind("0.0.0.0:0") {
        if sock.connect("192.0.2.1:80").is_ok() {
            if let Ok(addr) = sock.local_addr() {
                push_ip(&mut ips, &addr.ip().to_string());
            }
        }
    }
    let host = std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .unwrap_or_default();
    if !host.is_empty() {
        use std::net::ToSocketAddrs;
        if let Ok(addrs) = (host.as_str(), 80u16).to_socket_addrs() {
            for a in addrs {
                if let std::net::IpAddr::V4(v4) = a.ip() {
                    push_ip(&mut ips, &v4.to_string());
                }
            }
        }
    }
    ips
}

/// First NVIDIA GPU as reported by nvidia-smi.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Gpu {
    pub name: String,
    pub vram_used_mib: Option<f64>,
    pub vram_total_mib: Option<f64>,
    pub util_pct: Option<f64>,
    pub power_w: Option<f64>,
    pub temp_c: Option<f64>,
}

pub fn gpu_info() -> Option<Gpu> {
    let mut cmd = Command::new("nvidia-smi");
    cmd.args([
        "--query-gpu=name,memory.used,memory.total,utilization.gpu,power.draw,temperature.gpu",
        "--format=csv,noheader,nounits",
    ]);
    hide_window(&mut cmd);
    let out = cmd.output().ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let line = text.lines().find(|l| !l.trim().is_empty())?;
    let parts: Vec<&str> = line.split(',').map(|p| p.trim()).collect();
    if parts.len() < 6 {
        return None;
    }
    let num = |s: &str| s.parse::<f64>().ok();
    Some(Gpu {
        name: parts[0].to_string(),
        vram_used_mib: num(parts[1]),
        vram_total_mib: num(parts[2]),
        util_pct: num(parts[3]),
        power_w: num(parts[4]),
        temp_c: num(parts[5]),
    })
}

/// Look up an executable on PATH (checks .exe on Windows).
pub fn find_in_path(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path) {
        let direct = dir.join(name);
        if direct.is_file() {
            return Some(direct);
        }
        if cfg!(windows) {
            for ext in ["exe", "EXE", "cmd", "bat"] {
                let p = dir.join(format!("{name}.{ext}"));
                if p.is_file() {
                    return Some(p);
                }
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn self_alive_bogus_dead() {
        assert!(pid_alive(std::process::id()));
        assert!(!pid_alive(0));
        assert!(!pid_alive(4_000_000_000));
    }

    #[test]
    fn desktop_refuses_same_pid_with_different_creation_or_executable() {
        let actual = ProcessIdentity::read(std::process::id()).unwrap();
        assert!(actual.is_current());
        let mut wrong = actual.clone();
        wrong.creation = "another-creation".into();
        assert!(!wrong.is_current());
        assert!(!wrong.terminate(|| panic!("must not reach the effect boundary")));
        let mut wrong = actual;
        wrong.executable = PathBuf::from("other-basalt");
        assert!(!wrong.is_current());
        assert!(!wrong.terminate(|| panic!("must not reach the effect boundary")));
    }

    #[test]
    fn desktop_matches_the_actual_listener_not_just_its_port() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let local = listener.local_addr().unwrap();
        let identity = ProcessIdentity::read(std::process::id()).unwrap();
        assert!(identity.serves(local));
        assert!(!identity.serves(SocketAddr::new("127.0.0.2".parse().unwrap(), local.port())));
        drop(listener);
        assert!(!identity.serves(local));
    }

    #[test]
    fn platform_tag_is_known() {
        let t = platform_tag().unwrap();
        assert!(
            ["windows-x64", "windows-arm64", "linux-x64", "linux-arm64"].contains(&t),
            "{t}"
        );
    }

    #[test]
    fn lan_ips_are_reasonable() {
        for ip in lan_ipv4s() {
            assert!(ip != "127.0.0.1" && ip != "0.0.0.0", "{ip}");
        }
    }
}

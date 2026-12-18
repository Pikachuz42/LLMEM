//! OS helpers: platform tag, engine binary, detached processes, pid checks, GPU info.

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

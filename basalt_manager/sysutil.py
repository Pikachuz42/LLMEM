"""OS-specific helpers: platform tags, detached processes, pid checks, GPU info."""
from __future__ import annotations

import os
import platform
import shutil
import signal
import socket
import subprocess
import sys
import time

IS_WINDOWS = os.name == "nt"
IS_LINUX = sys.platform.startswith("linux")


def platform_tag() -> str:
    """Release asset platform tag, e.g. windows-x64 / linux-x64 / linux-arm64."""
    machine = (platform.machine() or "").lower()
    arm = machine in ("arm64", "aarch64")
    if sys.platform.startswith("win"):
        return "windows-arm64" if arm else "windows-x64"
    if IS_LINUX:
        return "linux-arm64" if arm else "linux-x64"
    raise RuntimeError(f"unsupported platform: {sys.platform} ({machine})")


def engine_binary(engine_dir: str) -> str:
    """Path of bin/basalt(.exe) inside an engine directory."""
    exe = "basalt.exe" if IS_WINDOWS else "basalt"
    return os.path.join(engine_dir, "bin", exe)


def pid_alive(pid: int) -> bool:
    """True if a process with this pid exists."""
    try:
        pid = int(pid)
    except (TypeError, ValueError):
        return False
    if pid <= 0:
        return False
    if IS_WINDOWS:
        PROCESS_QUERY_LIMITED_INFORMATION = 0x1000
        STILL_ACTIVE = 259
        h = ctypes_open_process(PROCESS_QUERY_LIMITED_INFORMATION, pid)
        if not h:
            return False
        try:
            code = ctypes_exit_code(h)
            return code == STILL_ACTIVE
        finally:
            ctypes_close_handle(h)
    try:
        os.kill(pid, 0)
        return True
    except ProcessLookupError:
        return False
    except PermissionError:
        return True


# -- tiny ctypes wrappers kept separate so the module imports on any OS -------

def ctypes_open_process(access: int, pid: int):
    import ctypes

    kernel32 = ctypes.windll.kernel32
    kernel32.OpenProcess.restype = ctypes.c_void_p
    return kernel32.OpenProcess(access, False, int(pid))


def ctypes_exit_code(handle) -> int:
    import ctypes

    code = ctypes.c_ulong(0)
    kernel32 = ctypes.windll.kernel32
    kernel32.GetExitCodeProcess.argtypes = [ctypes.c_void_p, ctypes.POINTER(ctypes.c_ulong)]
    ok = kernel32.GetExitCodeProcess(handle, ctypes.byref(code))
    return int(code.value) if ok else 0


def ctypes_close_handle(handle) -> None:
    import ctypes

    ctypes.windll.kernel32.CloseHandle(ctypes.c_void_p(handle))


def terminate_tree(pid: int, timeout: float = 20.0) -> bool:
    """Terminate a detached process and its children. Returns True when it is gone."""
    if not pid_alive(pid):
        return True
    if IS_WINDOWS:
        subprocess.run(
            ["taskkill", "/PID", str(int(pid)), "/T", "/F"],
            capture_output=True,
            text=True,
            errors="replace",
        )
    else:
        try:
            os.killpg(os.getpgid(pid), signal.SIGTERM)
        except (ProcessLookupError, PermissionError):
            try:
                os.kill(pid, signal.SIGTERM)
            except ProcessLookupError:
                pass
    deadline = time.time() + timeout
    while time.time() < deadline:
        if not pid_alive(pid):
            return True
        time.sleep(0.25)
    if not IS_WINDOWS:
        try:
            os.killpg(os.getpgid(pid), signal.SIGKILL)
        except (ProcessLookupError, PermissionError):
            try:
                os.kill(pid, signal.SIGKILL)
            except ProcessLookupError:
                pass
        deadline = time.time() + 5
        while time.time() < deadline:
            if not pid_alive(pid):
                return True
            time.sleep(0.2)
    return not pid_alive(pid)


def spawn_detached(cmd, cwd: str, log_path: str, env: dict):
    """Start a detached process whose stdout/stderr are appended to log_path."""
    os.makedirs(os.path.dirname(log_path) or ".", exist_ok=True)
    log = open(log_path, "ab", buffering=0)
    kwargs = dict(
        cwd=cwd,
        stdin=subprocess.DEVNULL,
        stdout=log,
        stderr=subprocess.STDOUT,
        env=env,
        close_fds=True,
    )
    if IS_WINDOWS:
        # hidden console + own process group: survives the caller, and the Python serve front-end
        # still gets valid stdout handles (DETACHED_PROCESS leaves the log file empty)
        flags = 0
        flags |= getattr(subprocess, "CREATE_NO_WINDOW", 0x08000000)
        flags |= getattr(subprocess, "CREATE_NEW_PROCESS_GROUP", 0x00000200)
        kwargs["creationflags"] = flags
    else:
        kwargs["start_new_session"] = True
    try:
        return subprocess.Popen(cmd, **kwargs)
    finally:
        log.close()  # the child holds its own duplicate of the handle


def lan_ipv4s() -> list[str]:
    """Likely LAN IPv4 addresses of this machine (best effort, never fails)."""
    ips: list[str] = []

    def add(ip: str) -> None:
        if ip and ip not in ips and not ip.startswith("127.") and not ip.startswith("169.254."):
            ips.append(ip)

    try:
        s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
        try:
            s.connect(("192.0.2.1", 80))  # UDP connect sends no packets
            add(s.getsockname()[0])
        finally:
            s.close()
    except OSError:
        pass
    try:
        for info in socket.getaddrinfo(socket.gethostname(), None, socket.AF_INET):
            add(info[4][0])
    except OSError:
        pass
    return ips


def gpu_info():
    """First NVIDIA GPU as reported by nvidia-smi, or None when unavailable."""
    exe = shutil.which("nvidia-smi")
    if not exe:
        return None
    fields = "name,memory.used,memory.total,utilization.gpu,power.draw,temperature.gpu"
    try:
        out = subprocess.run(
            [exe, "--query-gpu=" + fields, "--format=csv,noheader,nounits"],
            capture_output=True,
            text=True,
            errors="replace",
            timeout=6,
        )
    except Exception:
        return None
    lines = [ln for ln in (out.stdout or "").strip().splitlines() if ln.strip()]
    if not lines:
        return None
    parts = [p.strip() for p in lines[0].split(",")]
    if len(parts) < 6:
        return None

    def num(x):
        try:
            return float(x)
        except ValueError:
            return None

    return {
        "name": parts[0],
        "vram_used_mib": num(parts[1]),
        "vram_total_mib": num(parts[2]),
        "util_pct": num(parts[3]),
        "power_w": num(parts[4]),
        "temp_c": num(parts[5]),
    }

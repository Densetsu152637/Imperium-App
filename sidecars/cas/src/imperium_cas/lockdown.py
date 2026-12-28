"""The operating system's own lock around one worker (worker side).

The worker calls `lock()` after its warm-up and before it reads a request, then `prove()` on the
front's probe file, then (Linux, macOS) sets its resource limits and calls `zero_limits()`. A
step that cannot be set up returns `False`; the front then calculates nothing.

- Linux: parent-death signal; a Landlock rule set that handles every file right and allows none;
  a seccomp filter that lets a computing worker's calls through, answers calls that name a path
  with `EPERM`, and ends the process (`SIGSYS`) for every other call. Both are needed: Landlock
  does not restrict `chmod`, `chown`, times or extended attributes.
- macOS: `sandbox_init` with a profile that denies by default. Seatbelt denies network use, the
  descriptor limit (`zero_limits`) denies socket creation: macOS 26 lets a bare `socket()` through
  the profile.
- Windows: the process lowers its own token to low integrity, which blocks changes to normally
  labelled files and processes, but not reading or the network. Its job (the front's) allows no
  second process and no desktop access.
"""

import ctypes
import os
import sys
import threading
from ctypes import wintypes

from . import landlock

if sys.platform != "win32":
    import resource

LINUX = sys.platform.startswith("linux")
PR_SET_PDEATHSIG = 1
PR_SET_SECCOMP = 22
PR_SET_NO_NEW_PRIVS = 38
SECCOMP_MODE_FILTER = 2
SIGKILL = 9
EPERM = 1

LOAD = 0x20  # BPF_LD | BPF_W | BPF_ABS
JUMP_EQUAL = 0x15
JUMP_AT_LEAST = 0x35
AND = 0x54  # BPF_ALU | BPF_AND | BPF_K
RETURN = 0x06
ALLOW = 0x7FFF0000
KILL = 0x80000000  # SECCOMP_RET_KILL_PROCESS
REFUSE = 0x00050000 | EPERM  # SECCOMP_RET_ERRNO
X32 = 0x40000000  # x86-64 numbers from here on are the x32 ABI

AUDIT_ARCH = {"x86_64": 0xC000003E, "aarch64": 0xC00000B7}
# What a warmed-up, computing worker calls: its two pipes, memory, clocks, signals, its own
# limits and identity, and its exit. `stat` shows a file's size and times, never its content.
ALLOWED = {
    "x86_64": {
        "read": 0,
        "write": 1,
        "close": 3,
        "fstat": 5,
        "poll": 7,
        "lseek": 8,
        "mmap": 9,
        "mprotect": 10,
        "munmap": 11,
        "brk": 12,
        "rt_sigaction": 13,
        "rt_sigprocmask": 14,
        "rt_sigreturn": 15,
        "readv": 19,
        "writev": 20,
        "sched_yield": 24,
        "mremap": 25,
        "madvise": 28,
        "nanosleep": 35,
        "getpid": 39,
        "gettimeofday": 96,
        "getrlimit": 97,
        "getrusage": 98,
        "getppid": 110,
        "sigaltstack": 131,
        "setrlimit": 160,
        "gettid": 186,
        "restart_syscall": 219,
        "clock_gettime": 228,
        "clock_getres": 229,
        "clock_nanosleep": 230,
        "exit": 60,
        "exit_group": 231,
        "newfstatat": 262,
        "pselect6": 270,
        "ppoll": 271,
        "set_robust_list": 273,
        "getrandom": 318,
        "membarrier": 324,
        "statx": 332,
        "rseq": 334,
    },
    "aarch64": {
        "close": 57,
        "lseek": 62,
        "read": 63,
        "write": 64,
        "readv": 65,
        "writev": 66,
        "pselect6": 72,
        "ppoll": 73,
        "newfstatat": 79,
        "fstat": 80,
        "exit": 93,
        "exit_group": 94,
        "set_robust_list": 99,
        "nanosleep": 101,
        "clock_gettime": 113,
        "clock_getres": 114,
        "clock_nanosleep": 115,
        "sched_yield": 124,
        "restart_syscall": 128,
        "sigaltstack": 132,
        "rt_sigaction": 134,
        "rt_sigprocmask": 135,
        "rt_sigreturn": 139,
        "getrlimit": 163,
        "setrlimit": 164,
        "getrusage": 165,
        "gettimeofday": 169,
        "getpid": 172,
        "getppid": 173,
        "gettid": 178,
        "brk": 214,
        "munmap": 215,
        "mremap": 216,
        "mmap": 222,
        "mprotect": 226,
        "madvise": 233,
        "getrandom": 278,
        "membarrier": 283,
        "statx": 291,
        "rseq": 293,
    },
}
# Calls that name or change a file by path (and `ioctl`, which `isatty` uses): refused, not fatal.
REFUSED = {
    "x86_64": (
        2,
        4,
        6,
        16,
        21,
        76,
        77,
        79,
        82,
        83,
        84,
        85,
        86,
        87,
        88,
        89,
        90,
        91,
        92,
        93,
        94,
        132,
        133,
        188,
        189,
        190,
        197,
        198,
        199,
        217,
        235,
        257,
        258,
        259,
        260,
        261,
        263,
        264,
        265,
        266,
        267,
        268,
        269,
        280,
        316,
        437,
        439,
        452,
    ),
    "aarch64": (
        5,
        6,
        7,
        14,
        15,
        16,
        17,
        29,
        33,
        34,
        35,
        36,
        37,
        38,
        45,
        46,
        48,
        52,
        53,
        54,
        55,
        56,
        61,
        78,
        88,
        276,
        437,
        439,
        452,
    ),
}
# `futex` with any operation but the priority-inheritance ones, which name a thread by number.
FUTEX = {"x86_64": 202, "aarch64": 98}
FUTEX_PRIORITY = (6, 7, 8, 11, 12, 13)
FUTEX_OPERATION = 0x7F  # without the private and clock flags
# Allowed only when the first argument is one of these: itself (and 0, "myself", for limits and
# affinity).
OWN_PROCESS = {
    "x86_64": {"tgkill": 234, "prlimit64": 302, "sched_getaffinity": 204},
    "aarch64": {"tgkill": 131, "prlimit64": 261, "sched_getaffinity": 123},
}

# Allowed only with one of these commands (the second argument): `F_GETFD`, `F_SETFD`, `F_GETFL`.
COMMAND_CALLS = {"x86_64": {"fcntl": 72}, "aarch64": {"fcntl": 25}}
DESCRIPTOR_COMMANDS = (1, 2, 3)

PROFILE = b"(version 1)(deny default)"
LOW_INTEGRITY = "S-1-16-4096"
LOW_RID = 0x1000
TOKEN_QUERY_AND_ADJUST_DEFAULT = 0x0008 | 0x0080
TOKEN_INTEGRITY_LEVEL = 25
SE_GROUP_INTEGRITY = 0x20


class Filter(ctypes.Structure):
    _fields_ = [
        ("code", ctypes.c_uint16),
        ("jt", ctypes.c_uint8),
        ("jf", ctypes.c_uint8),
        ("k", ctypes.c_uint32),
    ]


class Program(ctypes.Structure):
    _fields_ = [("len", ctypes.c_uint16), ("filter", ctypes.POINTER(Filter))]


class Label(ctypes.Structure):
    """`TOKEN_MANDATORY_LABEL`: one `SID_AND_ATTRIBUTES`."""

    _fields_ = [("sid", ctypes.c_void_p), ("attributes", wintypes.DWORD)]


def machine() -> str:
    return os.uname().machine


def parent_death() -> bool:
    """Linux: be killed when the front goes; `False` if it has gone already."""
    parent = os.getppid()
    libc = ctypes.CDLL(None, use_errno=True)
    if libc.prctl(PR_SET_PDEATHSIG, SIGKILL, 0, 0, 0) != 0:
        return False
    return os.getppid() == parent


def watch_parent() -> bool:
    """macOS has no parent-death signal: a thread ends the worker when its front is gone. A worker
    stuck in C code keeps the thread waiting and ends at its CPU limit."""
    parent = os.getppid()
    tick = threading.Event()

    def watch() -> None:
        while parent != 1 and os.getppid() == parent:
            tick.wait(0.2)
        os._exit(1)

    threading.Thread(target=watch, daemon=True).start()
    return True


def landlock_files() -> bool:
    """Linux: every file right the kernel knows is handled, and none is allowed."""
    try:
        version = landlock.abi()
        rights = 13 + (version >= 2) + (version >= 3) + (version >= 5)
        attr = landlock.RulesetAttr((1 << rights) - 1)
        size = ctypes.c_size_t(ctypes.sizeof(attr))
        ruleset = landlock.syscall(
            landlock.SYS_CREATE_RULESET, ctypes.byref(attr), size, ctypes.c_uint32(0)
        )
        try:
            libc = ctypes.CDLL(None, use_errno=True)
            if libc.prctl(PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) != 0:
                return False
            landlock.syscall(landlock.SYS_RESTRICT_SELF, ruleset, ctypes.c_uint32(0))
        finally:
            os.close(ruleset)
    except OSError:
        return False
    return True


def program(name: str, pid: int) -> list[tuple[int, int, int, int]]:
    """The seccomp filter for the processor `name`, as `(code, jt, jf, k)`."""
    steps = [
        (LOAD, 0, 0, 4),  # the calling convention
        (JUMP_EQUAL, 1, 0, AUDIT_ARCH[name]),
        (RETURN, 0, 0, KILL),
        (LOAD, 0, 0, 0),  # the call's number
    ]
    if name == "x86_64":
        steps += [(JUMP_AT_LEAST, 0, 1, X32), (RETURN, 0, 0, KILL)]
    for call, number in OWN_PROCESS[name].items():
        own = [pid] if call == "tgkill" else [pid, 0]
        body = [(LOAD, 0, 0, 16)]  # the first argument's low half
        for value in own:
            body += [(JUMP_EQUAL, 0, 1, value), (RETURN, 0, 0, ALLOW)]
        body.append((RETURN, 0, 0, KILL))
        steps += [(JUMP_EQUAL, 0, len(body), number), *body]
    for number in COMMAND_CALLS[name].values():
        body = [(LOAD, 0, 0, 24)]  # the second argument's low half
        for command in DESCRIPTOR_COMMANDS:
            body += [(JUMP_EQUAL, 0, 1, command), (RETURN, 0, 0, ALLOW)]
        body.append((RETURN, 0, 0, REFUSE))  # every other command
        steps += [(JUMP_EQUAL, 0, len(body), number), *body]
    body = [(LOAD, 0, 0, 24), (AND, 0, 0, FUTEX_OPERATION)]
    for operation in FUTEX_PRIORITY:
        body += [(JUMP_EQUAL, 0, 1, operation), (RETURN, 0, 0, REFUSE)]
    body.append((RETURN, 0, 0, ALLOW))
    steps += [(JUMP_EQUAL, 0, len(body), FUTEX[name]), *body]
    for number in ALLOWED[name].values():
        steps += [(JUMP_EQUAL, 0, 1, number), (RETURN, 0, 0, ALLOW)]
    for number in REFUSED[name]:
        steps += [(JUMP_EQUAL, 0, 1, number), (RETURN, 0, 0, REFUSE)]
    steps.append((RETURN, 0, 0, KILL))
    return steps


def seccomp() -> bool:
    """Linux: install the filter; `False` on another processor or without seccomp."""
    name = machine()
    if name not in AUDIT_ARCH:
        return False
    steps = program(name, os.getpid())
    filters = (Filter * len(steps))(*(Filter(*step) for step in steps))
    loaded = Program(len(steps), filters)
    libc = ctypes.CDLL(None, use_errno=True)
    if libc.prctl(PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) != 0:
        return False
    return libc.prctl(PR_SET_SECCOMP, SECCOMP_MODE_FILTER, ctypes.byref(loaded), 0, 0) == 0


def seatbelt() -> bool:
    """macOS: enter a sandbox that denies by default (fails inside another sandbox). It does not
    by itself stop a bare socket from being made."""
    library = ctypes.CDLL("/usr/lib/libSystem.B.dylib", use_errno=True)
    message = ctypes.c_char_p()
    sandbox_init = library.sandbox_init
    sandbox_init.argtypes = [ctypes.c_char_p, ctypes.c_uint64, ctypes.POINTER(ctypes.c_char_p)]
    return sandbox_init(PROFILE, 0, ctypes.byref(message)) == 0


def windows_libraries():
    advapi = ctypes.WinDLL("advapi32", use_last_error=True)
    kernel = ctypes.WinDLL("kernel32", use_last_error=True)
    kernel.GetCurrentProcess.restype = wintypes.HANDLE
    kernel.CloseHandle.argtypes = [wintypes.HANDLE]
    advapi.OpenProcessToken.argtypes = [
        wintypes.HANDLE,
        wintypes.DWORD,
        ctypes.POINTER(wintypes.HANDLE),
    ]
    advapi.ConvertStringSidToSidW.argtypes = [wintypes.LPCWSTR, ctypes.POINTER(ctypes.c_void_p)]
    token_call = [wintypes.HANDLE, ctypes.c_int, ctypes.c_void_p, wintypes.DWORD]
    advapi.SetTokenInformation.argtypes = token_call
    advapi.GetTokenInformation.argtypes = [*token_call, ctypes.POINTER(wintypes.DWORD)]
    advapi.GetLengthSid.argtypes = [ctypes.c_void_p]
    advapi.GetSidSubAuthorityCount.argtypes = [ctypes.c_void_p]
    advapi.GetSidSubAuthorityCount.restype = ctypes.POINTER(ctypes.c_ubyte)
    advapi.GetSidSubAuthority.argtypes = [ctypes.c_void_p, wintypes.DWORD]
    advapi.GetSidSubAuthority.restype = ctypes.POINTER(wintypes.DWORD)
    return advapi, kernel


def integrity_level(advapi, token) -> int | None:
    """The token's integrity level (the last part of its label's SID)."""
    buffer = ctypes.create_string_buffer(128)
    needed = wintypes.DWORD()
    if not advapi.GetTokenInformation(
        token, TOKEN_INTEGRITY_LEVEL, buffer, len(buffer), ctypes.byref(needed)
    ):
        return None
    sid = ctypes.cast(buffer, ctypes.POINTER(Label)).contents.sid
    count = advapi.GetSidSubAuthorityCount(sid).contents.value
    return advapi.GetSidSubAuthority(sid, count - 1).contents.value


def low_integrity() -> bool:
    """Windows: lower this process to low integrity, and read the level back."""
    advapi, kernel = windows_libraries()
    token = wintypes.HANDLE()
    if not advapi.OpenProcessToken(
        kernel.GetCurrentProcess(), TOKEN_QUERY_AND_ADJUST_DEFAULT, ctypes.byref(token)
    ):
        return False
    try:
        sid = ctypes.c_void_p()
        if not advapi.ConvertStringSidToSidW(LOW_INTEGRITY, ctypes.byref(sid)):
            return False
        label = Label(sid, SE_GROUP_INTEGRITY)
        size = ctypes.sizeof(label) + advapi.GetLengthSid(sid)
        if not advapi.SetTokenInformation(token, TOKEN_INTEGRITY_LEVEL, ctypes.byref(label), size):
            return False
        return integrity_level(advapi, token) == LOW_RID
    finally:
        kernel.CloseHandle(token)


def lock() -> dict[str, bool]:
    """Set this system's lock. The order matters: the filter refuses the calls before it."""
    if LINUX:
        return {
            "parent_death": parent_death(),
            "landlock": landlock_files(),
            "seccomp": seccomp(),
        }
    if sys.platform == "darwin":
        return {"parent_death": watch_parent(), "seatbelt": seatbelt()}
    return {"low_integrity": low_integrity()}


def denied(attempt) -> bool:
    """Whether the system answered "not permitted"; another error proves nothing."""
    try:
        attempt()
    except PermissionError:  # EPERM or EACCES
        return True
    except OSError:
        return False
    return False


def prove(path: str) -> bool:
    """Try to change, move, remove and open the front's existing probe file; all must be denied.
    The attempts that would destroy it come last."""
    attempts = [lambda: os.chmod(path, 0o600)]
    if sys.platform != "win32":
        attempts.append(lambda: os.symlink(path, path + ".link"))
    attempts += [
        lambda: os.close(os.open(path, os.O_RDWR)),
        lambda: os.rename(path, path + ".moved"),
        lambda: os.unlink(path),
    ]
    return all([denied(attempt) for attempt in attempts])


def zero_limits() -> bool:
    """Linux and macOS: no new descriptor, no new process, no file that grows. These do not
    stop changes by path, so they never count as the lock itself. On macOS the descriptor limit
    is what denies socket creation."""
    try:
        for kind in (resource.RLIMIT_NOFILE, resource.RLIMIT_NPROC, resource.RLIMIT_FSIZE):
            resource.setrlimit(kind, (0, 0))
    except (OSError, ValueError):
        return False
    return True

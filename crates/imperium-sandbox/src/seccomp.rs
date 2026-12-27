//! The seccomp filter every bubblewrap sandbox runs under.
//!
//! It fails `clone` and `unshare` that ask for `CLONE_NEWUSER` with `EPERM`, and `clone3` with
//! `ENOSYS` (its flags sit behind a pointer a filter cannot read, so libc falls back to `clone`):
//! bubblewrap 0.6 has no `--disable-userns`, and on 0.8 and later it is a second line. It also
//! fails, with `EPERM`, the calls a build or a test never needs and that widen the kernel's
//! attack surface: the key store (`add_key`, `request_key`, `keyctl`), `bpf`, `perf_event_open`,
//! `userfaultfd`, `io_uring_setup`, and the `ioctl`s that push input into a terminal (`TIOCSTI`)
//! or drive the console (`TIOCLINUX`). On x86_64 every x32 call (numbers from `0x40000000` up,
//! under the same architecture word as x86_64's) fails with `ENOSYS`, so none of these is reached
//! under another number. A process of another architecture than the filter was built for is
//! killed: the numbers below would mean other calls to it. It is written as the raw program
//! (`struct sock_filter` records) bubblewrap reads from a file descriptor.

/// `AUDIT_ARCH_X86_64`.
const ARCH_X86_64: u32 = 0xC000_003E;
/// `AUDIT_ARCH_AARCH64`.
const ARCH_AARCH64: u32 = 0xC000_00B7;
/// `__X32_SYSCALL_BIT`: an x32 call is its number with this bit set.
const X32_SYSCALL_BIT: u32 = 0x4000_0000;

const CLONE_NEWUSER: u32 = 0x1000_0000;
const CLONE_THREAD: u32 = 0x0001_0000;
const TIOCSTI: u32 = 0x5412;
const TIOCLINUX: u32 = 0x541C;

const BPF_LD_W_ABS: u16 = 0x20;
const BPF_JEQ_K: u16 = 0x15;
const BPF_JGE_K: u16 = 0x35;
const BPF_JSET_K: u16 = 0x45;
const BPF_RET_K: u16 = 0x06;

const RET_ALLOW: u32 = 0x7FFF_0000;
const RET_KILL_PROCESS: u32 = 0x8000_0000;
const RET_ERRNO: u32 = 0x0005_0000;
const EPERM: u32 = 1;
const ENOSYS: u32 = 38;

/// Offsets into `struct seccomp_data` (the low half of each argument: both architectures are
/// little-endian, and `ioctl`'s request and `clone`'s flags fit in it).
const OFFSET_NR: u32 = 0;
const OFFSET_ARCH: u32 = 4;
const OFFSET_ARGS0: u32 = 16;
const OFFSET_ARGS1: u32 = 24;

/// The system calls that matter, for one architecture.
struct Calls {
    arch: u32,
    /// Whether numbers from [`X32_SYSCALL_BIT`] up are another ABI under the same `arch`.
    x32: bool,
    clone: u32,
    unshare: u32,
    clone3: u32,
    ioctl: u32,
    /// `fork` and `vfork`, where the architecture has them.
    forks: &'static [u32],
    /// Failed with `EPERM` whatever their arguments.
    refused: [u32; 7],
}

const X86_64: Calls = Calls {
    arch: ARCH_X86_64,
    x32: true,
    clone: 56,
    unshare: 272,
    clone3: 435,
    ioctl: 16,
    forks: &[57, 58],
    // add_key, request_key, keyctl, bpf, perf_event_open, userfaultfd, io_uring_setup
    refused: [248, 249, 250, 321, 298, 323, 425],
};

const AARCH64: Calls = Calls {
    arch: ARCH_AARCH64,
    x32: false,
    clone: 220,
    unshare: 97,
    clone3: 435,
    ioctl: 29,
    forks: &[],
    refused: [217, 218, 219, 280, 241, 282, 425],
};

/// The architecture this build runs on, if the filter knows its numbers.
fn native() -> Option<&'static Calls> {
    if cfg!(target_arch = "x86_64") {
        Some(&X86_64)
    } else if cfg!(target_arch = "aarch64") {
        Some(&AARCH64)
    } else {
        None
    }
}

/// The filter for the architecture this build runs on, or `None` where the numbers are not
/// known (the caller then needs a bubblewrap with `--disable-userns`).
pub(crate) fn filter() -> Option<Vec<u8>> {
    native().map(program)
}

/// Where a jump goes.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum To {
    Next,
    Label(Label),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Label {
    Flags,
    Ioctl,
    Thread,
    Allow,
    Enosys,
    Eperm,
    Kill,
}

/// One instruction before its jumps are resolved, with the label it carries, if any.
struct Op {
    label: Option<Label>,
    code: u16,
    jt: To,
    jf: To,
    k: u32,
}

fn op(code: u16, jt: To, jf: To, k: u32) -> Op {
    Op {
        label: None,
        code,
        jt,
        jf,
        k,
    }
}

fn labelled(label: Label, op: Op) -> Op {
    Op {
        label: Some(label),
        ..op
    }
}

fn load(offset: u32) -> Op {
    op(BPF_LD_W_ABS, To::Next, To::Next, offset)
}

fn ret(value: u32) -> Op {
    op(BPF_RET_K, To::Next, To::Next, value)
}

/// [`filter`] for a sandbox that may not start any process: `fork`, `vfork` and a `clone` that
/// does not make a thread also fail with `EPERM` (`clone3` is `ENOSYS`, so libc's threads fall
/// back to `clone`). `None` where the numbers are not known, and the caller must then refuse.
pub fn no_process_filter() -> Option<Vec<u8>> {
    native().map(|calls| build(calls, true))
}

fn program(calls: &Calls) -> Vec<u8> {
    build(calls, false)
}

fn build(calls: &Calls, no_processes: bool) -> Vec<u8> {
    use Label::{Allow, Enosys, Eperm, Flags, Ioctl, Kill, Thread};
    let to = To::Label;
    let mut ops = vec![
        // Refuse another architecture's calls.
        load(OFFSET_ARCH),
        op(BPF_JEQ_K, To::Next, to(Kill), calls.arch),
        load(OFFSET_NR),
    ];
    if calls.x32 {
        ops.push(op(BPF_JGE_K, to(Enosys), To::Next, X32_SYSCALL_BIT));
    }
    for nr in calls.refused {
        ops.push(op(BPF_JEQ_K, to(Eperm), To::Next, nr));
    }
    if no_processes {
        for &nr in calls.forks {
            ops.push(op(BPF_JEQ_K, to(Eperm), To::Next, nr));
        }
    }
    let clone_to = if no_processes { Thread } else { Flags };
    ops.extend([
        op(BPF_JEQ_K, to(Enosys), To::Next, calls.clone3),
        op(BPF_JEQ_K, to(clone_to), To::Next, calls.clone),
        op(BPF_JEQ_K, to(Flags), To::Next, calls.unshare),
        op(BPF_JEQ_K, to(Ioctl), To::Next, calls.ioctl),
        ret(RET_ALLOW),
        // `clone` and `unshare` carry their flags first.
        labelled(Flags, load(OFFSET_ARGS0)),
        op(BPF_JSET_K, to(Eperm), to(Allow), CLONE_NEWUSER),
        // `ioctl`'s request is its second argument.
        labelled(Ioctl, load(OFFSET_ARGS1)),
        op(BPF_JEQ_K, to(Eperm), To::Next, TIOCSTI),
        op(BPF_JEQ_K, to(Eperm), to(Allow), TIOCLINUX),
    ]);
    if no_processes {
        ops.extend([
            labelled(Thread, load(OFFSET_ARGS0)),
            op(BPF_JSET_K, to(Eperm), To::Next, CLONE_NEWUSER),
            op(BPF_JSET_K, to(Allow), to(Eperm), CLONE_THREAD),
        ]);
    }
    ops.extend([
        labelled(Allow, ret(RET_ALLOW)),
        labelled(Enosys, ret(RET_ERRNO | ENOSYS)),
        labelled(Eperm, ret(RET_ERRNO | EPERM)),
        labelled(Kill, ret(RET_KILL_PROCESS)),
    ]);
    // A jump counts the instructions skipped after the one carrying it; classic BPF only jumps
    // ahead, and every label above lies after the jumps to it.
    let at = |label: Label| {
        ops.iter()
            .position(|op| op.label == Some(label))
            .expect("every label is placed")
    };
    let offset = |pc: usize, target: To| -> u8 {
        match target {
            To::Next => 0,
            To::Label(label) => {
                let distance = at(label)
                    .checked_sub(pc + 1)
                    .expect("a label after its jumps");
                u8::try_from(distance).expect("a short program")
            }
        }
    };
    let mut out = Vec::with_capacity(ops.len() * 8);
    for (pc, op) in ops.iter().enumerate() {
        out.extend_from_slice(&op.code.to_ne_bytes());
        out.push(offset(pc, op.jt));
        out.push(offset(pc, op.jf));
        out.extend_from_slice(&op.k.to_ne_bytes());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Runs the program over a call the way the kernel would, for the checks below.
    fn run(bytes: &[u8], arch: u32, nr: u32, args: [u32; 2]) -> u32 {
        let words: Vec<(u16, u8, u8, u32)> = bytes
            .chunks(8)
            .map(|c| {
                (
                    u16::from_ne_bytes([c[0], c[1]]),
                    c[2],
                    c[3],
                    u32::from_ne_bytes([c[4], c[5], c[6], c[7]]),
                )
            })
            .collect();
        let (mut pc, mut acc) = (0usize, 0u32);
        loop {
            let (code, jt, jf, k) = words[pc];
            pc += 1;
            match code {
                BPF_LD_W_ABS => {
                    acc = match k {
                        OFFSET_ARCH => arch,
                        OFFSET_NR => nr,
                        OFFSET_ARGS0 => args[0],
                        OFFSET_ARGS1 => args[1],
                        other => panic!("unexpected load at {other}"),
                    };
                }
                BPF_JEQ_K => pc += usize::from(if acc == k { jt } else { jf }),
                BPF_JGE_K => pc += usize::from(if acc >= k { jt } else { jf }),
                BPF_JSET_K => pc += usize::from(if acc & k != 0 { jt } else { jf }),
                BPF_RET_K => return k,
                other => panic!("unexpected instruction {other:#x}"),
            }
        }
    }

    const EPERM_RET: u32 = RET_ERRNO | EPERM;
    const ENOSYS_RET: u32 = RET_ERRNO | ENOSYS;

    #[test]
    fn a_user_namespace_request_fails_and_everything_else_passes() {
        let filter = program(&X86_64);
        assert_eq!(filter.len() % 8, 0);
        let x86 = |nr, arg0| run(&filter, ARCH_X86_64, nr, [arg0, 0]);
        assert_eq!(x86(56, CLONE_NEWUSER), EPERM_RET);
        assert_eq!(x86(56, CLONE_NEWUSER | 0x11), EPERM_RET);
        assert_eq!(x86(272, CLONE_NEWUSER), EPERM_RET);
        // A thread, a fork, another namespace: allowed.
        assert_eq!(x86(56, 0x0001_0F00), RET_ALLOW);
        assert_eq!(x86(272, 0x0002_0000), RET_ALLOW);
        assert_eq!(x86(0, 0), RET_ALLOW);
        assert_eq!(x86(435, 0), ENOSYS_RET);
    }

    #[test]
    fn the_no_process_filter_lets_threads_through_and_nothing_else() {
        for calls in [&X86_64, &AARCH64] {
            let filter = build(calls, true);
            let call = |nr, arg0| run(&filter, calls.arch, nr, [arg0, 0]);
            for &nr in calls.forks {
                assert_eq!(call(nr, 0), EPERM_RET, "{nr}");
            }
            // A fork through `clone` (SIGCHLD), a vfork (CLONE_VFORK), a new user namespace.
            assert_eq!(call(calls.clone, 0x11), EPERM_RET);
            assert_eq!(call(calls.clone, 0x4111), EPERM_RET);
            assert_eq!(call(calls.clone, CLONE_THREAD | CLONE_NEWUSER), EPERM_RET);
            assert_eq!(call(calls.clone, 0x003D_0F00), RET_ALLOW);
            assert_eq!(call(calls.clone3, 0), ENOSYS_RET);
            assert_eq!(
                run(&filter, calls.arch, calls.ioctl, [0, TIOCSTI]),
                EPERM_RET
            );
        }
    }

    #[test]
    fn x32_calls_never_pass() {
        let filter = program(&X86_64);
        // x32 `unshare(CLONE_NEWUSER)`, and every other x32 call.
        assert_eq!(
            run(&filter, ARCH_X86_64, 0x4000_0110, [CLONE_NEWUSER, 0]),
            ENOSYS_RET
        );
        assert_eq!(run(&filter, ARCH_X86_64, 0x4000_0000, [0, 0]), ENOSYS_RET);
        assert_eq!(run(&filter, ARCH_X86_64, u32::MAX, [0, 0]), ENOSYS_RET);
        // aarch64 has no such numbers, and its filter has no such rule.
        assert_eq!(
            run(&program(&AARCH64), ARCH_AARCH64, 0x4000_0000, [0, 0]),
            RET_ALLOW
        );
    }

    #[test]
    fn the_refused_calls_and_terminal_ioctls_fail() {
        for calls in [&X86_64, &AARCH64] {
            let filter = program(calls);
            for nr in calls.refused {
                assert_eq!(run(&filter, calls.arch, nr, [0, 0]), EPERM_RET, "{nr}");
            }
            let ioctl = |request| run(&filter, calls.arch, calls.ioctl, [0, request]);
            assert_eq!(ioctl(TIOCSTI), EPERM_RET);
            assert_eq!(ioctl(TIOCLINUX), EPERM_RET);
            // TCGETS, which every program that asks "is this a terminal" makes.
            assert_eq!(ioctl(0x5401), RET_ALLOW);
            assert_eq!(
                run(&filter, calls.arch, calls.unshare, [CLONE_NEWUSER, 0]),
                EPERM_RET
            );
            assert_eq!(run(&filter, calls.arch, calls.clone, [0x11, 0]), RET_ALLOW);
            assert_eq!(run(&filter, calls.arch, calls.clone3, [0, 0]), ENOSYS_RET);
        }
    }

    #[test]
    fn another_architecture_is_killed() {
        let filter = program(&X86_64);
        assert_eq!(run(&filter, ARCH_AARCH64, 0, [0, 0]), RET_KILL_PROCESS);
        assert_eq!(run(&filter, 0x4000_0003, 56, [0, 0]), RET_KILL_PROCESS);
        assert_eq!(
            run(&program(&AARCH64), ARCH_X86_64, 0, [0, 0]),
            RET_KILL_PROCESS
        );
    }

    #[test]
    fn the_filter_exists_where_the_numbers_are_known() {
        assert_eq!(
            filter().is_some(),
            cfg!(any(target_arch = "x86_64", target_arch = "aarch64"))
        );
    }
}

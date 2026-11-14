//! The host's limits: what one plugin can cost this process, and what holds
//! when the host it came from is gone.
//!
//! **What these guard: a plugin making the host pay for more than its grant
//! says.** A grant names a memory cap and a deadline. These hold that the
//! cap bounds the host's address space and heap too, not only the plugin's
//! linear memory, and that the deadline holds for every call -- a call into
//! the host, and a call made after the `Host` itself is dropped.
//!
//! The modules are hand-built (`tests/wasm/mkwasm.py` writes them), as a
//! hostile author would build them without the Khora toolchain. Every test
//! here passes with or without an address-space cap on the process: the one
//! that needs a cap puts it on a child process of its own.

use std::time::{Duration, Instant};

use khora_plugin_host::{Error, Grant, Host};

fn module(name: &str) -> Vec<u8> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("wasm").join(format!("{name}.wasm"));
    std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

fn small() -> Grant {
    Grant::new(1 << 20, Duration::from_millis(500)).expect("a grant")
}

/// Runs `call` on another thread and gives up after `limit`: a host call that
/// never returns fails the test instead of hanging it.
fn within<T: Send + 'static>(limit: Duration, call: impl FnOnce() -> T + Send + 'static) -> Option<(T, Duration)> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let started = Instant::now();
        let answer = call();
        let _ = tx.send((answer, started.elapsed()));
    });
    rx.recv_timeout(limit).ok()
}

/// **Eight instances fit in 4 GiB of address space.** What this prevents:
/// each instance reserving wasmtime's default 2 GiB for growth, so a host
/// under an address-space limit (`ulimit -v`, many containers and CI
/// sandboxes) holds one plugin at a time, whatever its grants say.
#[test]
fn eight_instances_fit_in_four_gib_of_address_space() {
    let host = Host::new().expect("a host");
    let bytes = module("spin");
    let held: Vec<_> =
        (0..8).map(|i| host.load(&bytes, small()).unwrap_or_else(|e| panic!("instance {i}: {e:?}"))).collect();
    assert_eq!(held.len(), 8);
}

/// **A host out of address space says so, rather than blaming the module.**
/// A 64 MiB cap on a grant is fine; this process being unable to map it is
/// not the plugin's doing, and a caller must be able to tell the two apart.
///
/// Made to happen by a module whose initial memory is 1 GiB, loaded until a
/// 4 GiB address-space cap is reached. The cap is the test's own: this test
/// runs itself again as a child process with `RLIMIT_AS` set before it
/// starts, and passes if the child does. Setting the limit on this process
/// would cap every other test running in it; leaving it to whoever runs the
/// suite is how CI ran it uncapped, where overcommit lets 16 GiB of untouched
/// mappings through and the test failed.
#[cfg(target_os = "linux")]
#[test]
fn a_host_out_of_address_space_says_so() {
    const CAPPED: &str = "KHORA_PLUGIN_HOST_CAPPED";
    if std::env::var_os(CAPPED).is_some() {
        out_of_address_space_under_a_cap();
        return;
    }
    use std::os::unix::process::CommandExt;
    let mut child = std::process::Command::new(std::env::current_exe().expect("this test binary"));
    child.args(["a_host_out_of_address_space_says_so", "--exact", "--nocapture", "--test-threads", "1"]).env(CAPPED, "1");
    // SAFETY: runs in the child between fork and exec, where only
    // async-signal-safe calls are sound; `setrlimit` is one, and it touches
    // nothing but the `rlimit` on this closure's stack.
    #[allow(unsafe_code)]
    unsafe {
        child.pre_exec(|| {
            let cap = libc::rlimit { rlim_cur: 4 << 30, rlim_max: 4 << 30 };
            if libc::setrlimit(libc::RLIMIT_AS, &cap) == 0 {
                Ok(())
            } else {
                Err(std::io::Error::last_os_error())
            }
        });
    }
    let done = child.output().expect("the capped child runs");
    assert!(
        done.status.success(),
        "under a 4 GiB cap: {}\n{}",
        String::from_utf8_lossy(&done.stdout),
        String::from_utf8_lossy(&done.stderr)
    );
    assert!(String::from_utf8_lossy(&done.stdout).contains("1 passed"), "the child ran nothing");
}

/// Where no address-space limit can be set on a child, the test says why it
/// did not run instead of passing silently. macOS takes `RLIMIT_AS` and
/// answers `EINVAL` (CI's macOS legs, `setrlimit` in `pre_exec`): it does not
/// enforce an address-space limit at all, so there is no cap to test under.
#[cfg(not(target_os = "linux"))]
#[test]
#[ignore = "needs RLIMIT_AS to put a cap on a child process; only Linux enforces one"]
fn a_host_out_of_address_space_says_so() {}

#[cfg(target_os = "linux")]
fn out_of_address_space_under_a_cap() {
    let host = Host::new().expect("a host");
    let bytes = module("gib");
    let mut held = Vec::new();
    for i in 0..16 {
        match host.load(&bytes, Grant::new(2 << 30, Duration::from_millis(500)).expect("a grant")) {
            Ok(plugin) => held.push(plugin),
            Err(Error::OutOfResources(why)) => {
                assert!(i > 0, "the first 1 GiB instance fits: {why}");
                return;
            }
            Err(other) => panic!("a host failing to map memory is not {other:?}"),
        }
    }
    panic!("16 GiB of instances fit; run this binary under `prlimit --as=4294967296`");
}

/// **A table cannot grow the host's heap past a small fixed limit.** What
/// this prevents: `table.grow` by 2^28 elements putting 2 GiB on the host's
/// heap outside the memory cap, or, where the allocation fails, aborting the
/// host process. The grow answers -1 and the host goes on.
#[test]
fn a_table_grow_past_the_limit_answers_minus_one() {
    let host = Host::new().expect("a host");
    let mut plugin = host.load(&module("table_grow_2g"), small()).expect("loads");
    assert_eq!(plugin.call("go", &[]).expect("answers"), -1, "the grow is refused");
    let mut again = host.load(&module("seven"), small()).expect("the host goes on");
    assert_eq!(again.call("go", &[]).expect("answers"), 7);
}

/// **Four grows that would each be 1 GiB are each refused.** The shape that
/// keeps going after one refused grow, so a limit counted per grow rather
/// than per table would let the rest through.
#[test]
fn four_large_table_grows_are_each_refused() {
    let host = Host::new().expect("a host");
    let mut plugin = host.load(&module("table_grow_4x1g"), small()).expect("loads");
    assert_eq!(plugin.call("go", &[]).expect("answers"), -1);
}

/// **A table whose initial size is huge is refused at load**, before it is
/// paid for.
#[test]
fn a_huge_initial_table_is_refused_at_load() {
    let host = Host::new().expect("a host");
    match host.load(&module("table_initial_2g"), small()) {
        Ok(_) => panic!("a 2^28-element table was instantiated under a 1 MiB grant"),
        Err(Error::TableLimit) => {}
        Err(other) => panic!("refused, but as {other:?}"),
    }
}

/// **A plugin outlives its host and keeps its deadline.** What this
/// prevents: dropping the `Host` stopping the clock every plugin's deadline
/// is measured on, so a plugin kept past it runs for ever.
#[test]
fn a_plugin_outliving_its_host_keeps_its_deadline() {
    let mut plugin = {
        let host = Host::new().expect("a host");
        host.load(&module("spin"), small()).expect("loads")
    };
    // Long enough for a clock that was told to stop to have stopped.
    std::thread::sleep(Duration::from_millis(50));
    let got = within(Duration::from_secs(10), move || plugin.call("go", &[]));
    let (answer, took) = got.expect("a plugin whose host is gone still stops at its deadline");
    assert!(matches!(answer, Err(Error::Deadline)), "{answer:?}");
    assert!(took < Duration::from_secs(5), "{took:?}");
}

/// A grant of `granted/` in a fresh directory holding a FIFO, `granted/fifo`.
#[cfg(unix)]
fn fifo_grant() -> (tempfile::TempDir, Grant) {
    let tmp = tempfile::tempdir().expect("a directory");
    let granted = tmp.path().join("granted");
    std::fs::create_dir(&granted).expect("granted/");
    let fifo = std::ffi::CString::new(granted.join("fifo").into_os_string().into_encoded_bytes()).expect("a path");
    // SAFETY: `fifo` is a NUL-terminated path that lives across the call,
    // which reads it and keeps nothing.
    #[allow(unsafe_code)]
    let made = unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) };
    assert_eq!(made, 0, "mkfifo: {}", std::io::Error::last_os_error());
    let dir = cap_std::fs::Dir::open_ambient_dir(&granted, cap_std::ambient_authority()).expect("granted/");
    (tmp, small().read("granted", dir).expect("one directory"))
}

/// **Asking the size of a FIFO in a granted directory answers at once.**
/// What this prevents: a plugin holding a host thread for ever. Opening a
/// FIFO with no writer blocks, and a deadline cannot interrupt a host call;
/// so the host opens without blocking and refuses what is not a file.
#[cfg(unix)]
#[test]
fn a_fifo_in_the_grant_does_not_hold_fs_size() {
    let (_tmp, grant) = fifo_grant();
    let host = Host::new().expect("a host");
    let mut plugin = host.load(&module("fifo_size"), grant).expect("loads");
    let got = within(Duration::from_secs(10), move || plugin.call("go", &[]));
    let (answer, _) = got.expect("a FIFO in the grant held the host call past 10 s");
    assert_eq!(answer.expect("answers"), -2, "a FIFO is not a file: Failed");
}

/// **Reading a FIFO in a granted directory answers at once.**
#[cfg(unix)]
#[test]
fn a_fifo_in_the_grant_does_not_hold_fs_read() {
    let (_tmp, grant) = fifo_grant();
    let host = Host::new().expect("a host");
    let mut plugin = host.load(&module("fifo_read"), grant).expect("loads");
    let got = within(Duration::from_secs(10), move || plugin.call("go", &[]));
    let (answer, _) = got.expect("a FIFO in the grant held the host call past 10 s");
    assert_eq!(answer.expect("answers"), -2, "a FIFO is not a file: Failed");
}

/// **A deadline too long to count in ticks is the longest there is**, not
/// whatever its truncated tick count happens to be -- nor one whose sum with
/// the current epoch wraps to a deadline already past. The epoch is moved
/// past zero first, as it is in any host that has run a while.
#[test]
fn an_enormous_deadline_does_not_become_a_short_one() {
    let host = Host::new().expect("a host");
    std::thread::sleep(Duration::from_millis(50));
    let grant = Grant::new(1 << 20, Duration::MAX).expect("a grant");
    let mut plugin = host.load(&module("seven"), grant).expect("loads");
    assert_eq!(plugin.call("go", &[]).expect("not stopped at once"), 7);
    assert_eq!(plugin.deadline_ticks(), khora_plugin_host::NEVER);
}

/// **Growing memory a page at a time is linear, not quadratic.** What this
/// prevents: every 64 KiB grow mapping a new region and copying the whole
/// memory into it, which is what a Khora plugin's allocator (dlmalloc, which
/// asks for 64 KiB at a time) would pay with no room reserved for growth --
/// 10 s for what takes 0.1 s, past any sensible deadline. 512 one-page grows
/// is 32 MiB; the bound is generous so that a slow machine is not a failure.
#[test]
fn growing_a_page_at_a_time_is_not_quadratic() {
    let host = Host::new().expect("a host");
    let grant = Grant::new(64 << 20, Duration::from_secs(60)).expect("a grant");
    let mut plugin = host.load(&module("grow_pages"), grant).expect("loads");
    let started = Instant::now();
    let pages = plugin.call("go", &[512]).expect("grows");
    let took = started.elapsed();
    assert_eq!(pages, 513);
    assert!(took < Duration::from_secs(2), "512 one-page grows took {took:?}");
}

/// **A refused grow the plugin survives does not explain a later trap.**
/// What this prevents: a plugin whose allocator was once refused a page and
/// carried on, then trapping for some other reason calls later, being
/// reported as at its memory cap -- with the trap's message and the plugin's
/// stderr dropped.
#[test]
fn a_survived_refusal_does_not_explain_a_later_trap() {
    let host = Host::new().expect("a host");
    let mut plugin = host.load(&module("stale_refusal"), small()).expect("loads");
    assert_eq!(plugin.call("go", &[0]).expect("a refused grow is an answer"), -1);
    match plugin.call("go", &[1]) {
        Err(Error::Trapped { trap, .. }) => assert!(trap.contains("unreachable"), "{trap}"),
        other => panic!("an `unreachable` is a trap, not {other:?}"),
    }
}

/// **A module with a 64-bit memory is refused.** What this prevents: a
/// memory that its type does not bound at 4 GiB, which under a grant of
/// `usize::MAX` grows until this process's `mmap` fails.
#[test]
fn a_64_bit_memory_is_refused() {
    let host = Host::new().expect("a host");
    match host.load(&module("memory64"), small()) {
        Ok(_) => panic!("a memory64 module was loaded"),
        Err(Error::NotAModule(_) | Error::Refused(_)) => {}
        Err(other) => panic!("refused, but as {other:?}"),
    }
}

/// **A deadline is never early.** What this prevents: a grant of `D`
/// stopping a call before `D` has passed, because the clock that measures it
/// ticks out of phase with the call and its first tick can land at once. A
/// 10 ms grant was stopped after 0.7 ms one run in eight.
#[test]
fn a_deadline_is_never_early() {
    let host = Host::new().expect("a host");
    let deadline = Duration::from_millis(10);
    for run in 0..40 {
        let mut plugin = host.load(&module("spin"), Grant::new(1 << 20, deadline).expect("a grant")).expect("loads");
        let started = Instant::now();
        let answer = plugin.call("go", &[]);
        let took = started.elapsed();
        assert!(matches!(answer, Err(Error::Deadline)), "{answer:?}");
        assert!(took >= deadline, "run {run}: a {deadline:?} deadline stopped the call after {took:?}");
    }
}

/// The thread's alternate signal stack, as the kernel reports it.
#[cfg(unix)]
fn alternate_stack() -> (usize, usize, i32) {
    // SAFETY: a pure query (null for the stack to install) into a local of
    // this frame.
    #[allow(unsafe_code)]
    unsafe {
        let mut stack: libc::stack_t = std::mem::zeroed();
        assert_eq!(libc::sigaltstack(std::ptr::null(), &mut stack), 0);
        (stack.ss_sp as usize, stack.ss_size, stack.ss_flags)
    }
}

/// **Loading a module with a start function leaves the thread's alternate
/// signal stack as it was.** What this prevents: the start function being
/// the thread's first entry into wasm, where wasmtime swaps the stack
/// `khora-rt` reports a stack overflow from, at `load` rather than `call`.
#[cfg(unix)]
#[test]
fn loading_a_start_function_leaves_the_alternate_signal_stack_alone() {
    let host = std::sync::Arc::new(Host::new().expect("a host"));
    let bytes = module("start");
    std::thread::spawn(move || {
        let before = alternate_stack();
        let mut plugin = host.load(&bytes, small()).expect("loads");
        assert_eq!(alternate_stack(), before, "loading replaced the alternate stack");
        assert_eq!(plugin.call("go", &[]).expect("answers"), 7);
        assert_eq!(alternate_stack(), before, "a call replaced it");
    })
    .join()
    .expect("the thread");
}

/// **A thread with its alternate stack disabled keeps it disabled.** What
/// this prevents: the restore after a call failing where the kernel insists
/// on a size even to disable a stack (macOS answers `ENOMEM` for 0), and
/// leaving wasmtime's stack installed on a thread whose owner had none.
#[cfg(unix)]
#[test]
fn a_disabled_alternate_stack_stays_disabled() {
    let host = std::sync::Arc::new(Host::new().expect("a host"));
    let bytes = module("seven");
    std::thread::spawn(move || {
        // SAFETY: disabling the alternate stack of this thread, which no
        // signal handler is running on; std's own stack for the thread
        // stays mapped and is unmapped by std at thread exit.
        #[allow(unsafe_code)]
        unsafe {
            let off = libc::stack_t { ss_sp: std::ptr::null_mut(), ss_flags: libc::SS_DISABLE, ss_size: libc::MINSIGSTKSZ };
            assert_eq!(libc::sigaltstack(&off, std::ptr::null_mut()), 0, "{}", std::io::Error::last_os_error());
        }
        assert_ne!(alternate_stack().2 & libc::SS_DISABLE, 0);
        let mut plugin = host.load(&bytes, small()).expect("loads");
        assert_eq!(plugin.call("go", &[]).expect("answers"), 7);
        assert_ne!(alternate_stack().2 & libc::SS_DISABLE, 0, "wasmtime's stack stayed installed: {:?}", alternate_stack());
    })
    .join()
    .expect("the thread");
}

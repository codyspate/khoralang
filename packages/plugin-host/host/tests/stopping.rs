//! Stopping a plugin from another thread, before its deadline.
//!
//! **What these guard: a host that has stopped waiting still paying for the
//! plugin.** A caller that is canceled -- an abandoned request, a program
//! shutting down -- must be able to end a plugin call that would otherwise
//! run to its deadline. Each test gives the plugin a 60 s deadline, so only
//! the stop can end it inside the test's bound.

use std::time::Duration;

use khora_plugin_host::{Error, Grant, Host, Stop};

fn module(name: &str) -> Vec<u8> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("wasm").join(format!("{name}.wasm"));
    std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

fn a_minute() -> Grant {
    Grant::new(1 << 20, Duration::from_secs(60)).expect("a grant")
}

/// How soon after the stop a stopped call must end. **Not a speed claim**:
/// the deadline is 60 s, so ending inside this bound can only be the stop's
/// doing, and 2 s holds on a loaded machine where 100 ms did not (a call
/// that ended 278 ms after the stop, under load, failed the old bound).
const SOON: Duration = Duration::from_secs(2);

/// Runs `work` on another thread, stops `stop` after 50 ms, and gives up
/// waiting 10 s later: a stop that is not seen fails the test rather than
/// holding it for the minute.
fn stopped_after_50_ms<T: Send + 'static>(
    stop: Stop,
    work: impl FnOnce() -> T + Send + 'static,
) -> Option<(T, Duration)> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let answer = work();
        let _ = tx.send((answer, std::time::Instant::now()));
    });
    std::thread::sleep(Duration::from_millis(50));
    let asked = std::time::Instant::now();
    stop.stop();
    rx.recv_timeout(Duration::from_secs(10)).ok().map(|(answer, at)| (answer, at.saturating_duration_since(asked)))
}

/// **A spinning call ends soon after it is stopped.** What this prevents:
/// a canceled Khora caller whose plugin keeps a thread for the rest of a
/// 60 s deadline.
#[test]
fn a_spinning_call_ends_when_it_is_stopped() {
    let host = Host::new().expect("a host");
    let mut plugin = host.load(&module("spin"), a_minute()).expect("loads");
    let stop = Stop::new();
    let given = stop.clone();
    let Some((answer, after)) = stopped_after_50_ms(stop, move || plugin.call_with_stop("go", &[], &given)) else {
        panic!("a stopped call ran on for 10 s");
    };
    assert!(matches!(answer, Err(Error::Stopped)), "{answer:?}");
    assert!(after < SOON, "the call ended {after:?} after the stop");
}

/// **A stop that comes before the call is not lost**, and costs the
/// instance nothing: the call does not run, and a later call with a fresh
/// stop does. What this prevents: a cancel that lands while the call is
/// still queued for a thread being forgotten by the time it runs.
#[test]
fn a_stop_before_the_call_is_kept() {
    let host = Host::new().expect("a host");
    let mut plugin = host.load(&module("seven"), a_minute()).expect("loads");
    let stop = Stop::new();
    stop.stop();
    let answer = plugin.call_with_stop("go", &[], &stop);
    assert!(matches!(answer, Err(Error::Stopped)), "{answer:?}");
    assert_eq!(plugin.call_with_stop("go", &[], &Stop::new()).expect("a fresh stop"), 7);
}

/// **A start function that spins is stopped too**: `load` runs plugin code
/// when the module has one, and that is as much a call as any.
#[test]
fn a_spinning_start_function_ends_when_the_load_is_stopped() {
    let host = std::sync::Arc::new(Host::new().expect("a host"));
    let bytes = module("start_spin");
    let stop = Stop::new();
    let given = stop.clone();
    let loading = host.clone();
    let Some((answer, after)) =
        stopped_after_50_ms(stop, move || loading.load_with_stop(&bytes, a_minute(), &given).map(|_| ()))
    else {
        panic!("a stopped load ran on for 10 s");
    };
    assert!(matches!(answer, Err(Error::Stopped)), "{answer:?}");
    assert!(after < SOON, "the load ended {after:?} after the stop");
}

/// **A call that finishes is not touched by a stop that never comes**, and
/// the deadline still holds when nothing stops the call.
#[test]
fn without_a_stop_the_deadline_still_ends_a_call() {
    let host = Host::new().expect("a host");
    let grant = Grant::new(1 << 20, Duration::from_millis(50)).expect("a grant");
    let mut plugin = host.load(&module("spin"), grant).expect("loads");
    let started = std::time::Instant::now();
    let answer = plugin.call_with_stop("go", &[], &Stop::new());
    assert!(matches!(answer, Err(Error::Deadline)), "{answer:?}");
    assert!(started.elapsed() >= Duration::from_millis(50), "{:?}", started.elapsed());
}

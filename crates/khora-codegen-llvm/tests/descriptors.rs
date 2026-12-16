#![cfg(feature = "llvm")]

//! Counting a process's descriptors, for the leak tests that compare a
//! count before and after.
//!
//! **What this prevents: a leak test failing on a descriptor somebody else
//! held for a moment.** A listing of `/dev/fd` (or `/proc/<pid>/fd`) counts
//! every descriptor open at that instant, including ones another thread
//! opens and closes within microseconds. glibc's `malloc` is one: it opens
//! `/sys/devices/system/cpu/online` on whichever thread first needs a ninth
//! arena, which on the scheduler can be a worker allocating for the first
//! time at the baseline. One listing caught it in about one scheduler run in
//! 200 of `server_cancel`, and the tally read `fds -1`, which says a
//! descriptor was closed by something that did not own it.
//!
//! So a count here is **the least of five listings 5 ms apart**. A transient
//! only ever adds to a listing, so the least is what the process keeps; a
//! leak (one more) or a descriptor a stray close took from its owner (one
//! fewer) is in all five. What it costs: 20 ms per count. What it does not
//! see past: a transient held open across all five listings.

/// `fds() -> Int` for a Khora test program: the descriptors the program
/// holds, as the least of five listings of `/dev/fd` 5 ms apart, or -1 on
/// a system with no `/dev/fd` (Windows).
///
/// Paste it into the program at top level. It declares `khora_sleep`
/// itself, so the program must not, and it needs `FsRead` from `std::fs`
/// and `List`, `Result` and `attempt` from `std::core` imported.
pub(crate) const FDS: &str = r#"extern fn khora_sleep(millis: Int) -> ();

/// The descriptors this process keeps: the least of five listings of
/// `/dev/fd` 5 ms apart, so one another thread holds for a moment is not
/// counted. -1 where the system has no `/dev/fd`.
fn fds() -> Int {
  let mut least = listed();
  let mut k = 1;
  while k < 5 {
    khora_sleep(5);
    let n = listed();
    if n < least { least = n } else {};
    k = k + 1
  };
  least
}

/// One listing of `/dev/fd`, or -1 where the system has none.
fn listed() -> Int {
  with { reads: FsRead::real() } {
    match attempt(fn () => reads.read_dir("/dev/fd")!) {
      Result::Ok(names) => List::length(names),
      Result::Err(_) => -1,
    }
  }
}"#;

/// The descriptors process `pid` keeps, counted from outside by [`FDS`]'s
/// rule: the least of five listings of `/proc/<pid>/fd` 5 ms apart, 0 if it
/// cannot be listed.
///
/// The caller must give the process 20 ms in which what it keeps does not
/// change.
#[cfg(target_os = "linux")]
pub(crate) fn of_process(pid: u32) -> usize {
    let listed = || std::fs::read_dir(format!("/proc/{pid}/fd")).map_or(0, |entries| entries.count());
    let mut least = listed();
    for _ in 1..5 {
        std::thread::sleep(std::time::Duration::from_millis(5));
        least = least.min(listed());
    }
    least
}

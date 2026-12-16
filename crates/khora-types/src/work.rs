//! Counts of the work a check does, for tests that guard a complexity bound.
//!
//! **What this prevents: a complexity guard that fails on a busy machine.**
//! A test that bounds a check's wall time goes red when the machine is loaded,
//! whatever the code does, and a test that goes red for the load teaches
//! everyone to ignore red. A count of steps is the same on any machine, so a
//! bound on it fails only when the work itself grows.
//!
//! Only with the `work-counts` feature, which nothing but this crate's own
//! tests turns on: a build of the compiler, release or not, does not count.
//! A `cargo test` of the whole workspace unifies features across it, so in
//! that run everything linking this crate counts, the `khora` binary it
//! builds included -- one thread-local add per merged row. Each count is per
//! thread, so tests checking programs side by side do not add into each
//! other's; read it on the thread that ran the check.
//!
//! A count bounds the work of the code that increments it. A rewrite that
//! does its work somewhere else is not counted, so a guard built on one is
//! only as good as the place the count sits: [`merged_entries`] is in the
//! merge that the worklist, the rounds it replaced and a walk of every path
//! all go through, and a new solver that does not use it needs its own.

use std::cell::Cell;

thread_local! {
    static MERGED_ENTRIES: Cell<u64> = const { Cell::new(0) };
}

/// How many raised-error entries have been offered for merging into a
/// pending raise's row on this thread, kept or not.
///
/// The late-raise solver reads every tail's content by merging the contents
/// it is made of, so this is what grows when it re-reads more than it must
/// (one pass per link of a chain), or keeps an entry once per path rather
/// than once (`2^n` copies for `n` diamonds): its blow-ups, all of them so
/// far, without a clock.
pub fn merged_entries() -> u64 {
    MERGED_ENTRIES.with(Cell::get)
}

/// Adds `count` to [`merged_entries`].
pub(crate) fn note_merged_entries(count: usize) {
    MERGED_ENTRIES.with(|c| c.set(c.get().saturating_add(count as u64)));
}

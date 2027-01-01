//! The Khora runtime: reference-counted allocation and intrinsics.
//!
//! Every executable the compiler produces links against this archive.
//!
//! **There is no collector and no object graph walker**, because Perceus
//! (`khora-perceus`, roadmap 2.3) inserts precise `dup`/`drop` at compile time.
//! What this crate owns is the heap layout those instructions agree on, the
//! intrinsics that have to be machine code rather than generated IR, and — for
//! fibers — a work-stealing scheduler and a poll-based reactor.
//!
//! # The heap object layout
//!
//! This is the contract between the code generator and the runtime. Both sides
//! reproduce it from these numbers; if they disagree, nothing crashes at the
//! point of disagreement, which is why it is written down here rather than
//! inferred from the Rust struct on either side.
//!
//! On a 64-bit target:
//!
//! | Offset | Size | Field | Who reads it |
//! | --- | --- | --- | --- |
//! | 0 | 8 | `refcount: u64` (bit 63: shared, 62: immortal, 61..40: debug owner, 39..0: count) | runtime (`khora_dup`, `khora_drop`) and generated code |
//! | 8 | 4 | `tag: u32` | generated code, to switch on an ADT variant |
//! | 12 | 4 | `field_bytes: u32` | runtime, to rebuild the allocation layout |
//! | 16 | *n* | the object's fields | generated code |
//!
//! **Bit 62 of the count word marks an immortal object**: a string literal or
//! a field-less constructor, which the code generator emits as a static with
//! the word set to [`KHORA_IMMORTAL`] plus 2^40. Nothing counts one or frees
//! one, and every writer of the word tests bit 62 first, so a static can live
//! in read-only memory. The test is a mask of that one bit, not a compare,
//! because bit 63 is [`KHORA_SHARED`] and a shared object is counted.
//!
//! Bits 61..40 are [`KHORA_OWNER_MASK`], the fiber that made a local object,
//! written only in a debug build. Bits 39..0 are the count
//! ([`KHORA_COUNT_MASK`]), and anything that wants a count masks the word
//! with it first.
//!
//! So [`KHORA_HEADER_SIZE`] is 16, [`KHORA_HEADER_ALIGN`] is 8, and **fields
//! begin at offset [`KHORA_FIELD_OFFSET`] = 16 from the pointer `khora_alloc`
//! returned**. Every pointer that crosses this API — the return of
//! [`khora_alloc`], the argument to [`khora_dup`] and [`khora_drop`], the
//! argument handed to a `drop_fields` callback — is a pointer to the *header*,
//! never an interior pointer to the fields. Generated code adds
//! `KHORA_FIELD_OFFSET` itself when it wants a field, and the runtime never
//! sees the result.
//!
//! The constants are `pub`, so `khora-codegen-llvm` can emit GEPs against them
//! instead of hard-coding 16 in two places that then drift apart.
//!
//! # Why `field_bytes` lives in what would otherwise be padding
//!
//! `refcount` and `tag` leave four bytes of tail padding, because the struct
//! has to be 8-aligned for `refcount`. [`khora_drop`] needs that space: it is
//! handed nothing but a pointer, and `std::alloc::dealloc` requires the
//! *identical* `Layout` that allocated the block — a mismatch is undefined
//! behavior, not a leak. Alignment is a constant, so the only unknown is the
//! size, and storing it in padding makes the layout reconstructible for free.
//!
//! The cost is that one object's fields cannot exceed [`MAX_FIELD_BYTES`]
//! (`u32::MAX`). [`khora_alloc`] aborts rather than truncating if that is ever
//! exceeded; a single ADT node that large is not a thing Khora can currently
//! express.
//!
//! # Alignment
//!
//! The whole allocation is aligned to [`KHORA_HEADER_ALIGN`] (8), and the field
//! area starts at a multiple of 8, so every field is 8-aligned. That is exactly
//! enough for phase 2's uniform boxed representation, where every field is a
//! machine word — an `Int`, a `Bool` widened to a word, or a pointer. A field
//! type needing stronger alignment (a 16-byte vector, `u128`) would require
//! raising this constant *and* the code generator's view of it together, since
//! `Layout` is checked on the way out as well as the way in.
//!
//! # The symbols, as C sees them
//!
//! ```c
//! void *khora_alloc(size_t size, uint32_t tag);
//! void  khora_dup(void *object);
//! void  khora_drop(void *object, void (*drop_fields)(void *object));
//! void *khora_drop_reuse(void *object, void (*drop_fields)(void *object));
//! void *khora_alloc_reuse(void *token, size_t size, uint32_t tag);
//! void  khora_free_reuse(void *token);
//! uint64_t khora_refcount(const void *object);
//! void  khora_print_int(int64_t value);
//! void  khora_print_bool(_Bool value);
//! void  khora_print_str(const uint8_t *bytes, uint64_t len);
//! _Bool khora_str_eq(const uint8_t *a, size_t a_len,
//!                    const uint8_t *b, size_t b_len);
//! int64_t khora_alloc_count(void);
//! int64_t khora_live_count(void);
//! void  khora_reset_counters(void);
//! ```
//!
//! Two of those have a sharper edge than they look:
//!
//! - `drop_fields` is `Option<extern "C" fn(*mut u8)>` on the Rust side, which
//!   is one pointer wide with `None` represented as null. An object that owns
//!   no references is dropped by passing a **null function pointer**, not by
//!   calling a different entry point.
//! - `khora_print_bool` takes a C `_Bool`: one byte holding exactly 0 or 1.
//!   Generated code must zero-extend its `i1` to `i8`; any other bit pattern in
//!   that byte is undefined behavior rather than a merely surprising result.
//!
//! # Linking
//!
//! The archive carries Rust's `std` with it, so the link line needs the
//! platform's system libraries too. Rather than hard-coding a list that will
//! rot, ask the compiler that produced the archive:
//!
//! ```text
//! cargo rustc -p khora-rt --release --crate-type staticlib -- --print native-static-libs
//! ```
//!
//! # Threads
//!
//! Refcounts are **atomic**, which is decision D10. A5 promises fibers running
//! across cores, and a spawned fiber shares at least the closure it was handed,
//! so a non-atomic count would be a data race in the first program anyone
//! writes. Correct by default; see `docs/design/effect-runtime.md` §9 for why
//! there is no `Rc`/`Arc` split to opt out with, and phase 9 for the escape
//! analysis that makes a non-escaping object cheap again.
//!
//! The header layout is unchanged: an `AtomicU64` has the size and alignment
//! of a `usize`, so the contract with the code generator is untouched.

#![deny(missing_docs, unsafe_op_in_unsafe_fn)]

// Every module is private and re-exported wholesale: this crate's API is a C
// ABI reached by symbol, so `khora_rt::heap::khora_alloc` would be a second
// name for one function.
//
// **The wasm gates.** `wasm32-unknown-unknown` has no sockets, filesystem,
// threads, clock or argv. `docs/design/targets.md` §"Which `std` a wasm build
// gets" makes the same cut on the Khora side and the two have to agree: a
// runtime module with nothing to call it is dead weight in an artifact with a
// size limit. What is left is what the eight `std` files a wasm build selects
// reach — the heap, strings, arrays, decimals, randomness and the traps.
/// The allocator every generated program uses.
///
/// **Bundled, so that the language performs the same on every Linux.** Rust's
/// default is the system allocator, which is libc's -- and `khora_alloc` is
/// called once per object by a runtime whose whole memory discipline is
/// reference counting, so libc's `malloc` *is* the hot path. glibc hands each
/// thread its own arena; musl's `mallocng` does not, and the difference is
/// 3.6x on `bench/service` at 64 connections, widening with the fiber count.
///
/// `wasm` keeps the default: there are no threads there to contend, and the
/// split follows the one every other OS-dependent piece of this crate uses.
#[cfg(not(target_family = "wasm"))]
#[global_allocator]
static ALLOCATOR: mimalloc::MiMalloc = mimalloc::MiMalloc;

// `khora_rt_built_for_<target>`, the mark the linker driver checks a runtime
// archive against; `build.rs` says why.
include!(concat!(env!("OUT_DIR"), "/built_for.rs"));

#[cfg(not(target_family = "wasm"))]
mod args;
mod array;
#[cfg(not(target_family = "wasm"))]
mod cancel;
// The scheduler is what a waiting fiber gives its worker back to, and there is
// no scheduler on wasm -- see `scheduler`'s own gate.
#[cfg(not(target_family = "wasm"))]
mod channel;
mod contain;
#[cfg(not(target_family = "wasm"))]
mod coro;
mod counters;
#[cfg(not(target_family = "wasm"))]
mod current;
mod decimal;
#[cfg(not(target_family = "wasm"))]
mod departure;
#[cfg(not(target_family = "wasm"))]
mod fiber;
mod fibertrap;
#[cfg(not(target_family = "wasm"))]
mod fs;
#[cfg(not(target_family = "wasm"))]
mod handoff;
#[cfg(not(target_family = "wasm"))]
mod crypto;
mod heap;
#[cfg(not(target_family = "wasm"))]
mod migration;
// Sockets, and the reactor that parks a fiber on one, need a scheduler and a
// descriptor; a wasm module has neither.
#[cfg(not(target_family = "wasm"))]
mod net;
#[cfg(not(target_family = "wasm"))]
mod nursery;
#[cfg(not(target_family = "wasm"))]
mod places;
#[cfg(not(target_family = "wasm"))]
pub mod poll;
mod print;
#[cfg(not(target_family = "wasm"))]
mod saving;
#[cfg(not(target_family = "wasm"))]
mod random;
#[cfg(not(target_family = "wasm"))]
#[cfg(target_os = "linux")]
mod epoll;
#[cfg(not(target_family = "wasm"))]
mod reactor;
#[cfg(not(target_family = "wasm"))]
mod region;
#[cfg(not(target_family = "wasm"))]
mod request;
#[cfg(not(target_family = "wasm"))]
mod scheduler;
mod share;
mod shared;
mod signals;
// What generated code calls at a `!`, a loop and a region on a target with one
// thread of control: the native `poll`, `cancel` and `region` need fibers.
#[cfg(target_family = "wasm")]
mod single;
#[cfg(not(target_family = "wasm"))]
mod soak;
mod span;
mod spawn;
mod stack;
#[cfg(not(target_family = "wasm"))]
mod stdin;
#[cfg(not(target_family = "wasm"))]
mod stopping;
#[cfg(not(target_family = "wasm"))]
mod benching;
#[cfg(not(target_family = "wasm"))]
mod blocking;
#[cfg(not(target_family = "wasm"))]
mod testing;
mod text;
#[cfg(not(target_family = "wasm"))]
mod time;
#[cfg(not(target_family = "wasm"))]
mod timeout;
mod trap;
#[cfg(not(target_family = "wasm"))]
mod wait;
#[cfg(not(target_family = "wasm"))]
pub mod tls;

#[cfg(not(target_family = "wasm"))]
pub use args::*;
pub use array::*;
#[cfg(not(target_family = "wasm"))]
pub use cancel::*;
pub use counters::*;
#[cfg(not(target_family = "wasm"))]
pub use fiber::*;
pub use fibertrap::*;
#[cfg(not(target_family = "wasm"))]
pub use handoff::*;
#[cfg(not(target_family = "wasm"))]
pub use channel::khora_channel_release;
/// A fiber's stack size, which is also what the compiler reserves for `main`
/// on Windows -- so the two can't drift.
#[cfg(not(target_family = "wasm"))]
pub use stack::FIBER_STACK;
#[cfg(not(target_family = "wasm"))]
pub use signals::{outlive_a_file_size_limit, PASSED_ON_SIGNALS};
pub use heap::*;
#[cfg(not(target_family = "wasm"))]
pub use nursery::*;
pub use print::*;
#[cfg(not(target_family = "wasm"))]
pub use random::*;
#[cfg(not(target_family = "wasm"))]
pub use stopping::*;
#[cfg(not(target_family = "wasm"))]
pub use region::*;
pub use share::*;
pub use shared::*;
#[cfg(not(target_family = "wasm"))]
pub use testing::*;
pub use text::*;
#[cfg(not(target_family = "wasm"))]
pub use time::*;
#[cfg(not(target_family = "wasm"))]
pub use timeout::*;
pub use trap::*;

use std::alloc::Layout;
use std::io::Write;
use std::sync::atomic::AtomicU64;

/// The header every Khora heap object begins with.
///
/// `#[repr(C)]` because the code generator reproduces this layout from the
/// documented offsets; Rust's default representation is free to reorder fields
/// and would silently break that agreement.
#[repr(C)]
#[derive(Debug)]
pub struct KhoraHeader {
    /// Number of live references. An object is freed when this reaches zero.
    ///
    /// Atomic, and **`u64` on every target rather than `usize`**: the code
    /// generator reads `KHORA_HEADER_SIZE`, a constant compiled for the *host*,
    /// so a width that varied would offset every field by four bytes on a
    /// 32-bit cross build and be wrong in a way nothing checks.
    ///
    /// **The first field, and generated code relies on that.** The backend
    /// emits the add and the subtract inline against offset zero — the call was
    /// a large fraction of what reference counting cost — and only the last
    /// reference calls [`khora_drop_last`] (`docs/design/reuse.md` §3). Moving
    /// this field is therefore not a change the runtime can make alone.
    pub refcount: AtomicU64,
    /// Which variant of its ADT the object is. Opaque to the runtime.
    pub tag: u32,
    /// Bytes of fields following the header — the `size` passed to
    /// [`khora_alloc`], stored so [`khora_drop`] can rebuild the `Layout`.
    pub field_bytes: u32,
}

/// The count word of an object that is never freed and never counted.
///
/// **What this prevents: every core writing the count of `""` and
/// `Option::None`.** A string literal and a field-less constructor are one
/// static object for the whole program, so each `dup` and `drop` of one, on
/// every fiber on every core, used to write the same cache line. Skipping
/// those counts raised a four-core string handler's throughput 1.83×. A
/// static is never freed, so its count never has to be
/// right, and nothing writes it: generated code and [`khora_dup`],
/// [`khora_drop`] and [`khora_drop_reuse`] each test the word first.
///
/// **One unsigned compare, no mask.** Any word at or above this is immortal,
/// so the test is `count >= KHORA_IMMORTAL`. A heap count cannot get there:
/// it would take 2^62 live references.
///
/// The code generator writes the word as this bit plus 2^40. The 2^40 is
/// [`khora_refcount`]'s answer for a static, as it was before the bit existed.
/// It also keeps the word huge if anything ever writes it anyway, though the
/// statics are in read-only memory, so a write faults at the instruction that
/// made it rather than corrupting a literal.
pub const KHORA_IMMORTAL: u64 = 1 << 62;

/// The count-word bit of an object another fiber may be holding.
///
/// **What it prevents: a plain count on an object two threads hold.** Set by
/// [`khora_share`] on everything reachable from a value the runtime
/// publishes (a spawn's closure, a channel send, a cell's contents, a
/// fiber's answer), and born set on the runtime's own handles. A program
/// built with `KHORA_RC_LOCAL=1` counts an object with this bit clear with a
/// relaxed load and store, and one with it set with a locked read-modify-write;
/// without the switch every count in a program that spawns is locked, and the
/// bit feeds only the debug owner check, which traps on a local object
/// counted by a fiber that did not make it.
///
/// Bit 63, so a set bit makes the word negative as an `i64`.
pub const KHORA_SHARED: u64 = 1 << 63;

/// The count-word bits that record, in debug builds, which fiber made a local
/// object: bits 61..40.
///
/// **Zero in release, and zero means "nobody recorded"**, so the owner check
/// has nothing to compare and says nothing. Twenty-two bits hold fiber ids
/// modulo 2^22. Two fibers whose ids agree there look like one fiber, which
/// can hide a missed crossing and can never report one that did not happen.
pub const KHORA_OWNER_MASK: u64 = ((1 << 22) - 1) << KHORA_OWNER_SHIFT;

/// Where [`KHORA_OWNER_MASK`] starts.
pub const KHORA_OWNER_SHIFT: u32 = 40;

/// The count-word bits that are the count: bits 39..0.
///
/// **Every reader that wants a count masks with this.** The word also
/// carries [`KHORA_SHARED`], [`KHORA_IMMORTAL`] and the debug owner, and a
/// test like `previous > 1` on the whole word reads a shared object's last
/// reference as "somebody else still holds it" and leaks it. The cost is a
/// limit of 2^40 references to one object, and each costs 8 bytes.
pub const KHORA_COUNT_MASK: u64 = (1 << KHORA_OWNER_SHIFT) - 1;

/// Size of [`KhoraHeader`] in bytes: 16 on a 64-bit target.
pub const KHORA_HEADER_SIZE: usize = std::mem::size_of::<KhoraHeader>();

/// Alignment of every Khora heap allocation: 8 on a 64-bit target.
pub const KHORA_HEADER_ALIGN: usize = std::mem::align_of::<KhoraHeader>();

/// Offset from an object pointer to its first field.
///
/// Fields are packed immediately after the header, so this is the header size.
/// Generated code adds it to reach field storage; see the module documentation.
pub const KHORA_FIELD_OFFSET: usize = KHORA_HEADER_SIZE;

/// Largest field area a single object may have.
///
/// Bounded because the size is stored in the header's padding word — see the
/// module documentation.
pub const MAX_FIELD_BYTES: usize = u32::MAX as usize;

// The documented table is the contract, so pin the numbers it quotes. A change
// to `KhoraHeader` that moved a field would otherwise be caught only by the
// code generator producing wrong programs.
//
// On every target, not only 64-bit ones: the code generator compiles these
// numbers in for the host and uses them for wasm32 too, so a 32-bit layout
// that differed would be the silent corruption the `Array` header had.
const _: () = {
    assert!(KHORA_HEADER_SIZE == 16);
    assert!(KHORA_HEADER_ALIGN == 8);
    assert!(KHORA_FIELD_OFFSET == 16);
};

/// The layout of an object whose field area is `field_bytes` long.
///
/// The single place the layout is computed, so allocation and deallocation
/// cannot disagree about it.
fn object_layout(field_bytes: u32) -> Layout {
    let size = KHORA_HEADER_SIZE + field_bytes as usize;
    match Layout::from_size_align(size, KHORA_HEADER_ALIGN) {
        Ok(layout) => layout,
        // Unreachable: `size` is at most `u32::MAX + 16`. `fatal` rather than
        // `unwrap`, which would unwind out of an `extern "C"` frame.
        Err(_) => fatal("object layout overflowed"),
    }
}

/// Reports a violated runtime invariant and terminates the process.
///
/// Aborts rather than panics: the caller is generated machine code across a C
/// ABI boundary, which has no frames to unwind through.
fn fatal(message: &str) -> ! {
    let _ = writeln!(crate::print::stderr_locked(), "khora runtime: {message}");
    let _ = std::io::stderr().flush();
    // Under `khora test --format json`, the report's last event says so.
    #[cfg(not(target_family = "wasm"))]
    crate::testing::run_ended(message);
    // **134, and not `abort()`.** `abort()` leaves the status to the platform,
    // and on Windows what a POSIX shell then reports is 127 -- which is also
    // what it reports for a stack overflow, the one failure that genuinely
    // cannot pick its own status because the handler runs with no stack to
    // call `exit` from. Two unrelated deaths arriving as one number defeats
    // the table in `docs/reference/traps.md`, whose whole purpose is telling
    // them apart from outside.
    //
    // So this normalizes the way `trap` already does, for the reason that
    // module gives: 134 on Windows too rather than a native abort code. A
    // supervisor reading 134 learns "it crashed and said why", which is true
    // of a trap and of every message that reaches here.
    std::process::exit(134)
}

/// A tagged return: which channel, and the payload.
///
/// Every fallible Khora function returns one. `which` is zero for a value,
/// [`FAILED_WHICH`] for an error and [`CANCELED_WHICH`] for a cancellation.
#[repr(C)]
pub struct Tagged {
    /// Which channel the payload belongs to.
    pub which: u32,
    /// The value, the error, or nothing.
    pub payload: u64,
}

/// Calls a fallible Khora function of no arguments and returns its tag,
/// writing the payload through the pointer. What a `test` block compiles to.
///
/// Generated code hands this over rather than the function itself, because a
/// tagged return is a 16-byte aggregate and how one of those comes back is a
/// target decision LLVM and rustc make separately. Only scalars cross here.
pub(crate) type Trampoline0 = extern "C" fn(*const u8, *mut u64) -> u32;

/// The same, for a function taking one pointer — a closure taking itself.
/// What a fiber body compiles to.
pub(crate) type Trampoline1 = extern "C" fn(*const u8, *mut u8, *mut u64) -> u32;

/// A closure taking itself and answering a value, for a body that cannot fail.
///
/// Separate from [`Trampoline1`] rather than a flag on it, because the two
/// differ in their *signature* and a pointer called through the wrong one
/// reads a register nobody wrote. An infallible body has no tag to give back,
/// so what comes back is the answer itself, already narrowed to the one word
/// everything in this runtime crosses as.
pub(crate) type PlainTrampoline1 = extern "C" fn(*const u8, *mut u8) -> u64;

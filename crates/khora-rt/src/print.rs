//! Writing to standard output, and to standard error.
//!
//! One function per shape rather than one that formats, because the code
//! generator knows the static type at the call site and a runtime that has to
//! ask is a runtime doing the type checker's job again.

use super::*;
use std::io::Write;

// **Where output goes on wasm: the generated module's `khora_wasm_out`.**
//
// What this prevents: a plugin's `print` and trap text vanishing.
// `wasm32-unknown-unknown` has no standard streams, and Rust's
// `std::io::stdout` there discards every byte, so a plugin that trapped told
// its host nothing. The runtime cannot import from the host itself, because
// one archive serves both wasm targets and a Worker module must import
// nothing; so it calls a symbol the *code generator* defines in every wasm
// module. On the plugin target that function hands the bytes to the host's
// `khora_host_print`; on the Worker target it does nothing, which is what a
// Worker had before.
//
// Stream 1 is standard output, 2 is standard error.
#[cfg(target_family = "wasm")]
unsafe extern "C" {
    fn khora_wasm_out(ptr: *const u8, len: u64, stream: u32);
}

/// A writer onto `khora_wasm_out`, above.
///
/// **Unbuffered**, so text reaches the host as it is written: a plugin
/// stopped by its deadline or a trap has no shutdown in which to flush.
#[cfg(target_family = "wasm")]
pub(crate) struct HostStream(u32);

#[cfg(target_family = "wasm")]
impl Write for HostStream {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        if !bytes.is_empty() {
            // SAFETY: `bytes` is live for the call, and `khora_wasm_out` is
            // generated code that reads at most `len` bytes from `ptr` (on the
            // plugin target, by a host that bounds-checks them against this
            // module's memory) and keeps nothing.
            unsafe { khora_wasm_out(bytes.as_ptr(), bytes.len() as u64, self.0) };
        }
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Standard output, as this target has it.
#[cfg(target_family = "wasm")]
pub(crate) fn stdout_locked() -> HostStream {
    HostStream(1)
}

/// Standard error, as this target has it.
#[cfg(target_family = "wasm")]
pub(crate) fn stderr_locked() -> HostStream {
    HostStream(2)
}

/// Standard output, as this target has it.
#[cfg(not(target_family = "wasm"))]
pub(crate) fn stdout_locked() -> Answer {
    Answer(std::io::stdout().lock())
}

/// Standard output, which remembers that something written to it was lost.
///
/// **What this prevents: `report > out.txt` on a full disk that ends with
/// status 0.** `print` has no error to raise, so what it could not write was
/// known here and nowhere else, and whoever ran the program had half an answer
/// and a success. [`khora_output_status`] turns the memory into a failing
/// exit. It costs nothing until a write fails.
///
/// A reader that has gone is not this, because it had what it wanted: `head`
/// closes its pipe on purpose. That is `SIGPIPE` and the end of the program on
/// Unix, and an error only on Windows and where the signal is ignored, as
/// `systemd` starts a service.
#[cfg(not(target_family = "wasm"))]
pub(crate) struct Answer(std::io::StdoutLock<'static>);

/// The first failure to write standard output.
#[cfg(not(target_family = "wasm"))]
static LOST: std::sync::OnceLock<std::io::Error> = std::sync::OnceLock::new();

#[cfg(not(target_family = "wasm"))]
fn remembered<T>(answer: std::io::Result<T>) -> std::io::Result<T> {
    answer.map_err(|why| {
        let kind = why.kind();
        // An interrupted write is made again by whoever asked for it.
        if !matches!(kind, std::io::ErrorKind::Interrupted | std::io::ErrorKind::BrokenPipe) {
            let _ = LOST.set(why);
        }
        kind.into()
    })
}

#[cfg(not(target_family = "wasm"))]
impl Write for Answer {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        remembered(self.0.write(bytes))
    }
    fn write_all(&mut self, bytes: &[u8]) -> std::io::Result<()> {
        remembered(self.0.write_all(bytes))
    }
    fn flush(&mut self) -> std::io::Result<()> {
        remembered(self.0.flush())
    }
}

/// The exit status of a program that is ending with `code`: 1 in place of a 0
/// when some of its standard output was not written, said on standard error.
///
/// Asked last, after the root region's finalizers, because they may print. A
/// status that is not 0 is the program's own and is kept: it has said that it
/// failed.
#[unsafe(no_mangle)]
pub extern "C" fn khora_output_status(code: i32) -> i32 {
    #[cfg(not(target_family = "wasm"))]
    if let Some(why) = LOST.get() {
        let _ = writeln!(stderr_locked(), "khora: not all of standard output was written: {why}");
        return if code == 0 { 1 } else { code };
    }
    code
}

/// Standard error, as this target has it.
#[cfg(not(target_family = "wasm"))]
pub(crate) fn stderr_locked() -> std::io::StderrLock<'static> {
    std::io::stderr().lock()
}

//
// Each of these takes the lock once and emits the value and its newline
// together, so two prints cannot interleave halfway through a line. Rust's
// stdout is line buffered, so the trailing newline also flushes: generated
// programs exit through a C `main` without running Rust's shutdown, and
// anything still sitting in a buffer at that point would simply be lost.
//
// A write error does not stop the program. A closed or full stdout is not a
// condition it can react to, and turning it into an abort would make `print`
// the most dangerous statement in the language. It is remembered (`Answer`)
// and is the exit status's to tell.
//
// **Under `khora test --format json`, a test's prints are its own.** Each of
// these hands its line to `crate::testing::captured` first, which keeps it for
// the test's event; a line on stdout would land in the middle of the report.

/// Whether the running test took this line for its own output. Never on
/// wasm, where there is no test runner.
#[cfg(not(target_family = "wasm"))]
fn captured(write: impl FnOnce(&mut Vec<u8>)) -> bool {
    crate::testing::captured(write)
}

/// Whether the running test took this line for its own output. Never on
/// wasm, where there is no test runner.
#[cfg(target_family = "wasm")]
fn captured(_write: impl FnOnce(&mut Vec<u8>)) -> bool {
    false
}

/// Prints an `Int` and a newline to stdout.
#[unsafe(no_mangle)]
pub extern "C" fn khora_print_int(value: i64) {
    if captured(|out| {
        let _ = writeln!(out, "{value}");
    }) {
        return;
    }
    let mut out = stdout_locked();
    let _ = writeln!(out, "{value}");
}

/// Prints a `Bool` and a newline to stdout, spelled as Khora spells it.
///
/// Takes a C `_Bool`, so generated code must pass a byte that is exactly 0 or
/// 1 — see the module documentation.
#[unsafe(no_mangle)]
pub extern "C" fn khora_print_bool(value: bool) {
    let text: &[u8] = if value { b"true\n" } else { b"false\n" };
    if captured(|out| out.extend_from_slice(text)) {
        return;
    }
    let mut out = stdout_locked();
    let _ = out.write_all(text);
}

/// Prints `len` bytes from `ptr`, then a newline, to stdout.
///
/// Takes a raw pointer and a length rather than a heap object, so the code
/// generator can pass a string literal in `.rodata` directly, without boxing
/// it. The bytes are written through unvalidated: Khora `String`s are UTF-8 by
/// construction, so validating here would charge every print for a property the
/// type system already guarantees.
///
/// # Safety
///
/// If `len` is non-zero, `ptr` must point at `len` initialized bytes that stay
/// valid and unmodified for the duration of the call. A zero `len` ignores
/// `ptr` entirely, so the empty string may be passed as null.
// **`u64`, not `usize`**, because generated code passes an `i64` on every
// target. ELF links the two without comparing them; `wasm-ld` compares, and
// links a call whose signature differs to a stub that traps, so every `print`
// in a wasm module ended the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn khora_print_str(ptr: *const u8, len: u64) {
    let len = len as usize;
    let bytes: &[u8] = if len == 0 {
        &[]
    } else {
        if ptr.is_null() {
            fatal("print of a null string with a non-zero length");
        }
        // SAFETY: the caller guarantees `len` initialized bytes at `ptr`, live
        // and unmodified for this call, and `len` is far below `isize::MAX`
        // because it came from an allocation.
        unsafe { std::slice::from_raw_parts(ptr, len) }
    };
    if captured(|out| {
        out.extend_from_slice(bytes);
        out.push(b'\n');
    }) {
        return;
    }
    let mut out = stdout_locked();
    let _ = out.write_all(bytes);
    let _ = out.write_all(b"\n");
}

/// Writes a float and a newline.
///
/// Rust's shortest round-tripping form, which is what a reader wants: `0.1`
/// prints as `0.1` rather than as the seventeen digits that are literally
/// stored, and any two distinct doubles still print differently.
#[unsafe(no_mangle)]
pub extern "C" fn khora_print_float(value: f64) {
    if captured(|out| {
        let _ = writeln!(out, "{value}");
    }) {
        return;
    }
    let mut out = stdout_locked();
    let _ = writeln!(out, "{value}");
}

/// Writes bytes and a newline to **standard error**.
///
/// **The stream is the whole point.** Everything above writes to stdout, which
/// is where a program's *answer* goes; a diagnostic written there is swallowed
/// by the first `> out.txt` anybody types. Until this existed a Khora program
/// had no way to say anything that survived a redirect, which two independent
/// evaluators building command-line tools reported as a real gap and one of
/// them worked around by giving up on the distinction.
///
/// Taking a pointer and a length rather than being dispatched on a type, the
/// way `khora_print_str` is: this is reached from Khora through
/// `String::with_data`, so it needs no compiler intrinsic and `std` can build
/// whatever it likes on top of it.
///
/// **Not line buffered, and deliberately.** Rust's stderr is unbuffered, which
/// is what a diagnostic wants: a program that traps or is killed mid-line
/// should still have said everything it said before that.
///
/// # Safety
///
/// `ptr` must address `len` initialized bytes, live and unmodified for the
/// duration of the call.
// `u64` for the reason `khora_print_str` gives: `std` declares this with an
// `Int` length, which is an `i64` on every target.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn khora_eprint(ptr: *const u8, len: u64) {
    let len = len as usize;
    let mut out = stderr_locked();
    if !ptr.is_null() && len > 0 {
        // SAFETY: the caller's guarantee, and `len` is far below `isize::MAX`
        // because it came from an allocation.
        let bytes = unsafe { std::slice::from_raw_parts(ptr, len) };
        let _ = out.write_all(bytes);
    }
    let _ = out.write_all(b"\n");
}

//! Where a program stops because it was wrong.
//!
//! Arithmetic that overflowed and an index outside its array. Both are the
//! same decision, taken in `docs/design/numbers.md`: a program that runs off
//! the end of its own array is wrong, and continuing with whatever was next in
//! memory is the least useful possible response.

use std::io::Write;

/// Reports an error that reached the entry point, and does not stop.
///
/// **A program that fails said nothing at all.** An uncaught raise out of
/// `main` exited 1 with both streams empty, which is the least useful thing a
/// failure can do: the first person to hit it had `main() raises IoError`, ran
/// it on a missing file, got no output whatsoever, and went looking at their
/// own `print` calls. The payload was right there and carried the path.
///
/// Not `_Noreturn`, and not a trap. The program is *ending*, correctly, with
/// the exit status an entry point that raised is supposed to have; this only
/// says why on the way out. So there is no backtrace hint and no talk of a
/// bug, because neither is true -- an error nobody handled is a program
/// behaving as written.
///
/// The type's name only. An error whose type has `Show` is shown next, by
/// [`khora_unhandled_value`], after this line is out.
///
/// **Written and flushed before the value is computed**, because the value
/// is the type's `Show`, which is user code: one that trapped ended the
/// program with only the trap's own line, and one that looped held it
/// forever, and either way the line saying which error nobody handled was
/// never printed. The name needs nothing but a string literal. Standard
/// error is unbuffered in Rust, so the `flush` is a statement of intent
/// rather than a second write.
///
/// # Safety
///
/// `name` must point at `len` bytes naming the error type -- generated code
/// passes a string literal in `.rodata`, live for the program's whole run.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn khora_unhandled(name: *const u8, len: u64) {
    let bytes = if len == 0 {
        &[][..]
    } else {
        // SAFETY: the caller's contract, above.
        unsafe { std::slice::from_raw_parts(name, len as usize) }
    };
    let mut err = crate::print::stderr_locked();
    let _ = writeln!(
        err,
        "khora: `{}` reached the entry point and nothing handled it",
        String::from_utf8_lossy(bytes)
    );
    let _ = err.flush();
}

/// Says what the error [`khora_unhandled`] just named was: `  value: `
/// and its `Show`, on one line of its own.
///
/// **What the value prevents: one line for every way a call fails.**
/// `SocketError` named a refused port, a host that did not resolve and a
/// denied grant alike; `SocketError::Denied(0.0.0.0:80)` says which, and
/// what to change.
///
/// **Escaped and cut, because the text is the program's data.** A host out
/// of a request with a newline in it forged a second `khora:` line in a log
/// collector, an escape sequence drove the terminal, and a 4 MB body was
/// printed whole. See [`one_bounded_line`]. It is still whatever the type's
/// `Show` says: a `Show` that writes a secret out prints it here.
///
/// # Safety
///
/// `what` must point at `what_len` bytes, live for the call: generated code
/// passes the bytes of the string the `Show` returned.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn khora_unhandled_value(what: *const u8, what_len: u64) {
    let bytes = if what.is_null() || what_len == 0 {
        &[][..]
    } else {
        // SAFETY: the caller's contract, above.
        unsafe { std::slice::from_raw_parts(what, what_len as usize) }
    };
    let mut err = crate::print::stderr_locked();
    let _ = writeln!(err, "  value: {}", one_bounded_line(&String::from_utf8_lossy(bytes)));
}

/// Says which line of `khora.toml` would allow what a `Denied` that reached
/// `main` was refused, after [`khora_unhandled_value`] has shown it.
///
/// **What this prevents: a refusal that never mentions the manifest.**
/// `value: IoError::Denied(/etc/hostname)` was all a program under
/// `default = "deny"` said, and the first person to meet it looked at the
/// file's mode. Prints nothing for any other error, or any other case.
///
/// **It reads the case out of the shown text**, so it relies on `std`'s
/// derived `Show`; `ty` carries the type's module, so a program's own
/// `IoError` is not taken for `std`'s. It has only what the error carries:
/// an `IoError` does not say whether it was a read or a write, so the line
/// names both.
///
/// # Safety
///
/// `ty` must point at `ty_len` bytes naming the type with its module, and
/// `what` at `what_len` bytes, both live for the call: generated code passes
/// a string literal and the bytes of the string the `Show` returned.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn khora_unhandled_denied(ty: *const u8, ty_len: u64, what: *const u8, what_len: u64) {
    if ty.is_null() || what.is_null() {
        return;
    }
    // SAFETY: neither is null, and the caller's contract, above, covers both.
    let (ty, what) = unsafe {
        (
            std::slice::from_raw_parts(ty, ty_len as usize),
            std::slice::from_raw_parts(what, what_len as usize),
        )
    };
    if let Some(line) = what_would_allow(&String::from_utf8_lossy(ty), &String::from_utf8_lossy(what)) {
        let mut err = crate::print::stderr_locked();
        let _ = writeln!(err, "  fix: {line}");
    }
}

/// The line for [`khora_unhandled_denied`], or `None` when `what` is not a
/// refusal by the manifest.
///
/// **A path with `..` in it gets another answer**: no entry but `**` covers
/// one, so naming an entry to add would send the reader in a circle. **So does
/// the working directory itself**: `read = ["."]` is refused before the program
/// is built.
fn what_would_allow(ty: &str, what: &str) -> Option<String> {
    let (table, key, other) = match ty {
        "std::fs::IoError" => ("[permissions.fs]", "read", Some(("write", "writing"))),
        "std::env::EnvError" => ("[permissions]", "env", None),
        "std::process::ProcessError" => ("[permissions]", "process", None),
        "std::net::http::HttpError" => ("[permissions]", "listen", None),
        "std::net::http::CallError" | "std::net::tls::TlsError" => ("[permissions]", "network", None),
        "std::net::socket::SocketError" => ("[permissions]", "network", Some(("listen", "listening"))),
        _ => return None,
    };
    let name = ty.rsplit("::").next().unwrap_or(ty);
    let refused = what.strip_prefix(name)?.strip_prefix("::Denied(")?.strip_suffix(')')?;
    if refused.len() > SHOWN_LIMIT {
        return None;
    }
    if key == "read" && refused.split(['/', '\\']).any(|segment| segment == "..") {
        return Some(
            "khora.toml does not allow this. No entry under `[permissions.fs]` but `**` covers a path with \
             `..` in it, so write the path without it"
                .to_string(),
        );
    }
    // Alone, `"."` is refused when the manifest is read: it covers no file.
    if key == "read" && !refused.starts_with(['/', '\\']) && refused.split(['/', '\\']).all(|piece| matches!(piece, "" | ".")) {
        return Some(
            "khora.toml does not allow this. Under `[permissions.fs]`, `\".\"` allows listing this directory, and \
             has to stand beside another entry. Add it to `read`, as in `read = [\".\", \"./**\"]`, which allows \
             every file below it too, or to `write` if the program was writing"
                .to_string(),
        );
    }
    // As a TOML string, so that a Windows path can be pasted as printed.
    let entry = one_bounded_line(&refused.replace('\\', "\\\\").replace('"', "\\\""));
    let or = other.map(|(key, doing)| format!(", or to `{key}` if the program was {doing}")).unwrap_or_default();
    Some(format!(
        "khora.toml does not allow this. Under `{table}`, add \"{entry}\" to `{key}`, as in \
         `{key} = [\"{entry}\"]`{or}"
    ))
}

/// The most of a shown value [`one_bounded_line`] keeps, in bytes.
const SHOWN_LIMIT: usize = 4096;

/// `text` as one line of at most [`SHOWN_LIMIT`] bytes before escaping.
///
/// **Control characters are written as escapes** -- `\n`, `\r` and
/// `\u{1b}` and the like, everything below 0x20 but a tab, and 0x7f -- so a
/// value cannot end the line it is on or drive a terminal. Tab is kept: it
/// moves nothing but the column. **The cut is on a character boundary**, at
/// or before the limit, and says how many bytes were left out, so a reader
/// knows the value is not whole. Costs nothing on a short plain value but
/// the scan.
fn one_bounded_line(text: &str) -> String {
    let mut cut = text.len().min(SHOWN_LIMIT);
    while !text.is_char_boundary(cut) {
        cut -= 1;
    }
    let mut line = String::with_capacity(cut + 16);
    for c in text[..cut].chars() {
        match c {
            '\n' => line.push_str("\\n"),
            '\r' => line.push_str("\\r"),
            '\t' => line.push('\t'),
            c if (c as u32) < 0x20 || c as u32 == 0x7f => {
                line.push_str(&format!("\\u{{{:x}}}", c as u32));
            }
            c => line.push(c),
        }
    }
    if cut < text.len() {
        line.push_str(&format!("… ({} bytes more)", text.len() - cut));
    }
    line
}

/// Ends the account [`khora_unhandled`] began: what the program does with
/// an error at `main`, and how to keep one from getting there.
#[unsafe(no_mangle)]
pub extern "C" fn khora_unhandled_note() {
    let mut err = crate::print::stderr_locked();
    let _ = writeln!(
        err,
        "note: `main` has nowhere to hand an error, so the program ends here \
         with status 1. Catch it in `main`, or return a `Result`"
    );
}

/// Says what a failure carrying context was, after
/// [`khora_unhandled`] has named its type: `"<note>: <error shown>"`, the
/// failure's `show()`.
///
/// **What this prevents: the context dropped where an operator reads it.**
/// A failure's note -- `processing batch 3: shipping order 42` -- is the
/// reason to attach one, and the type's name alone lost it and the variant.
/// Called only for a failure that has a note, so a program that attaches
/// none prints what it would without one. Costs the error's `Show`, run
/// once on the way out; an error type without one is described by name.
///
/// # Safety
///
/// `note` and `what` must each point at their length in bytes, live for
/// the call: generated code passes the bytes of two strings it holds.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn khora_unhandled_context(note: *const u8, note_len: u64, what: *const u8, what_len: u64) {
    let read = |ptr: *const u8, len: u64| {
        if ptr.is_null() || len == 0 {
            &[][..]
        } else {
            // SAFETY: the caller's contract, above.
            unsafe { std::slice::from_raw_parts(ptr, len as usize) }
        }
    };
    let (note, what) = (read(note, note_len), read(what, what_len));
    let mut err = crate::print::stderr_locked();
    let _ = writeln!(
        err,
        "failure: {}: {}",
        String::from_utf8_lossy(note),
        String::from_utf8_lossy(what)
    );
}

/// Reports arithmetic that did not fit, and stops.
///
/// Overflow traps in every build. A program that passes its tests and then
/// wraps in production is the failure worth spending a branch to prevent, and
/// two behaviors — one for testing, one for shipping — put the difference
/// exactly where it is most expensive to find. `docs/roadmap.md` 6.2.
///
/// `Int::wrapping_add` and its siblings are how you ask for the other thing,
/// in the places that genuinely want it: a hash, a checksum, a PRNG.
///
/// # Safety
///
/// `what` must point at `len` bytes saying what happened, as a whole
/// sentence: it is printed as given, and the runtime adds only the fiber
/// clause and the backtrace note. Generated code passes a string literal in
/// `.rodata`, live for the program's whole run.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn khora_overflow(what: *const u8, len: u64) -> ! {
    let bytes = if len == 0 { &[][..] } else {
        // SAFETY: the caller passes a string literal in `.rodata`, live for the
        // program's whole run.
        unsafe { std::slice::from_raw_parts(what, len as usize) }
    };
    // **The block matters, and it is not style.** On Windows `longjmp` is a
    // real unwind: it runs SEH cleanup on every frame between the jump and the
    // landing point, which includes the destructors Rust emits. A `StderrLock`
    // held across the jump aborted the process with "panic in a function that
    // cannot unwind" — containment working exactly as designed and the host
    // dying anyway. So everything with a `Drop` is confined to a block that
    // ends before `stop` is reached.
    let contained = {
        // **stdout first, or the two streams corrupt each other.** The harness
        // writes `test a ... ok` to stdout, which is block-buffered when it is
        // a pipe; this writes to stderr, which is not. A trap during a run
        // produced the literal line `khora: test a ... ok` -- the trap's own
        // prefix with a *passing* test's line inside it -- and output whose
        // length differed run to run. Flushing first costs nothing on the way
        // out of a process that is about to die.
        let _ = std::io::stdout().flush();
        let mut err = crate::print::stderr_locked();
        let sentence = String::from_utf8_lossy(bytes);
        let _ = writeln!(err, "khora: {sentence}{}", on_which_fiber());
        where_from(&mut err);
        say_what_happens_next(&mut err, &sentence)
    };
    stop(contained)
}

/// Reports a hole somebody left in a program, and stops.
///
/// **A trap rather than a value, for the same reason the others here are.** A
/// `todo()` that returned something would let a half-written program run and
/// answer, which is the outcome every trap in this file exists to prevent: the
/// refusal is the useful part. `-> !` is what makes it usable in any position,
/// so an unwritten match arm type-checks against whatever its neighbors
/// produce and still refuses to run.
#[unsafe(no_mangle)]
pub extern "C" fn khora_todo() -> ! {
    // The same block, for the same reason as `khora_overflow`.
    let contained = {
        // **stdout first, or the two streams corrupt each other.** The harness
        // writes `test a ... ok` to stdout, which is block-buffered when it is
        // a pipe; this writes to stderr, which is not. A trap during a run
        // produced the literal line `khora: test a ... ok` -- the trap's own
        // prefix with a *passing* test's line inside it -- and output whose
        // length differed run to run. Flushing first costs nothing on the way
        // out of a process that is about to die.
        let _ = std::io::stdout().flush();
        let mut err = crate::print::stderr_locked();
        let _ = writeln!(err, "khora: this is not written yet{}", on_which_fiber());
        where_from(&mut err);
        say_what_happens_next(&mut err, "this is not written yet")
    };
    stop(contained)
}

/// Refuses a `race` with no branches, and stops.
///
/// A trap for the reason [`nursery_limit_fail`] gives: an empty race has no
/// answer to wait for, so it would wait forever, and that is a bug where the
/// list was built rather than a failure every `race(..)!` should carry. A
/// literal `[]` is refused at compile time; this is the list built at run
/// time.
#[unsafe(no_mangle)]
pub extern "C" fn khora_race_empty() -> ! {
    // The same block, for the same reason as `khora_overflow`.
    let contained = {
        let _ = std::io::stdout().flush();
        let mut err = crate::print::stderr_locked();
        let sentence = "`race` was given no branches, so there is nothing to wait for";
        let _ = writeln!(err, "khora: {sentence}{}", on_which_fiber());
        where_from(&mut err);
        say_what_happens_next(&mut err, sentence)
    };
    stop(contained)
}

/// Refuses a `Router` connection limit below 1, and stops.
///
/// A trap for the reason [`nursery_limit_fail`] gives, and at the builder
/// rather than at `listen`: the limit is the nursery's, so a value below 1
/// would otherwise stop the program with `bounded_nursery`'s message, naming
/// a function the program never called, after the port was bound. A literal
/// below 1 is refused at compile time; this is the value computed at run
/// time.
#[unsafe(no_mangle)]
pub extern "C" fn khora_connection_limit_fail(most: i64) -> ! {
    // The same block, for the same reason as `khora_overflow`.
    let contained = {
        let _ = std::io::stdout().flush();
        let mut err = crate::print::stderr_locked();
        let sentence = format!(
            "`Router::serving_at_most` needs a limit of at least 1, and this one is {most}"
        );
        let _ = writeln!(err, "khora: {sentence}{}", on_which_fiber());
        where_from(&mut err);
        say_what_happens_next(&mut err, &sentence)
    };
    stop(contained)
}

/// Refuses a bounded nursery whose limit is below 1, and stops.
///
/// A trap, not a raise: a limit of zero or less is a bug in the program or its
/// configuration, and every `bounded_nursery(..)!` in the world would
/// otherwise carry a failure none of them can meet. The message names the
/// value and the function that has no limit.
pub(crate) fn nursery_limit_fail(limit: i64) -> ! {
    // The same block, for the same reason as `khora_overflow`.
    let contained = {
        let _ = std::io::stdout().flush();
        let mut err = crate::print::stderr_locked();
        let sentence = format!(
            "`bounded_nursery` needs a limit of at least 1, and this one is {limit}. \
             `nursery` is the one without a limit"
        );
        let _ = writeln!(err, "khora: {sentence}{}", on_which_fiber());
        where_from(&mut err);
        say_what_happens_next(&mut err, &sentence)
    };
    stop(contained)
}

/// Reports an index that was not in range, and stops.
///
/// A trap rather than a wrapped value or a poisoned read, for the same reason
/// integer overflow traps: a program that reads past its own array is wrong,
/// and the useful thing to do is say where.
#[unsafe(no_mangle)]
pub extern "C" fn khora_bounds_fail(index: i64, len: i64) -> ! {
    // The same block, for the same reason as `khora_overflow`.
    let contained = {
        // **stdout first, or the two streams corrupt each other.** The harness
        // writes `test a ... ok` to stdout, which is block-buffered when it is
        // a pipe; this writes to stderr, which is not. A trap during a run
        // produced the literal line `khora: test a ... ok` -- the trap's own
        // prefix with a *passing* test's line inside it -- and output whose
        // length differed run to run. Flushing first costs nothing on the way
        // out of a process that is about to die.
        let _ = std::io::stdout().flush();
        let mut err = crate::print::stderr_locked();
        let sentence = format!("index {index} is outside an array of {len}");
        let _ = writeln!(err, "khora: {sentence}{}", on_which_fiber());
        where_from(&mut err);
        say_what_happens_next(&mut err, &sentence)
    };
    stop(contained)
}

/// Decides what happens after the message, does the freeing, and says so.
///
/// Returns whether the call is being contained. **Everything that allocates or
/// holds a lock happens here**, inside the caller's block, so that by the time
/// `stop` jumps there is nothing left for an unwind to run.
///
/// **The default is unchanged**: a trap ends the process, which is what
/// `docs/design/traps.md` decided and what a program wants. Containment
/// happens only when a host has asked for it with `khora_set_trap_policy` and
/// only inside an exported call, where `crate::contain` documents why
/// discarding every allocation the call made is sound.
///
/// The message is printed either way. A contained trap is still a bug, and a
/// library that swallowed one in silence would be worse than one that died.
/// `sentence` is the trap's own words, without the fiber clause, for the
/// `run_ended` event of a `khora test --format json` run.
fn say_what_happens_next(err: &mut impl Write, sentence: &str) -> bool {
    if !crate::contain::can_contain() {
        // **Nothing is contained here, and the reader is told what that cost.**
        // Under `khora test` this is the difference between a run that reports
        // itself and one that stops mid-sentence: the harness knows which tests
        // it had not reached, and a trap is the only moment anybody wants that
        // list. Empty outside a test run, where there is no list to give, and
        // on wasm, where `khora test` does not run.
        #[cfg(not(target_family = "wasm"))]
        {
            let _ = err.write_all(crate::testing::trap_context().as_bytes());
            crate::testing::run_ended(sentence);
        }
        #[cfg(target_family = "wasm")]
        let _ = sentence;
        return false;
    }
    let freed = crate::contain::discard();
    let _ = writeln!(
        err,
        "khora: the call was discarded and {freed} object(s) released; the host is still \
         running. `khora_trapped()` reports this until `khora_clear_trap()`"
    );
    true
}

/// Leaves, one way or the other.
///
/// Takes a `bool` rather than doing the deciding, because on Windows `longjmp`
/// is a real unwind — it runs SEH cleanup on every frame between here and the
/// landing point — and this frame must have nothing for it to run. See the
/// comment in [`khora_overflow`].
fn stop(contained: bool) -> ! {
    let _ = std::io::stdout().flush();
    if contained {
        crate::contain::khora_guard_jump()
    }
    std::process::exit(134)
}

/// Which fiber trapped, when it is not the one the program started on, and
/// the request it was answering, when it was answering one.
///
/// **A trap with no `contain` around it takes the whole process down**, so the
/// least a server can be told is which of its concurrent pieces of work was the
/// one that was wrong: on a machine handling a thousand requests, "some
/// addition overflowed" and "fiber 4,102's addition overflowed in GET
/// /items/:id" are a different amount of help. [`crate::request`] says what
/// the name leaves out.
///
/// Empty on the root fiber outside a request, where there is nothing to
/// disambiguate and the number would be noise on every single-threaded
/// program's worst day.
#[cfg(not(target_family = "wasm"))]
pub(crate) fn on_which_fiber() -> String {
    let request = crate::request::in_which_request();
    crate::current::current(|fiber| {
        if fiber.is_spawned() {
            format!(" on fiber {}{request}", fiber.id())
        } else {
            request
        }
    })
}

/// Nothing to disambiguate: a Worker has one instance and no fibers in it.
#[cfg(target_family = "wasm")]
fn on_which_fiber() -> String {
    String::new()
}

/// Prints where the trap came from, if the program was built to know.
///
/// **This is the half of a trap that was missing.** `khora_bounds_fail`'s own
/// doc comment said the useful thing to do is say where, and until the compiler
/// emitted line tables there was no way for it to. Both messages named what had
/// happened, in a program of any size, with nothing to connect it to a line.
///
/// Off unless asked for. A trap is a bug and the first thing anybody does with
/// a bug is re-run it, so a switch costs one attempt and a default costs every
/// well-behaved program a page of stack on the way out.
///
/// **`KHORA_BACKTRACE`, and `RUST_BACKTRACE` as well.** It used to be only the
/// second, on the argument that it is the switch every Rust binary on the
/// machine already answers to — which is true of a machine that has Rust
/// binaries on it, and a Khora user may not. Being told to set a variable named
/// after a different language reads as a leak of what the compiler happens to
/// be written in, and it is one.
///
/// So the message names the Khora one, and both are honored: somebody who
/// already exports `RUST_BACKTRACE=1` for everything still gets a backtrace
/// without being asked twice.
///
/// The frames are symbolized from the debug information the executable carries,
/// so this is only as good as `KHORA_DEBUG` left it. With debug info off the
/// backtrace is addresses, which is worth printing anyway: an address plus the
/// binary is still something a symbolizer can be pointed at later.
pub(crate) fn where_from(err: &mut impl Write) {
    if !backtrace_asked() {
        let _ = writeln!(err, "note: re-run with KHORA_BACKTRACE=1 to see where");
        return;
    }
    let captured = std::backtrace::Backtrace::force_capture().to_string();
    let _ = writeln!(err, "{}", from_khora_down(&captured));
}

/// Whether the reader asked for a backtrace: `KHORA_BACKTRACE` or
/// `RUST_BACKTRACE`, for the reasons [`where_from`] gives.
pub(crate) fn backtrace_asked() -> bool {
    std::env::var_os("KHORA_BACKTRACE").is_some() || std::env::var_os("RUST_BACKTRACE").is_some()
}

/// Drops the runtime's own frames from the top of a captured backtrace.
///
/// Six frames of `backtrace_rs` and `Backtrace::force_capture` sit above the
/// line that actually overflowed, and the top of a backtrace is the part
/// anybody reads first. What is wanted is the Khora frame that trapped, on the
/// first line.
///
/// **A text filter over the formatted backtrace**, which is worth being plain
/// about: `std::backtrace` exposes no way to skip frames, and depending on the
/// `backtrace` crate directly to get one would put an unwinder in the runtime's
/// dependency graph to save six lines. The rule is to cut after the last frame
/// naming this module, and if that frame is ever not found the whole capture is
/// returned unchanged — so the failure mode is the noisy output this replaced,
/// never a backtrace with something real missing from it.
///
/// **The entry points are `#[no_mangle]`, so they have no module path.**
/// Looking only for `khora_rt::trap::` matched the *inner* frame
/// (`where_from`, which is an ordinary Rust function and is mangled) and cut
/// there — leaving `khora_overflow` itself on top, carrying the absolute path
/// of the machine the compiler was built on into a user's crash output. The
/// unit test passed throughout, because its fixture had only one runtime frame
/// and spelled it mangled.
///
/// So the cut is at the **last** frame matching *any* runtime spelling, not at
/// the first pattern that matches anywhere.
///
/// **The unmangled names are listed, not matched by prefix.** A bare `khora_`
/// also matches `khora_fiber_spawn`, which sits *below* the user's frames on a
/// fiber — so the cut ate the very frames it exists to expose, and
/// `a_trap_on_a_fiber_says_which_fiber` said so. These four are this module's
/// whole `#[unsafe(no_mangle)]` surface; a fifth belongs here the day it is
/// added, which is why they sit next to each other rather than being derived.
pub(crate) fn from_khora_down(captured: &str) -> String {
    // `khora_overflow` and `khora_todo` also match their `_contain` forms,
    // which sit one frame below them when a site compiled to leave was not
    // inside a `contain`; `khora_bounds_contain` does not, so it is named.
    const MINE: [&str; 8] = [
        "khora_rt::trap::",
        "khora_rt::fibertrap::",
        "khora_overflow",
        "khora_unhandled",
        "khora_bounds_fail",
        "khora_bounds_contain",
        "khora_todo",
        "khora_connection_limit_fail",
    ];
    // Whole frames, so a cut never lands inside one, and never the program's
    // own: a package may be called `khora_todo`.
    let starts = frame_starts(captured);
    let handler = starts.iter().enumerate().rposition(|(n, &start)| {
        let end = starts.get(n + 1).copied().unwrap_or(captured.len());
        let frame = &captured[start..end];
        let mut names = frame.lines().filter(|line| !line.trim_start().starts_with("at "));
        khora_frame(frame).is_none() && names.any(|name| MINE.iter().any(|mine| name.contains(mine)))
    });
    let Some(handler) = handler else {
        return captured.to_string();
    };
    match starts.get(handler + 1) {
        Some(&start) => as_debugged(from_first_khora(trim_below_khora(&captured[start..]))),
        None => captured.to_string(),
    }
}

/// `frame`, which begins at a frame and may run on past it, as a frame of a
/// Khora function: its number, and the function's name without the `kh$` its
/// symbol begins with.
///
/// **The source file is what tells, when it is a `.kh` or a `.rs`.** Names do
/// not tell on Windows, where the debugger's names have no module (`work`),
/// and Rust's have the `$` that marks Khora's elsewhere
/// (`std::thread::lifecycle::spawn_unchecked::closure$1`): a trap on a fiber
/// printed the runtime's frames there and left out the program's.
///
/// **Otherwise the `$` tells**: there is no source file, or it is the one
/// `khora run prog` was given, which may be called anything. The compiler puts
/// a `$` between a function's module and its name (`btrace$main$deep`). A
/// release build has no debug information to name a frame from, so its name is
/// the symbol, `kh$` and all; `kh$tagged_call0`, which has no module, is a
/// trampoline of the compiler's own. So is `kh$answered_call$0`, which is
/// below every fiber's first function: a number is not a function's name. What
/// precedes the `$` is a plain word in Khora's names and a `::` path in Rust's.
fn khora_frame(frame: &str) -> Option<(&str, &str)> {
    let mut lines = frame.lines();
    let line = lines.next()?;
    let (number, whole) = line.split_once(": ")?;
    if !opens_a_frame(line) {
        return None;
    }
    let name = whole.strip_prefix("kh$").unwrap_or(whole);
    let by_name = name.split_once('$').is_some_and(|(module, function)| {
        module.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
            && !function.trim_end().bytes().all(|b| b.is_ascii_digit())
    });
    match lines.next().and_then(|at| at.trim_start().strip_prefix("at ")) {
        Some(file) if file.contains(".kh:") => Some((number, if by_name { name } else { whole })),
        Some(file) if file.contains(".rs:") => None,
        _ => by_name.then_some((number, name)),
    }
}

/// Drops the frames above the first of Khora's: the runtime function that
/// found the trap, such as `khora_decimal_add`, which carries the path of the
/// machine the runtime was built on and hides the line that called it.
///
/// Unchanged when no frame is Khora's, by the rule [`from_khora_down`] gives.
fn from_first_khora(trimmed: &str) -> &str {
    let first = frame_starts(trimmed).into_iter().find(|&start| khora_frame(&trimmed[start..]).is_some());
    &trimmed[first.unwrap_or(0)..]
}

/// The frames, each function named as a debug build names it: without the
/// `kh$` of its symbol, which is the linker's business and not the reader's.
fn as_debugged(frames: &str) -> String {
    let mut said = String::with_capacity(frames.len());
    let mut at = 0;
    for line in frames.split_inclusive('\n') {
        match khora_frame(&frames[at..]) {
            Some((number, name)) => {
                said.push_str(&format!("{number}: {name}"));
                said.push_str(&line[line.trim_end_matches(['\r', '\n']).len()..]);
            }
            None => said.push_str(line),
        }
        at += line.len();
    }
    said
}

/// Drops the host's frames from the *bottom* of a trimmed backtrace.
///
/// **The top was trimmed; the bottom was not, and under `khora test` the bottom
/// is most of it.** A trap in a test printed three Khora frames and then
/// thirteen of `khora_rt::testing`, `std::sys::backtrace`,
/// `std::thread::lifecycle` and `core::panicking` — carrying
/// `/rustc/<hash>/library/std/...` and the absolute path of the machine the
/// compiler was built on into a user's crash output. Under `khora run` the
/// tail is four short frames (`main`, `__libc_start_main`, `_start`) that cost
/// nothing, which is why nobody had looked.
///
/// Cuts after the last frame that [`khora_frame`] says is Khora's.
///
/// **Returns the input unchanged when no Khora frame is found**, matching the
/// rule above it: the failure mode is the noisy output this replaced, never a
/// backtrace with something real missing.
fn trim_below_khora(trimmed: &str) -> &str {
    let openers = frame_starts(trimmed);
    let last_khora = openers
        .iter()
        .rposition(|&start| khora_frame(&trimmed[start..]).is_some());

    match last_khora {
        Some(index) => match openers.get(index + 1) {
            Some(&next) => trimmed[..next].trim_end(),
            None => trimmed,
        },
        None => trimmed,
    }
}

/// Where each frame starts, so a cut lands on a boundary rather than inside a
/// frame's `at <file>:<line>` continuation.
fn frame_starts(frames: &str) -> Vec<usize> {
    std::iter::once(0)
        .filter(|_| opens_a_frame(frames))
        .chain(frames.match_indices('\n').filter_map(|(i, _)| {
            let after = i + 1;
            opens_a_frame(&frames[after..]).then_some(after)
        }))
        .collect()
}

/// How many frames of a contained trap are printed from the end that trapped,
/// and how many from the end that called.
#[cfg(not(target_family = "wasm"))]
const FRAMES_KEPT: (usize, usize) = (50, 10);

/// `frames` with the middle of a long backtrace left out, and how many were.
///
/// **What this prevents: a request that fills the disk.** A recursion as deep
/// as its input has a frame for each step, and an 8 MB stack holds a quarter
/// of a million of them: one trap at the bottom wrote 29 MB of log. A trap
/// that ends the program prints them all, because it does so once.
#[cfg(not(target_family = "wasm"))]
pub(crate) fn without_the_middle(frames: &str) -> String {
    let (first, last) = FRAMES_KEPT;
    let starts = frame_starts(frames);
    if starts.len() <= first + last {
        return frames.to_string();
    }
    let left_out = starts.len() - first - last;
    let (from, to) = (starts[first], starts[starts.len() - last]);
    format!("{}      ... {left_out} frames left out ...\n{}", &frames[..from], &frames[to..])
}

/// Whether `line` begins a numbered backtrace frame — spaces, digits, `:`.
fn opens_a_frame(line: &str) -> bool {
    let rest = line.trim_start_matches(' ');
    let digits = rest.trim_start_matches(|c: char| c.is_ascii_digit());
    digits.len() < rest.len() && digits.starts_with(':')
}

#[cfg(test)]
mod tests {
    use super::from_khora_down;

    /// **Only the manifest's refusals name an entry, and the entry can be
    /// pasted**: a Windows path is escaped for TOML, a path no entry covers
    /// says so instead, and `NotFound(..Denied(..))` is not a refusal.
    #[test]
    fn a_refusal_names_an_entry_that_would_work() {
        use super::what_would_allow;
        let read = what_would_allow("std::fs::IoError", "IoError::Denied(C:\\data\\a.txt)").expect("a refusal");
        assert!(read.contains(r#"`read = ["C:\\data\\a.txt"]`"#), "{read}");
        assert!(read.ends_with("or to `write` if the program was writing"), "{read}");
        let climbs = what_would_allow("std::fs::IoError", "IoError::Denied(data/../a)").expect("a refusal");
        assert!(climbs.contains("without it") && !climbs.contains("read ="), "{climbs}");
        for here in [".", "./", "././"] {
            let listing = what_would_allow("std::fs::IoError", &format!("IoError::Denied({here})")).expect("a refusal");
            assert!(listing.contains(r#"`read = [".", "./**"]`"#), "{listing}");
            assert!(!listing.contains(&format!("[\"{here}\"]")), "{listing}");
        }
        let forged = what_would_allow("std::env::EnvError", "EnvError::Denied(A\nkhora: ok)").expect("a refusal");
        assert!(!forged.contains('\n'), "{forged}");
        assert_eq!(what_would_allow("std::fs::IoError", "IoError::NotFound(IoError::Denied(x))"), None);
        assert_eq!(what_would_allow("demo::main::IoError", "IoError::Denied(x)"), None);
    }

    /// **A shown value is one line, and a bounded one**: no control
    /// character survives to end the line or drive a terminal, a tab is
    /// kept, and a cut never splits a character and says how much is gone.
    #[test]
    fn a_shown_value_is_one_bounded_line() {
        use super::{one_bounded_line, SHOWN_LIMIT};
        assert_eq!(
            one_bounded_line("a\nb\rc\u{1b}[2J\u{7f}\u{0}\td"),
            "a\\nb\\rc\\u{1b}[2J\\u{7f}\\u{0}\td"
        );
        assert_eq!(one_bounded_line("plain"), "plain");
        let whole = "x".repeat(SHOWN_LIMIT);
        assert_eq!(one_bounded_line(&whole), whole, "exactly the limit is not cut");
        let long = format!("x{}", "é".repeat(SHOWN_LIMIT));
        let line = one_bounded_line(&long);
        let kept = line.split('…').next().unwrap();
        assert_eq!(kept.len(), SHOWN_LIMIT - 1, "the cut steps back off the middle of `é`");
        assert!(line.ends_with(&format!("… ({} bytes more)", long.len() - kept.len())), "{line:?}");
    }

    /// A capture with the shape the real one has: the runtime's frames, the
    /// trap handler, then the Khora frames that are the whole point.
    const CAPTURE: &str = concat!(
        "   0: std::backtrace_rs::backtrace::win64::trace\n",
        "             at library/std/src/backtrace.rs:85\n",
        "   5: khora_rt::trap::khora_overflow\n",
        "             at ./crates/khora-rt/src/trap.rs:33\n",
        "   6: deep\n",
        "             at main.kh:6\n",
        "   7: main\n",
        "             at main.kh:15\n",
    );

    #[test]
    fn the_runtimes_own_frames_come_off_the_top() {
        let trimmed = from_khora_down(CAPTURE);
        assert!(trimmed.starts_with("   6: deep"), "got {trimmed:?}");
        assert!(trimmed.contains("main.kh:15"), "the rest is kept");
        assert!(!trimmed.contains("backtrace_rs"), "the runtime's frames are gone");
    }

    /// The one thing this must never do is eat a frame it did not recognize.
    #[test]
    fn a_capture_without_the_trap_handler_is_left_alone() {
        let other = "   0: something\n             at elsewhere.rs:1\n";
        assert_eq!(from_khora_down(other), other);
    }

    /// A trap frame with nothing after it — the whole program was one function
    /// — leaves the capture rather than returning an empty string.
    #[test]
    fn a_trap_with_no_frames_below_it_is_left_alone() {
        let only = "   5: khora_rt::trap::khora_overflow\n             at trap.rs:33\n";
        assert_eq!(from_khora_down(only), only);
    }

    /// A capture taken under the test harness, where the host's frames sit
    /// *below* the program's rather than above them.
    ///
    /// Abridged from a real one: the full version carried thirteen host frames
    /// and the absolute path of the machine the compiler was built on.
    const UNDER_HARNESS: &str = concat!(
        "   1: khora_rt::trap::where_from\n",
        "   2: khora_overflow\n",
        "   3: traptest$main$#test$1\n",
        "             at ./src/main.kh:9:14\n",
        "   4: kh$tagged_call0\n",
        "   5: khora_rt::testing::khora_test_run::{closure#2}\n",
        "             at /general/khoralang/crates/khora-rt/src/testing.rs:242:25\n",
        "   6: std::sys::backtrace::__rust_begin_short_backtrace\n",
        "             at /rustc/48a229ceaefd/library/std/src/sys/backtrace.rs:166:18\n",
    );

    /// The host's frames come off the bottom as well as the top.
    #[test]
    fn the_hosts_frames_come_off_the_bottom_too() {
        let trimmed = from_khora_down(UNDER_HARNESS);

        assert!(
            trimmed.starts_with("   3: traptest$main$#test$1"),
            "the trapping test's frame is first: {trimmed:?}"
        );
        assert!(
            trimmed.contains("./src/main.kh:9:14"),
            "its source line is kept: {trimmed:?}"
        );

        // The point of the cut: a user's crash output is not a tour of the
        // compiler's build directory.
        assert!(
            !trimmed.contains("/general/khoralang"),
            "the build machine's paths are gone: {trimmed:?}"
        );
        assert!(
            !trimmed.contains("/rustc/"),
            "the Rust toolchain's paths are gone: {trimmed:?}"
        );
        assert!(
            !trimmed.contains("khora_rt::testing"),
            "the harness's own frames are gone: {trimmed:?}"
        );
        assert!(
            !trimmed.contains("kh$tagged_call0"),
            "the runtime trampoline is not a Khora frame: {trimmed:?}"
        );
    }

    /// The `run` shape still keeps every Khora frame.
    ///
    /// **The risk in cutting from the bottom is cutting too early.** A program
    /// with three of its own frames must keep all three; only the C runtime
    /// below them goes.
    #[test]
    fn every_khora_frame_survives_the_bottom_cut() {
        let capture = concat!(
            "   1: khora_overflow\n",
            "   2: btrace$main$deep\n",
            "             at ./src/main.kh:5:45\n",
            "   3: btrace$main$middle\n",
            "             at ./src/main.kh:6:33\n",
            "   4: btrace$main$main\n",
            "             at ./src/main.kh:10:18\n",
            "   5: main\n",
            "   6: __libc_start_main\n",
            "   7: _start\n",
        );
        let trimmed = from_khora_down(capture);

        for frame in ["btrace$main$deep", "btrace$main$middle", "btrace$main$main"] {
            assert!(trimmed.contains(frame), "{frame} should survive: {trimmed:?}");
        }
        assert!(!trimmed.contains("__libc_start_main"), "the C runtime goes: {trimmed:?}");
        assert!(!trimmed.contains("_start"), "the C runtime goes: {trimmed:?}");
    }

    /// **A release build names frames by their symbols**, which begin `kh$`.
    /// Read as the compiler's own trampolines they were no Khora frame at
    /// all, so nothing below was cut and the prefix was printed.
    #[test]
    fn a_release_backtrace_reads_like_a_debug_one() {
        let capture = concat!(
            "   1: khora_rt::trap::where_from\n",
            "   2: khora_overflow\n",
            "   3: kh$boom$main$average\n",
            "   4: kh$tagged_call0\n",
            "   5: kh$boom$main$main\n",
            "   6: kh$answered_call$0\n",
            "   7: main\n",
            "   8: __libc_start_main\n",
        );
        assert_eq!(
            from_khora_down(capture),
            "   3: boom$main$average\n   4: kh$tagged_call0\n   5: boom$main$main"
        );
    }

    /// **On Windows the debugger names a Khora function without its module and
    /// Rust's closures with a `$`**, so going by names kept the runtime's
    /// frames and dropped the program's. As captured there, paths shortened.
    #[test]
    fn a_windows_backtrace_keeps_the_programs_frames() {
        let capture = concat!(
            "   6: khora_rt::trap::khora_overflow\n",
            "             at D:\\a\\crates\\khora-rt\\src\\trap.rs:300\n",
            "   7: work\n",
            "             at D:\\a\\trap_on_a_fiber\\main.kh:12\n",
            "   8: main\n",
            "             at D:\\a\\trap_on_a_fiber\\main.kh:16\n",
            "   9: tagged_call0\n",
            "  10: khora_rt::fiber::spawn_with_failure::closure$1\n",
            "             at D:\\a\\crates\\khora-rt\\src\\fiber.rs:900\n",
            "  11: std::sys::backtrace::__rust_begin_short_backtrace<khora_rt::fiber::closure_env$1,tuple$<> >\n",
            "             at /rustc/0ef1bc38/library/std\\src\\sys\\backtrace.rs:166\n",
            "  12: std::thread::lifecycle::spawn_unchecked::closure$1::closure$0\n",
            "  13: BaseThreadInitThunk\n",
        );
        assert_eq!(
            from_khora_down(capture),
            concat!(
                "   7: work\n             at D:\\a\\trap_on_a_fiber\\main.kh:12\n",
                "   8: main\n             at D:\\a\\trap_on_a_fiber\\main.kh:16"
            )
        );
    }

    /// **A program need not be in a `.kh`**: `khora run prog` takes any file.
    /// Going by the file alone kept std's frame and dropped the program's.
    #[test]
    fn a_program_in_a_file_with_another_name_keeps_its_frames() {
        let capture = concat!(
            "   2: khora_overflow\n",
            "             at /home/somebody/crates/khora-rt/src/trap.rs:269:5\n",
            "   3: main$deep\n",
            "             at ./prog:8:56\n",
            "   4: std$core$#List::fold$Int\n",
            "             at /opt/khora/std/core.kh:1202:61\n",
            "   5: main$main\n",
            "             at ./prog:12:39\n",
            "   6: enum2$<core::option::Option<i64> >::unwrap\n",
            "             at /rustc/0ef1bc38/library/core/src/option.rs:1:1\n",
            "   7: main\n",
        );
        assert_eq!(
            from_khora_down(capture),
            concat!(
                "   3: main$deep\n             at ./prog:8:56\n",
                "   4: std$core$#List::fold$Int\n             at /opt/khora/std/core.kh:1202:61\n",
                "   5: main$main\n             at ./prog:12:39",
            )
        );
    }

    /// **A program may be called what a trap is called.** Every frame of a
    /// package named `khora_todo` was taken for the trap handler's, and what
    /// was printed was the C runtime's three.
    #[test]
    fn a_package_named_like_a_trap_keeps_its_frames() {
        let debug = concat!(
            "   1: khora_rt::trap::where_from\n",
            "   2: khora_overflow\n",
            "             at /home/somebody/crates/khora-rt/src/trap.rs:269:5\n",
            "   3: khora_todo$main$deep\n",
            "             at /home/me/khora_todo/src/main.kh:8:56\n",
            "   4: call_back\n",
            "             at /home/me/khora_todo/native/src/lib.rs:9:5\n",
            "   5: khora_todo$main$main\n",
            "             at /home/me/khora_todo/src/main.kh:12:39\n",
            "   6: main\n",
        );
        assert_eq!(
            from_khora_down(debug),
            concat!(
                "   3: khora_todo$main$deep\n             at /home/me/khora_todo/src/main.kh:8:56\n",
                "   4: call_back\n             at /home/me/khora_todo/native/src/lib.rs:9:5\n",
                "   5: khora_todo$main$main\n             at /home/me/khora_todo/src/main.kh:12:39",
            )
        );
        let release = concat!(
            "   1: khora_rt::trap::where_from\n",
            "      khora_overflow\n",
            "   2: kh$khora_todo$main$deep\n",
            "   3: kh$khora_todo$main$main\n",
            "   4: main\n",
        );
        assert_eq!(from_khora_down(release), "   2: khora_todo$main$deep\n   3: khora_todo$main$main");
    }

    /// Both ends of a long backtrace are kept, whole frames each, and a short
    /// one and the note that stands in for one are left alone.
    #[test]
    fn a_long_backtrace_loses_its_middle() {
        let frames = |n: usize| -> String {
            (0..n).map(|i| format!("{i:4}: m$main$f{i}\n             at ./src/main.kh:{i}\n")).collect()
        };
        assert_eq!(super::without_the_middle(&frames(60)), frames(60));
        let cut = super::without_the_middle(&frames(1000));
        assert_eq!(cut.lines().count(), 121, "{cut}");
        assert!(
            cut.contains("at ./src/main.kh:49\n      ... 940 frames left out ...\n 990: m$main$f990\n"),
            "{cut}"
        );
        assert!(cut.ends_with("at ./src/main.kh:999\n"), "{cut}");
        let note = "note: re-run with KHORA_BACKTRACE=1 to see where\n";
        assert_eq!(super::without_the_middle(note), note);
    }

    /// A runtime function that finds the trap itself is not where it
    /// happened: the Khora line that called it is, and is first.
    #[test]
    fn the_runtime_function_that_trapped_comes_off_too() {
        let capture = concat!(
            "   0: khora_rt::trap::where_from\n",
            "   1: khora_rt::fibertrap::record\n",
            "             at /home/somebody/crates/khora-rt/src/fibertrap.rs:215\n",
            "   2: khora_rt::decimal::refuse\n",
            "             at /home/somebody/crates/khora-rt/src/decimal.rs:138\n",
            "   3: khora_decimal_add\n",
            "             at /home/somebody/crates/khora-rt/src/decimal.rs:200\n",
            "   4: shop$main$total\n",
            "             at ./src/main.kh:12\n",
            "   5: main\n",
        );
        assert_eq!(from_khora_down(capture), "   4: shop$main$total\n             at ./src/main.kh:12");
    }

    /// **The shipped entry points are `#[no_mangle]`, so a real capture spells
    /// them without a module path**, and `CAPTURE` above does not.
    ///
    /// That gap hid a live bug: the filter looked only for
    /// `khora_rt::trap::`, found nothing in a real trap, fell back to
    /// "return it unchanged", and every user's crash output carried a runtime
    /// frame naming an absolute path on the machine the compiler was built on.
    /// Every test here passed the whole time, because every fixture used the
    /// mangled spelling.
    ///
    /// So this asserts on the *bare* spelling. It is the shape the linker
    /// produces, and the one a user sees.
    #[test]
    fn a_no_mangle_trap_frame_is_trimmed_too() {
        let real = concat!(
            "   0: std::backtrace::Backtrace::force_capture\n",
            "             at library/std/src/backtrace.rs:332\n",
            "   1: khora_overflow\n",
            "             at /home/somebody/khoralang/crates/khora-rt/src/trap.rs:93\n",
            "   2: bt$main$deep\n",
            "             at ./src/main.kh:6\n",
        );

        let trimmed = from_khora_down(real);
        assert!(trimmed.starts_with("   2: bt$main$deep"), "got {trimmed:?}");
        assert!(
            !trimmed.contains("khora_overflow"),
            "the runtime frame is gone: {trimmed:?}"
        );
        assert!(
            !trimmed.contains("/home/somebody/"),
            "and with it the build machine's path: {trimmed:?}"
        );
    }

    /// Both runtime frames come off, not just the first one matched.
    ///
    /// A real capture has two: `khora_rt::trap::where_from` is an ordinary Rust
    /// function and is mangled, and `khora_overflow` below it is `#[no_mangle]`
    /// and is not. Searching the patterns in order and taking the first hit cut
    /// at `where_from` and left `khora_overflow` — and its absolute build path
    /// — on top. The cut belongs at the *last* runtime frame however it is
    /// spelled.
    #[test]
    fn both_runtime_frames_come_off() {
        let real = concat!(
            "   0: khora_rt::trap::where_from\n",
            "             at /home/somebody/khoralang/crates/khora-rt/src/trap.rs:243\n",
            "   1: khora_overflow\n",
            "             at /home/somebody/khoralang/crates/khora-rt/src/trap.rs:93\n",
            "   2: bt$main$deep\n",
            "             at ./src/main.kh:6\n",
        );

        let trimmed = from_khora_down(real);
        assert!(trimmed.starts_with("   2: bt$main$deep"), "got {trimmed:?}");
        assert!(
            !trimmed.contains("khora_overflow") && !trimmed.contains("where_from"),
            "no runtime frame survives: {trimmed:?}"
        );
        assert!(
            !trimmed.contains("/home/somebody/"),
            "and with them the build machine's path: {trimmed:?}"
        );
    }

    /// A frame below the user's is not the runtime's to trim.
    ///
    /// Matching `khora_` by prefix also matched `khora_fiber_spawn`, which sits
    /// *under* the Khora frames on a fiber — so the cut took the user's code
    /// with it and a trap on a fiber showed nothing but the runtime beneath it.
    /// `a_trap_on_a_fiber_says_which_fiber` caught this in the full suite; this
    /// is the same contract in one function, where a reader can see it.
    #[test]
    fn a_runtime_frame_below_the_user_is_left_alone() {
        let on_a_fiber = concat!(
            "   1: khora_overflow\n",
            "             at /home/somebody/crates/khora-rt/src/trap.rs:93\n",
            "   2: t$main$work\n",
            "             at ./src/main.kh:12\n",
            "   3: khora_fiber_spawn\n",
            "             at /home/somebody/crates/khora-rt/src/fiber.rs:377\n",
        );

        let trimmed = from_khora_down(on_a_fiber);
        assert!(
            trimmed.starts_with("   2: t$main$work"),
            "the user's frame survives: {trimmed:?}"
        );
        assert!(
            trimmed.contains("main.kh:12"),
            "and so does its line: {trimmed:?}"
        );
    }
}

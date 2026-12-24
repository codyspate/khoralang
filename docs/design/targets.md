# Targets

Khora compiled for the machine it was running on and nothing else, because
`target_machine` initialized only the native target and there was nowhere for a
`--target` to point. **Step one of the four below is done**: it initializes
every backend inkwell was built with and takes its triple from `KHORA_TARGET`,
and `tests/targets.rs` proves an object comes out for the machine that was
asked for — a WebAssembly module, an aarch64 ELF and an x86-64 ELF, all from a
Windows host.

Steps two to four are not done for every target. Where they are -- wasm
libraries and static musl executables -- a cross build links; elsewhere it
stops at the link with a message that says which target its object was for
and that a linker and sysroot are what is missing.

That is a smaller problem than it looks for correctness and a large one for
adoption: `docs/positioning.md` puts Khora where a team is choosing Go, and
`GOOS=linux GOARCH=arm64 go build` is a headline feature of the thing being
compared against.

## This is not a `std` question

`docs/design/ecosystem.md`'s rule decides what belongs in the standard library.
Almost nothing here does. A target is a property of the compiler and the
runtime, and the only `std` consequence is that a module which binds a syscall
needs one implementation per platform — which `std::net` already does, in
`socket_linux.kh`, `socket_macos.kh` and `socket_windows.kh`. The pattern is
established; there would just be more of it.

## Cross-compilation first, WebAssembly as its first consumer

The temptation is to treat wasm as a special project. It should be the second
target that works, not the first exception:

1. ~~a `--target` flag, and a `TargetMachine` built from a triple rather than
   from the host~~ — **done**, as `KHORA_TARGET`. It reuses the variable that
   already chose which `std` files a build reads, rather than adding a second
   one that could disagree with it: a build cannot now generate for one
   platform while compiling another's bindings. Three-letter families
   (`linux`, `macos`, `windows`) keep their old meaning of "the host's
   architecture, that platform's `std`", because a build that quietly changed
   architecture under somebody would be a surprise;
2. ~~`khora-rt` cross-compiled for that triple, and its platform bindings
   selected by it rather than by `cfg(windows)` versus `cfg(unix)`~~ —
   **done for wasm**. The dependencies that need an operating system are behind
   `cfg(not(target_family = "wasm"))`, and so are the seventeen modules that use
   them; what is left is the heap, reference counting, strings, arrays,
   decimals and the traps, which is what the eight `std` files a wasm build
   selects actually reach;
3. ~~a linker and sysroot for the target~~ — **done for wasm**, which needs no
   sysroot: there is no libc to find and no CRT to link, so `wasm-ld` plus the
   runtime archive is the whole of it. **Done for the two musl targets**, below.
   Not done for `aarch64-unknown-linux-gnu` *from another machine*: that needs
   arm64 glibc, and the supported path is a native arm64 toolchain instead;
4. the toolchain able to *fetch* a target's runtime and sysroot, which is
   roadmap 10.6's version-management machinery pointed at a second axis. Still
   open, and now the only thing between here and a `.wasm` that builds on a
   fresh checkout: today `cargo build -p khora-rt --target wasm32-unknown-unknown`
   has to be run by hand first.

Doing those four buys `linux/arm64` for containers, `x86_64-unknown-linux-musl`
for a static binary in a `scratch` image, and macOS from a Linux CI runner —
each of which is worth as much as wasm to somebody, and none of which needs a
new idea. Then wasm is the target that exercises the mechanism hardest.

## WebAssembly

**The compiler side is nearly free.** `docs/llvm-setup.md` §4 records that the
pinned LLVM already has the WebAssembly backend compiled in — it is in
`llvm-config --targets-built` — and inkwell's feature was switched off only
because nothing emitted for it. Nothing in inference, row unification,
monomorphization or Perceus cares what the target is.

**The runtime side has one obstacle that is not a matter of work.**

### WebAssembly cannot switch stacks

The call stack is not addressable memory in the MVP. A stackful coroutine has to
save a stack pointer and restore another one, and there is no stack pointer to
save. corosensei ships backends for x86, x86_64, aarch64, arm, riscv, powerpc64
and loongarch64 and none for wasm, and that is not an oversight.

Phase 11 is built on exactly that operation. The choices are:

- **The stack-switching proposal.** The right answer, and not broadly shipped.
- **JSPI.** Works in browsers and Node, suspends only across a JavaScript
  boundary, and ties the runtime to a host that has JavaScript in it.
- **Asyncify.** Binaryen rewrites the whole program into a state machine that
  can unwind and rewind. It works everywhere and costs code size and speed —
  and it is the same state-machine transform Phase 11 rejected for the language
  itself, arriving through the back door.
- **Do not have fibers on wasm.** Blocking, single-threaded, one request at a
  time.

### The fourth option is better than it sounds

An edge isolate is single-threaded anyway. Cloudflare gives a Worker one thread;
so does Fastly; a Lambda handler is one invocation. The concurrency a fiber
buys is worth much less there than it is in a long-lived server, and the thing
that actually matters — not blocking a worker on I/O — is the *host's* problem
in that model.

11E's blocking pool already has the shape: `blocking()` checks whether there is
a worker to protect and calls straight through when there is not. A wasm build
where that is always the answer is a supported configuration rather than a
special case.

**So: ship wasm without fibers, and let stack-switching add them later.** The
alternative is shipping Asyncify's cost to every wasm user for a feature most of
them cannot use.

### The other porting work, in order of nuisance

- **Threads.** Workers, the timer thread, the reactor thread and the blocking
  pool all use `std::thread`. wasm needs the threads proposal, a
  `SharedArrayBuffer` and cross-origin isolation in a browser, and none of that
  in an isolate. Single-threaded mode is the same work as the item above.
- **Sockets.** `reactor.rs` binds `poll` and `WSAPoll`; `net.rs` binds `recv`,
  `send` and `accept`. WASI preview 2 has sockets; a Cloudflare Worker has
  `fetch` and nothing that looks like a socket. This is where the target
  flavors stop being interchangeable.
- **TLS.** `rustls` with `ring`. Partial wasm support, and in an isolate the
  host terminates TLS anyway, so the honest answer may be that
  `std::net::tls` is not available on that target rather than that it is slow.
- **Time and randomness.** `khora_unix_millis` and the entropy source both need
  host calls. Small, but they are in `std`'s `Clock` and `Random` handlers.
- **Stacks.** No `mmap`, so corosensei's guard-paged allocation does not apply —
  moot if there are no coroutines.

### Which wasm, though

The three are not one target and the choice is not obvious:

| | runtime | sockets | who wants it |
| --- | --- | --- | --- |
| `wasm32-unknown-unknown` + JS glue | browser, Cloudflare | host `fetch` | Cloudflare Workers, browsers |
| `wasm32-wasip1` | wasmtime, Fastly, Spin | WASI sockets | Fastly Compute, Spin, CLI plugins |
| components / `wasip2` | wasmtime, jco | WASI 0.2 | anything composing wasm modules |

**The first target is `wasm32-unknown-unknown`, for Cloudflare Workers.**
That is the motivating platform and it settles several of the questions above
at once: the host does the networking through `fetch`, so `std::net`'s sockets
and `rustls` are not needed and their absence is not a gap; the isolate is
single-threaded, so the no-fibers build is the right build rather than a
compromise; and there is no filesystem, so `std::fs` and a `Db` engine are
satisfied by the host — D1 or KV behind the `Db` capability — rather than by
SQLite.

One correction worth recording because it is easy to conflate: **AWS CloudFront
does not run WebAssembly.** CloudFront Functions is a restricted JavaScript
runtime and Lambda@Edge is Node or Python. Cloudflare Workers, Fastly Compute,
Deno Deploy, Vercel Edge and Spin are the wasm platforms, and Fastly and Spin
want `wasip1` rather than the target above — so the second wasm target is a
separate piece of work and not a rename.

**Components are the interesting long game.** A WIT interface is a record of
typed functions, which is what a Khora capability already is. An effect could
become a component import rather than fighting one, and a handler could become
a component export. That is a better fit than any other language has with WIT,
and it is worth not foreclosing while the first target is chosen.

## Which `std` a wasm build gets — **decided and implemented**

`family_of` read every non-Windows, non-Apple triple as `linux`, so a wasm
build selected `socket_linux.kh` and compiled bindings to syscalls that are not
there. The comment above it said this was wrong and would be the next thing to
change, which it then was not for a while: a comment admitting a bug is not a
fix, and this one had the shape of one.

WebAssembly is now its own family. **Naming it is most of the fix**, because
every file already carrying a `_posix`, `_linux`, `_macos` or `_windows` suffix
stops being selected the moment `wasm` is none of those — the sockets and the
process bindings fell out without being touched. What was left was the
*unsuffixed* modules that call the host anyway, and bare means every target. So
there is now a `_native` suffix meaning the three families that are an
operating system, and six files wear it:

| | why |
| --- | --- |
| `fs_native.kh` | a filesystem |
| `io_native.kh` | standard input |
| `env_native.kh` | `getenv`, `strlen`, `memcpy` |
| `process_native.kh` | its `std::process::shell` is per-OS |
| `net/http_native.kh` | needs sockets |
| `net/tls_native.kh` | needs sockets |

A wasm build selects eight `std` files: `core`, `decimal`, `json`, `time`,
`trace`, `db`, `ai`, `random`. Every extern left in those is a `khora_*`
runtime call rather than a libc one, so they are satisfied by whatever
`khora-rt` a wasm build eventually links — which is step two and not done.

**This decides one of the open questions below.** A `std` module that cannot
work on a target is *absent* rather than present-and-failing: `import
std::fs::{...}` in a Worker build is `cannot find module`, at the import, from
the ordinary resolver. No new mechanism, and the error names the thing that is
actually wrong.

The coherence of the subset is what `khora-codegen-llvm/tests/portability.rs`
checks, with `wasm` in the same loop as the other three. Removing modules can
leave the remainder with a dangling import — `process.kh` importing a
`std::process::shell` that no longer exists was exactly that, and nobody would
have found it until a Worker build was attempted.

## What a wasm build produces — **and it runs**

```
$ KHORA_TARGET=wasm32-unknown-unknown khora build . --lib
library src/lib.wasm from 8 module(s) [debug]
header  src/lib.h
```

```js
const { instance } = await WebAssembly.instantiate(bytes, {});
instance.exports.price(3n, 4n)        // 12n
```

**No imports.** The module carries everything it needs, which is the property
that makes it deployable to a host that offers nothing.

### Three bugs between "an object is emitted" and that

Every one of them produced an artifact that looked right.

**The runtime ABI was the host's word size.** Seven functions took a Rust
`usize` and were declared `i64` by the code generator — correct on the three
64-bit targets and wrong on every other one, and `KhoraHeader::refcount` was a
`usize` too, so the object header was 12 bytes on `wasm32` and 16 everywhere
else while the backend read a `KHORA_HEADER_SIZE` compiled for the *host*.
`wasm-ld` was the first linker to notice, because it checks signatures where an
ELF or COFF linker matches on the name alone. Fixed by making the ABI
fixed-width rather than by teaching the backend the pointer size: a contract
between generated code and the runtime that changes shape per target is one
more thing to get wrong, and it would have had to be got right again at every
call site.

**`--allow-undefined` stopped the linker resolving.** It reads as "let the host
supply what is missing"; what it does is turn an unresolved symbol into an
import without looking further. `khora_overflow`, `khora_contain_enabled` and
`khora_export_call` all came out as `env.` imports *while defined in the
archive on the same command line*. The module linked, validated, and exported
exactly the right names.

**And the archive was the host's.** `runtime_archive` probes next to the
`khora` binary first, which is right for a native build and hands a wasm link
an x86-64 `.lib`. Under `--allow-undefined` that was silent; without it,
`wasm-ld` says so once per archive member.

### Size

1.9 MB, from `--export=` naming each symbol rather than `--export-dynamic`,
which published 1,255 of them and defeated dead-code elimination. Most of what
remains is Rust's formatting and backtrace machinery reached from the trap
handler — a wasm trap needs neither, and shrinking it is the obvious next
thing. A Worker's limit is 1 MB compressed on the free plan, so this is close
rather than comfortable.

**`wasm32-wasip1` is deliberately not folded in.** WASI has files, an
environment and a clock, so it wants most of what `_native` holds; it is a
`_wasi` family of its own, and pretending it is the same target as a Worker
would put back the mistake this fixed in a subtler place.

## Other targets the same mechanism buys

- **`x86_64-unknown-linux-musl` and `aarch64-unknown-linux-musl`** — **done**,
  as static executables. See below.
- **`aarch64-unknown-linux-gnu`** — **done as a native toolchain**, built and
  tested on GitHub's `ubuntu-24.04-arm` runner. Not as a cross target.
- **`aarch64-apple-darwin` from Linux CI**, which removes the ten-times billing
  multiplier that `.github/workflows/runtime.yml` exists to avoid. Open.

## Static musl executables — **implemented**

`khora build --target <arch>-unknown-linux-musl` from either Linux toolchain.

**Where the C library comes from: Rust's musl target.** `rustup target add`
installs `lib/rustlib/<triple>/lib/self-contained/` with musl 1.2.5's `libc.a`
and start files and LLVM's `libunwind.a`. The runtime is compiled against that
same Rust toolchain, so the two cannot disagree about the libc. The release
copies seven of those files into `targets/<triple>/sysroot/` beside the
target's `libkhora_rt.a`; a source build finds them through `rustc --print
sysroot`. The link is `-static-pie`, so the files are the position-independent
set: `rcrt1.o` (which applies the executable's own relocations before `main`),
`crti.o`, `crtn.o`, `crtbeginS.o` and `crtendS.o`. **`crtbeginS.o` and
`crtendS.o` are LLVM compiler-rt's**
`crtbegin.c`/`crtend.c` (their symbols are `__do_init`, `__EH_FRAME_LIST__`,
not libgcc's `frame_dummy`; the `GCC: 9.4.0` in `.comment` names the compiler
Rust built them with), so they are under Apache-2.0 WITH LLVM-exception like
`libunwind.a`, whose license text ships in `licenses/`. The
link needs `crtendS.o`'s zero word ending `.eh_frame`: lld writes one of its
own, GNU ld does not, and a bfd-linked program without it segfaulted inside
its trap report under `KHORA_BACKTRACE=1`. The link also passes
`--eh-frame-hdr`, because gcc's static spec does not and the unwinder finds
`.eh_frame` through the `PT_GNU_EH_FRAME` it produces. The packaged list in
`scripts/package.sh` is checked against the link's by a unit test, because a
source build reads the whole directory and would not notice a missing file.

**Native libraries** (`[build] link`) are looked up by the compiler in
`[build] link-search` and passed to the linker by path, never as `-l`: the
driver's default search path survives `-nostdlib` and found the host's
glibc-built `libz.a` and `libm.a`. Names musl folds into `libc.a` (`m`,
`pthread`, `dl`, `rt`, `util`, ...) are satisfied by it and dropped. Every
runtime archive carries a `khora_rt_built_for_<triple>` symbol, and an archive
built for another target is refused before the link.

**What the runtime needed: nothing in its source.** Every dependency builds
for both musl triples and for `aarch64-unknown-linux-gnu`, including `ring`,
mimalloc, the setjmp shim and corosensei's aarch64 stack switching. What
`cargo build --target` lacked was a C compiler for musl — the `cc` crate asks
for `x86_64-linux-musl-gcc` — so `scripts/build-musl-runtime.sh` supplies
musl's headers (from the matching release tarball, `make install-headers`,
pinned by SHA-256) and clang pointed at them. The headers are build-time only.

**The link** (`toolchain::drive_static_musl`):

    <driver> [--target=<triple> -fuse-ld=<ld.lld>] -static-pie -nostdlib
             -Wl,--eh-frame-hdr rcrt1.o crti.o crtbeginS.o <objects>
             libkhora_rt.a [natives] libunwind.a libc.a crtendS.o crtn.o

`-nostdlib`, so nothing from a glibc host leaks in. `--target` and lld only
when the driver is clang: gcc refuses `--target=`, works for its own
architecture without it, and is refused with a message naming clang for the
other one. lld is required only for the other architecture.

**`--lib` is refused** for a musl target: a shared library carrying its own
static musl into a glibc host process is two C libraries in one process.

**Verified** (x86-64 Linux host): hello world, `examples/khq`, the std-suite
(71/71) and the `fibers`, `tls` and `cancel*` suite modules on both
`KHORA_FIBERS` backends, all as static musl programs; they run in an empty
root holding only `/etc/hosts`. Every `std` function links for both musl
triples. aarch64 musl programs link static from x86-64; running them needs an
arm64 runner.

## `aarch64-unknown-linux-gnu`

A native toolchain rather than a cross target: the `ubuntu-24.04-arm` runner
builds, tests and packages it, the same way `ubuntu-latest` does for x86-64.
Both are Ubuntu 24.04, so one `MIN_GLIBC` (2.39) in `install.sh` holds for
both. Nothing in the compiler or runtime is arm64-specific beyond what macOS
on Apple silicon already exercised: corosensei's aarch64 backend is the same
code, and the platform register (`x18`) is reserved on Darwin and free on
Linux, which only makes Linux the easier case.

## What this document does not decide

The flag's spelling. Whether a target's `khora-rt` is fetched or built. Whether
wasm gets fibers through the stack-switching proposal when it lands, or never.

*(Whether `std` modules that cannot work on a target fail at import or at call
was on this list, and is answered above: they are absent, and the import is
what fails.)*

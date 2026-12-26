//! Locating the pinned LLVM toolchain, and the runtime it links against.
//!
//! The backend does not rely on LLVM being on `PATH`. It resolves everything
//! from the same prefix `llvm-sys` was built against, so the linker and the
//! codegen library can never drift apart.
//!
//! The same problem applies to `khora-rt`: every generated executable links
//! against its static archive, and the archive that gets linked has to be the
//! one built from the source this compiler was built against.
//! [`runtime_archive`] searches for it rather than taking it as an argument,
//! because `compile` has no other place to put it.

use std::path::{Path, PathBuf};

/// The prefix `llvm-sys` was configured with at build time.
///
/// `llvm-sys` reads `LLVM_SYS_221_PREFIX` from the environment in its build
/// script; we capture the same value so runtime tool lookup agrees with it.
pub fn prefix() -> Option<PathBuf> {
    option_env!("LLVM_SYS_221_PREFIX").map(PathBuf::from).or_else(|| {
        std::env::var_os("LLVM_SYS_221_PREFIX").map(PathBuf::from)
    })
}

/// Path to a tool in the toolchain's `bin` directory, e.g. `clang` or
/// `lld-link`. Returns `None` if the toolchain prefix is unknown or the tool
/// is missing.
pub fn tool(name: &str) -> Option<PathBuf> {
    let exe = if cfg!(windows) { format!("{name}.exe") } else { name.to_string() };
    let path = prefix()?.join("bin").join(exe);
    path.is_file().then_some(path)
}

/// The C driver used to link, wherever it is.
///
/// **An installed toolchain has no `LLVM_SYS_221_PREFIX`**, and the linker is
/// the one thing a downloaded `khora` cannot bring with it. Everything else is
/// in the archive — LLVM is linked into the binary, the runtime archive sits
/// beside it, `std` is found the same way — but linking needs the platform's
/// own C runtime and system libraries, and the driver that knows where those
/// live belongs to the platform. `rustup` makes the same trade.
///
/// The pinned prefix comes first, so a build from this tree uses the LLVM it
/// was built against; then `PATH`. On Windows the fallbacks are clang only: a
/// MinGW `gcc` produces a different ABI from the MSVC-targeting objects the
/// backend emits, and linking those fails a long way from its cause.
pub fn linker() -> Option<PathBuf> {
    if let Some(pinned) = tool("clang") {
        return Some(pinned);
    }
    let names: &[&str] =
        if cfg!(windows) { &["clang", "clang-cl"] } else { &["clang", "cc", "gcc"] };
    names.iter().find_map(|name| which(name))
}

/// The first `name` on `PATH`, or `None`.
///
/// Written here rather than taken as a dependency: it is a dozen lines, and a
/// compiler reaching for a crate to look at `PATH` is a crate to audit for the
/// sake of a dozen lines.
fn which(name: &str) -> Option<PathBuf> {
    let exe = if cfg!(windows) { format!("{name}.exe") } else { name.to_string() };
    std::env::var_os("PATH")?
        .to_str()?
        .split(if cfg!(windows) { ';' } else { ':' })
        .filter(|entry| !entry.is_empty())
        .map(|entry| Path::new(entry).join(&exe))
        .find(|path| path.is_file())
}

/// What to say when there is no linker.
///
/// **One command, for the system the reader is on.** "Install a C toolchain"
/// is advice they have to translate, and this is the first thing anybody meets
/// after downloading a compiler. A system this does not know gets the names of
/// the packages rather than a guess at a command.
fn no_linker() -> String {
    let what = "no linker found. Khora compiles to a native object and needs a C driver to link it \
                against the platform's runtime";
    match linker_command() {
        Some(command) if cfg!(windows) => format!(
            "{what}. To install one, run this, and then build from the {WINDOWS_PROMPT}, which has \
             `clang` on its PATH:\n\n    {command}\n\nIf the Build Tools are already installed, add \
             their {WINDOWS_COMPONENT} component in the Visual Studio Installer instead."
        ),
        Some(command) => format!("{what}. To install one:\n\n    {command}"),
        None => format!(
            "{what}: install `clang` or `gcc` from your package manager. Or set LLVM_SYS_221_PREFIX to an \
             LLVM installation, or put `clang` on PATH."
        ),
    }
}

/// The command that installs clang, and what it links against, on Windows.
///
/// **Clang by name, because that is what is probed for.** The workload alone
/// does not install one -- its clang is a separate component -- and MSVC's own
/// `cl.exe` is not a substitute: `link` uses the driver to find the CRT and
/// the system libraries, which `link.exe` does not do for it. The workload is
/// still needed, because those libraries are what it holds.
const WINDOWS_LINKER_COMMAND: &str = "winget install Microsoft.VisualStudio.2022.BuildTools --override \
     \"--passive --wait --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended \
     --add Microsoft.VisualStudio.Component.VC.Llvm.Clang\"";

/// The prompt to build from after [`WINDOWS_LINKER_COMMAND`].
///
/// **Not the Developer PowerShell or Developer Command Prompt**, which set up
/// 32-bit tools unless told otherwise: `LIB` then names the x86 libraries, and
/// clang searches those instead of finding the x64 ones for itself.
const WINDOWS_PROMPT: &str = "x64 Native Tools Command Prompt for VS 2022";

/// What the Visual Studio Installer calls the component that is clang. A
/// machine that has the Build Tools without it is the common case, and there
/// the command finds the package installed and has nothing to do.
const WINDOWS_COMPONENT: &str = "\"C++ Clang Compiler for Windows\"";

/// The command that installs a linker on this system, if this knows it.
fn linker_command() -> Option<String> {
    if cfg!(windows) {
        return Some(WINDOWS_LINKER_COMMAND.to_string());
    }
    if cfg!(target_os = "macos") {
        return Some("xcode-select --install".to_string());
    }
    let os_release = std::fs::read_to_string("/etc/os-release")
        .or_else(|_| std::fs::read_to_string("/usr/lib/os-release"))
        .ok()?;
    linux_linker_command(&os_release, is_root())
}

/// The command that installs a linker on the Linux whose `os-release` this is,
/// or `None` for a distribution this does not know.
///
/// `ID_LIKE` is read as well as `ID`, so a derivative gets its parent's
/// command. `libc6-dev` is named for Debian because its `gcc` only recommends
/// it, and a machine set not to install recommendations -- most container
/// images -- then has no start files to link a glibc program with.
///
/// **No `sudo` for root**, because the images people run as root often have
/// none, and the command would fail on its first word. Alpine's has none
/// either way: a fresh Alpine has no `sudo`.
///
/// `install.sh` prints the same command from its own copy of this table;
/// `a_missing_linker_is_named_last_and_as_the_compiler_names_it` compares them.
pub fn linux_linker_command(os_release: &str, root: bool) -> Option<String> {
    let command = os_release
        .lines()
        .filter_map(|line| line.strip_prefix("ID=").or_else(|| line.strip_prefix("ID_LIKE=")))
        .flat_map(|value| value.trim_matches(['"', '\'']).split_whitespace())
        .find_map(|id| match id {
            "debian" | "ubuntu" => Some("apt install gcc libc6-dev"),
            "fedora" | "rhel" | "centos" => Some("dnf install gcc"),
            "arch" => Some("pacman -S gcc"),
            "suse" | "opensuse" => Some("zypper install gcc"),
            "alpine" => Some("apk add clang lld"),
            _ => None,
        })?;
    let sudo = if root || command.starts_with("apk") { "" } else { "sudo " };
    Some(format!("{sudo}{command}"))
}

/// Whether this process is root's, from who owns its `/proc` entry: the answer
/// without a dependency for one call. Not root where there is no `/proc`.
#[cfg(unix)]
fn is_root() -> bool {
    use std::os::unix::fs::MetadataExt;
    std::fs::metadata("/proc/self").is_ok_and(|me| me.uid() == 0)
}

#[cfg(not(unix))]
fn is_root() -> bool {
    false
}

/// Where a linker writes, and where the result is moved to when it is whole
/// ([`crate::staging`]).
///
/// **Both, because a linker puts a path into what it writes.** A debugger
/// that follows one into a directory that was removed finds nothing.
#[derive(Debug, Clone, Copy)]
pub struct Destination<'a> {
    /// What the linker is told: a file of the same name as `out`.
    pub staged: &'a Path,
    /// Where it will be.
    pub out: &'a Path,
}

/// Links object files into an executable.
///
/// `clang` is used as the driver rather than invoking a linker directly: it
/// already knows how to find the platform's CRT and system libraries, and it
/// is the same driver that will handle the cross-targets in Phase 6.
pub fn link_executable(objects: &[&Path], out: &Path) -> Result<(), String> {
    drive_clang(objects, &[], Destination { staged: out, out }, false, Profile::from_env(), &natives())
}

/// File name of the runtime's static archive, as cargo writes it.
const RUNTIME_ARCHIVE: &str = if cfg!(windows) { "khora_rt.lib" } else { "libkhora_rt.a" };

/// The name every reproducible macOS link writes to before being moved.
///
/// `ld64` puts the output file's name inside the ad-hoc code signature, so the
/// name has to be the same for two links to produce the same bytes. Any fixed
/// string does; this one says why it exists to whoever finds it in a signature.
const RELEASE_IMAGE: &str = "khora-release-image";

/// System libraries `khora-rt` needs, because it carries Rust's `std` with it.
///
/// Not guessed: it is what
/// `cargo rustc -p khora-rt --crate-type staticlib -- --print native-static-libs`
/// reports, which is the only authority on the question. If a future `std`
/// version adds one, that command says so and this list is where it goes.
#[cfg(windows)]
const SYSTEM_LIBS: &[&str] = &[
    // `bcrypt` and `advapi32` arrived with TLS: `rustls` needs the operating
    // system's random number generator, and on Windows that is
    // `BCryptGenRandom` with `SystemFunction036` behind it. Re-derived with the
    // command above rather than guessed, which is the only reason the list is
    // in this order.
    "-lbcrypt",
    "-ladvapi32",
    "-lkernel32",
    "-lntdll",
    "-luserenv",
    "-lws2_32",
    "-ldbghelp",
    // `WakeByAddressSingle`, which Rust 1.100's `std` needs on Windows and
    // which this list lacked: CI on 1.100 failed to link a Khora program on
    // it. Taken from that failure, not from the command above, which has not
    // been run on 1.100. An import library the program does not call into
    // adds nothing to it, so this is safe on the 1.99 the build is pinned to.
    "-lsynchronization",
];
#[cfg(target_os = "linux")]
const SYSTEM_LIBS: &[&str] = &["-lgcc_s", "-lutil", "-lrt", "-lpthread", "-lm", "-ldl", "-lc"];
#[cfg(target_os = "macos")]
const SYSTEM_LIBS: &[&str] = &[
    // The two frameworks are TLS, the same way `bcrypt` is on Windows:
    // `rustls` reaches the system trust store through `security-framework`,
    // which is Apple's `Security`, which is built on `CoreFoundation`.
    //
    // This list was a placeholder -- `-lSystem -lc -lm` -- until CI ran the
    // backend on a Mac for the first time and every generated program failed
    // to link with a page of undefined `_$s...CFError...` symbols. Nothing had
    // ever exercised it.
    "-lobjc",
    "-liconv",
    "-framework",
    "CoreFoundation",
    "-framework",
    "Security",
    "-lSystem",
    "-lc",
    "-lm",
];
#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
const SYSTEM_LIBS: &[&str] = &["-lSystem", "-lc", "-lm"];

/// A cargo target directory a test harness has computed, searched for the
/// runtime archive after the probes beside the running executable.
static TEST_TARGET_DIR: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

/// Tells [`runtime_archive`] which cargo target directory this test run built
/// into. For the compiler's own tests; set once per process, later calls are
/// ignored.
///
/// **What it prevents: every in-process compile in a test failing to find the
/// runtime when cargo keeps a separate build directory.** The probes below
/// look beside `current_exe()`, and a test binary is there only when build
/// output and artifacts share one directory. With `build.build-dir` (and Rust
/// 1.100's default layout) the test binary is in the build directory and
/// `libkhora_rt.a` in the target directory, so four of six tests failed with
/// "the Khora runtime archive was not found" wherever `CARGO_TARGET_DIR` also
/// moved the target directory off the workspace's `target/`, as CI caches do.
/// A test cannot set `KHORA_RT_LIB`
/// instead: the environment is process-wide, and setting it while other test
/// threads read it is a data race.
///
/// There is no environment variable for it, so no user can set it.
#[doc(hidden)]
pub fn set_test_target_dir(dir: PathBuf) {
    let _ = TEST_TARGET_DIR.set(dir);
}

/// The runtime archive generated executables link against.
///
/// Searched rather than configured, in this order:
///
/// 1. `KHORA_RT_LIB`, for a packaged toolchain or an unusual layout.
/// 2. Beside the running executable, and one directory up — which covers both
///    an installed `khora` and a `cargo test` binary in `target/*/deps`.
/// 3. This crate's source tree, for a workspace build driven from elsewhere.
///
/// A test run's target directory ([`set_test_target_dir`]) is searched with
/// the probes in 2, for the host archive and for a cross one.
///
/// Returns `None` if nothing plausible is on disk, so the caller can say which
/// command produces it rather than failing inside the linker.
pub fn runtime_archive() -> Option<PathBuf> {
    if let Some(explicit) = std::env::var_os("KHORA_RT_LIB") {
        let path = PathBuf::from(explicit);
        if path.is_file() {
            return Some(path);
        }
    }

    let mut candidates: Vec<PathBuf> = Vec::new();
    let triple = khora_db::code_triple();

    // **A cross build's archive is looked for first, before anything sitting
    // next to the compiler.** The probes below find the *host* archive — it is
    // beside the `khora` binary, which is the common case and the right answer
    // when building for this machine. For another target it is the wrong file
    // with the right name, and `wasm-ld` says so a thousand times over:
    // "archive member is neither Wasm object file nor LLVM bitcode", once per
    // member. Worse, with `--allow-undefined` it had said nothing at all and
    // turned every runtime symbol into a host import.
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let test_target = TEST_TARGET_DIR.get();
    if let Some(triple) = &triple {
        candidates.extend(cross_archive_candidates(triple));
        if let Some(target) = test_target {
            for profile in ["debug", "release"] {
                candidates.push(target.join(triple).join(profile).join(cross_archive()));
            }
        }
        if let Some(workspace) = manifest_dir.parent().and_then(|c| c.parent()) {
            for profile in ["debug", "release"] {
                candidates.push(
                    workspace.join("target").join(triple).join(profile).join(cross_archive()),
                );
            }
        }
        // **A musl build never falls back to the host's archive.** The host's
        // is built against glibc, and linked statically against musl's `libc.a`
        // it either fails on a glibc-only symbol or, worse, links -- a program
        // carrying two C libraries' assumptions about one process. "Not found,
        // build it with this" is the better message by a distance.
        if is_musl(triple) && host_musl_triple().as_deref() != Some(triple.as_str()) {
            return candidates.into_iter().find(|p| p.is_file());
        }
    }
    // **A musl host's own build looks where a packaged toolchain keeps the
    // static runtime first**, `targets/<triple>/`, because that is where the
    // C library the static link needs sits beside it. A build from source has
    // no `targets/`, and its host archive is a musl one, so the probes below
    // are right for it.
    if triple.is_none() {
        if let Some(host) = host_musl_triple() {
            candidates.extend(cross_archive_candidates(&host));
        }
    }

    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join(RUNTIME_ARCHIVE));
            if let Some(parent) = dir.parent() {
                candidates.push(parent.join(RUNTIME_ARCHIVE));
            }
        }
    }
    if let Some(target) = test_target {
        let profile = if cfg!(debug_assertions) { "debug" } else { "release" };
        candidates.push(target.join(profile).join(RUNTIME_ARCHIVE));
    }

    // `CARGO_MANIFEST_DIR` is baked in at build time, so this only helps a
    // compiler that is still sitting in the tree it was built from — which is
    // exactly the case where the first two probes can miss.
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    if let Some(workspace) = manifest.parent().and_then(|c| c.parent()) {
        for profile in ["debug", "release"] {
            candidates.push(workspace.join("target").join(profile).join(RUNTIME_ARCHIVE));
        }
    }

    candidates.into_iter().find(|p| p.is_file())
}

/// What cargo calls the archive when it builds for another target.
///
/// Not [`RUNTIME_ARCHIVE`], which is named for the *host*: cargo uses the
/// target's own convention, so a wasm or Linux cross build produces
/// `libkhora_rt.a` even when the compiler doing the building runs on Windows.
fn cross_archive() -> &'static str {
    match khora_db::code_triple() {
        Some(triple) if triple.contains("windows") => "khora_rt.lib",
        _ => "libkhora_rt.a",
    }
}

/// Whether `triple` names a musl target, which links statically.
pub fn is_musl(triple: &str) -> bool {
    triple.ends_with("-musl")
}

/// The musl triple this compiler runs on, when it is a musl build.
///
/// **A compiler running on Alpine builds a static executable by default.**
/// Without this a build with no `--target` took the glibc path: the driver's
/// own start files and `-lgcc_s`. On an Alpine with `clang` and `lld` that
/// failed on `crtbeginS.o` and `-lgcc_s`, which only gcc supplies; with gcc
/// it linked a program needing `libgcc_s.so.1`, which a plain `alpine` image
/// does not have. The static link needs nothing from the machine but a
/// linker, so it is the one that works on every Alpine.
///
/// `None` on every other host, whose builds are unchanged.
pub fn host_musl_triple() -> Option<String> {
    cfg!(all(target_os = "linux", target_env = "musl"))
        .then(|| format!("{}-unknown-linux-musl", std::env::consts::ARCH))
}

/// Whether this machine's own C library is musl, which is what a shared
/// library from a musl toolchain is linked against and loaded by.
///
/// What this prevents: the musl toolchain on a glibc machine -- which it runs
/// on, statically -- building a `--lib` that links the runtime, compiled
/// against musl's structure layouts and symbols, to glibc's `libc.so.6`. The
/// link succeeds and the library is wrong. musl's loader alone is not the
/// test: Debian's `musl` package installs one beside glibc, and `cc` there
/// still links glibc. So glibc's `libc.so.6` must be absent as well.
fn host_libc_is_musl() -> bool {
    let arch = std::env::consts::ARCH;
    let glibc = [
        format!("/lib/{arch}-linux-gnu/libc.so.6"),
        format!("/usr/lib/{arch}-linux-gnu/libc.so.6"),
        "/lib64/libc.so.6".to_string(),
        "/usr/lib64/libc.so.6".to_string(),
        "/lib/libc.so.6".to_string(),
        "/usr/lib/libc.so.6".to_string(),
    ];
    Path::new(&format!("/lib/ld-musl-{arch}.so.1")).exists() && !glibc.iter().any(|p| Path::new(p).exists())
}

/// The triple a link is for when it is a static musl link: the one
/// `KHORA_TARGET` names, or a musl host's own when it names none.
fn musl_link_triple() -> Option<String> {
    match khora_db::code_triple() {
        Some(named) => is_musl(&named).then_some(named),
        None => host_musl_triple(),
    }
}

/// Where a target's runtime archive can be, relative to the running compiler.
///
/// Two layouts, both found without configuration:
///
/// - **A packaged toolchain** carries other targets' runtimes in
///   `targets/<triple>/` beside `bin/`, so `khora` at `<prefix>/bin/khora`
///   looks in `<prefix>/targets/<triple>/`.
/// - **A cargo build** puts `cargo build -p khora-rt --target <triple>` in
///   `<target-dir>/<triple>/<profile>/`, and the compiler (or a test binary in
///   `deps/`) is under `<target-dir>/<profile>/`. The workspace probe in
///   [`runtime_archive`] covers only `<workspace>/target`, so a build with
///   `CARGO_TARGET_DIR` set elsewhere -- every CI cache, and every agent
///   worktree -- built the archive and then could not find it.
fn cross_archive_candidates(triple: &str) -> Vec<PathBuf> {
    let Ok(exe) = std::env::current_exe() else { return Vec::new() };
    let mut candidates = Vec::new();
    for dir in exe.ancestors().skip(1).take(3) {
        candidates.push(dir.join("targets").join(triple).join(cross_archive()));
        for profile in ["debug", "release"] {
            candidates.push(dir.join(triple).join(profile).join(cross_archive()));
        }
    }
    candidates
}

/// The files a static musl executable is linked from, besides its own objects
/// and the runtime archive.
///
/// They are Rust's: `rustup target add <triple>` installs musl's `libc.a`,
/// its start files, and LLVM's `libunwind.a` in
/// `lib/rustlib/<triple>/lib/self-contained/`, and that is the C library the
/// runtime archive was built against. Taking them from there means the two
/// cannot disagree about the libc.
///
/// **And `crtbeginS.o` and `crtendS.o`** from the same directory, which are
/// LLVM compiler-rt's `crtbegin.c`/`crtend.c` (Apache-2.0 WITH LLVM-exception,
/// like `libunwind.a`; Rust compiles them with a gcc, which is all the
/// `GCC: 9.4.0` in their `.comment` says). `crtendS.o` holds
/// the zero word that ends `.eh_frame`. lld writes one of its own and GNU ld
/// does not, so without it a static program linked by bfd segfaults inside
/// its own trap report when `KHORA_BACKTRACE=1` walks the frames. Rust links
/// the same pair for the same target.
///
/// **The position-independent set: `rcrt1.o`, `crtbeginS.o`, `crtendS.o`**,
/// because the link is `-static-pie`. A static executable at a fixed address
/// gave every musl program -- and every default build on Alpine -- an image
/// that ASLR cannot move, where the glibc build has always been a PIE.
/// `rcrt1.o` relocates the image itself before `main`, so there is still no
/// loader and no shared library; what it costs is that relocation at start,
/// a few hundred microseconds at most for the runtime's relocation table.
const MUSL_START: &[&str] = &["rcrt1.o", "crti.o", "crtbeginS.o"];
/// What closes a static musl link, in this order: the unwinder and the C
/// library after everything that calls them, then the end files.
const MUSL_END: &[&str] = &["libunwind.a", "libc.a", "crtendS.o", "crtn.o"];

/// Where the musl start files and C library are for `triple`.
///
/// **Beside the runtime archive first**, as `sysroot/`, which is how a
/// packaged toolchain carries them: one directory per target holding both, so
/// the libc that ships is the one the runtime it ships beside was built
/// against. Then the Rust toolchain's own, for a build from source.
fn musl_sysroot(triple: &str, runtime: &Path) -> Result<PathBuf, String> {
    let complete = |dir: &Path| MUSL_START.iter().chain(MUSL_END).all(|f| dir.join(f).is_file());
    if let Some(beside) = runtime.parent().map(|dir| dir.join("sysroot")) {
        if complete(&beside) {
            return Ok(beside);
        }
    }
    let rustc = std::process::Command::new("rustc").args(["--print", "sysroot"]).output();
    if let Ok(out) = rustc {
        let root = String::from_utf8_lossy(&out.stdout).trim().to_string();
        let dir =
            Path::new(&root).join("lib").join("rustlib").join(triple).join("lib").join("self-contained");
        if out.status.success() && complete(&dir) {
            return Ok(dir);
        }
    }
    Err(format!(
        "no musl C library was found for `{triple}`. A packaged toolchain carries one beside the \
         target's runtime archive, in `sysroot/`; from a source build, run `rustup target add \
         {triple}`, which installs musl's `libc.a` and start files with the Rust toolchain."
    ))
}

/// Runtime symbols a shared library publishes alongside its own exports.
///
/// **A library's control surface comes from the archive rather than from
/// generated code.** Khora functions get `dllexport` where they are built;
/// these are Rust, in a static archive, and nothing in the emitted module
/// refers to them — so on Windows they are absent from the export table and on
/// ELF the archive member holding them is never pulled in. Naming them
/// *explicitly* rather than exporting everything keeps the rest of the runtime,
/// and the Rust standard library it carries, out of the published surface.
///
/// The first three are the contract (`docs/design/c-export.md` §8). The
/// counters are diagnostic — allocation behavior is not part of the language's
/// promise — and are here because a host just told a trap was contained is
/// entitled to check that the memory came back.
///
/// **`khora_enable_counters` comes with them because counting is off until
/// something asks.** A program gets the call emitted into its `main` when it
/// declares a counter; a library has no `main`, so a host that wants a number
/// asks for one first and gets `-1` if it forgets. That is the honest failure:
/// zero is what a leak check hopes to see, and answering it without having
/// counted would be a lie a host could not detect.
const LIBRARY_CONTROL: &[&str] = &[
    "khora_set_trap_policy",
    "khora_trapped",
    "khora_clear_trap",
    "khora_enable_counters",
    "khora_live_count",
    "khora_alloc_count",
];

/// How much a build optimizes, and what it therefore keeps.
///
/// **Two, and no more, on purpose.** A profile is a *name for a set of
/// answers*, and its value is that a person can say which set they want
/// without knowing what is in it. Three is where that stops being true — the
/// third is always "release but with something", and the something is better
/// asked for directly. `docs/design/profiles.md`.
///
/// Here rather than beside the code generator for the reason
/// [`Profile::debug_info`] gives: the linker driver in this module needs the
/// answer in a build with no LLVM in it at all.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Profile {
    /// Unoptimized, with debug information. What a language being brought up
    /// should do when nobody said otherwise: the crash you are about to have
    /// is readable.
    #[default]
    Debug,
    /// Optimized, without debug information, and bit-for-bit reproducible.
    Release,
}

impl Profile {
    /// The profile `KHORA_PROFILE` names, or [`Profile::Debug`].
    ///
    /// An environment variable as well as `--release` because `khora test` and
    /// `khora bench` have profiles too, and a flag on every subcommand is
    /// three ways to say one thing. Anything unrecognized is the default
    /// rather than an error: this is read deep inside a build, where there is
    /// no channel to complain on, and a typo that silently optimized would be
    /// worse than one that silently did not.
    pub fn from_env() -> Profile {
        match std::env::var("KHORA_PROFILE").as_deref() {
            Ok("release") => Profile::Release,
            _ => Profile::Debug,
        }
    }

    /// What the profile is called, for a message.
    pub fn name(self) -> &'static str {
        match self {
            Profile::Debug => "debug",
            Profile::Release => "release",
        }
    }

    /// Whether this build emits debug information.
    ///
    /// The profile decides, and `KHORA_DEBUG` overrides — in both directions,
    /// which is the point. A release build with debug information is what
    /// profiling wants, and a debug build without one is how 12.9 measured
    /// reproducibility before there was a profile to ask for.
    ///
    /// **Here rather than in `debug`, which is where it belongs and cannot
    /// live.** That module is behind the `llvm` feature because it names
    /// inkwell types; this is an environment variable, and the linker driver
    /// below needs it in a build that has no LLVM at all. Defining it there
    /// made `cargo build` fail for anyone working on the front end, which is
    /// the one thing the feature exists to prevent.
    pub fn debug_info(self) -> bool {
        match std::env::var("KHORA_DEBUG").as_deref() {
            Ok("0") | Ok("off") | Ok("false") => false,
            Ok("1") | Ok("on") | Ok("true") => true,
            _ => self == Profile::Debug,
        }
    }

    /// The LLVM pass pipeline to run over the module, if any.
    ///
    /// `None` in debug, and that is what a debug build has always done —
    /// nothing but instruction selection. `default<O2>` in release rather than
    /// `O3`: the difference between them is mostly loop unrolling and
    /// vectorization, which costs compile time and code size for programs that
    /// are not numerical kernels, and there is no measurement here that says
    /// Khora's output is. `O3` is a change to make with a benchmark in hand.
    pub fn pipeline(self) -> Option<&'static str> {
        match self {
            Profile::Debug => None,
            Profile::Release => Some("default<O2>"),
        }
    }
}

/// Whether a build emits debug information, for the profile the environment
/// names.
///
/// The linker driver's view: it has no profile to hand and reads the same
/// answer the code generator did.
pub fn debug_info_wanted() -> bool {
    Profile::from_env().debug_info()
}

/// Native libraries the root package asked to link against.
///
/// **Only the root package's request is honored.** A dependency may ship an
/// archive and declare `extern fn` against it, but it cannot add a flag to the
/// link line: a transitive package quietly linking a native library into a
/// program is a supply-chain hole with no signal at the place that would have
/// to consent. The package does the work and documents one line for the program
/// to add, so every native library a build links is readable from its own
/// manifest.
#[derive(Debug, Default, Clone)]
pub struct Natives {
    /// Library names as the linker spells them: `pq` becomes `-lpq`.
    pub link: Vec<String>,
    /// Absolute directories to search, already resolved against the manifest.
    pub search: Vec<PathBuf>,
}

impl Natives {
    /// Whether anything was asked for.
    pub fn is_empty(&self) -> bool {
        self.link.is_empty() && self.search.is_empty()
    }
}

/// The native libraries this build may link, set once by whoever read the
/// manifest.
///
/// **A global rather than a parameter, for the same reason [`Profile`] reads
/// the environment.** The link happens at the bottom of several public entry
/// points -- `compile`, `compile_with`, `compile_library`, and the library form
/// -- and threading one more argument through all of them to reach a single
/// call site would widen four signatures for one consumer. What matters is that
/// the value is decided *once*, by the CLI, which is the only layer that has a
/// manifest and an error channel to complain on.
static NATIVES: std::sync::OnceLock<Natives> = std::sync::OnceLock::new();

/// Records what the root manifest asked to link. Later calls are ignored.
pub fn set_natives(natives: Natives) {
    let _ = NATIVES.set(natives);
}

/// What was recorded, or nothing.
fn natives() -> Natives {
    NATIVES.get().cloned().unwrap_or_default()
}

/// Links objects with the Khora runtime into an executable.
///
/// What [`crate::compile`] finishes with. The runtime archive goes *after* the
/// objects and the system libraries after that: a static link resolves left to
/// right, so an archive listed before its user contributes nothing.
pub fn link_with_runtime(
    objects: &[&Path],
    to: Destination<'_>,
    library: bool,
    exports: &[String],
    profile: Profile,
) -> Result<(), String> {
    let natives = natives();
    let wasm = khora_db::code_triple().is_some_and(|t| t.contains("wasm"));
    let runtime = runtime_archive().ok_or_else(|| {
        let (archive, how) = match khora_db::code_triple() {
            Some(triple) if is_musl(&triple) => (
                cross_archive().to_string(),
                format!("sh scripts/build-musl-runtime.sh {triple}"),
            ),
            Some(triple) => (
                cross_archive().to_string(),
                format!("cargo build -p khora-rt --target {triple}"),
            ),
            None => (RUNTIME_ARCHIVE.to_string(), "cargo build -p khora-rt".to_string()),
        };
        format!(
            "the Khora runtime archive ({archive}) was not found for this target. Build it \
             with `{how}`, or point KHORA_RT_LIB at it."
        )
    })?;
    check_archive_target(&runtime)?;
    if wasm {
        if !natives.is_empty() {
            return Err("linking a native library is not supported for wasm: the module's \
                        imports are resolved by the host, so a `-l` flag has nothing to \
                        resolve against. Remove `build.link` for this target."
                .to_string());
        }
        return drive_wasm_ld(objects, runtime.as_path(), to.staged, exports);
    }
    // **A shared library on a musl host stays dynamic**, against the machine's
    // own musl: a static one would carry a second copy of `libc.a` into the
    // process loading it, which already has the machine's. Only a library for
    // a musl triple named with `--target` is refused, because then there is no
    // machine C library to link against.
    let explicit = khora_db::code_triple().is_some();
    if let Some(triple) = musl_link_triple().filter(|_| explicit || !library) {
        if library {
            return Err(format!(
                "`{triple}` builds a static executable, and a shared library cannot be one: \
                 the library would carry its own copy of musl's `libc.a` into a host process \
                 that already has a C library. Build the library for `{}` instead.",
                triple.replace("-musl", "-gnu")
            ));
        }
        let sysroot = musl_sysroot(&triple, &runtime)?;
        return drive_static_musl(&triple, objects, &runtime, &sysroot, to.staged, profile, &natives);
    }
    // **A shared library from the musl toolchain needs a musl machine.** The
    // toolchain runs on any Linux, since it is static, and on a glibc one a
    // `--lib` linked: the musl runtime against `libc.so.6`, which loads and is
    // wrong. See `host_libc_is_musl`.
    if library && host_musl_triple().is_some() && !host_libc_is_musl() {
        return Err("this is the musl toolchain, and this machine's C library is not musl: \
                    a shared library from it would hold a runtime built for musl linked \
                    against another C library. Build libraries with the toolchain for \
                    this machine's C library, or on a musl system such as Alpine."
            .to_string());
    }
    // **A shared library on a musl host is a dynamic link against the machine's
    // own C runtime**, which on Alpine is gcc's start files and `libgcc_s` and
    // the `ld` they come with -- `build-base`. With only `clang` and `lld`, the
    // packages a static build needs, clang failed with `posix_spawn failed: No
    // such file or directory`, naming neither the program nor the package.
    if library && host_musl_triple().is_some() && which("ld").is_none() {
        return Err("building a shared library here needs the system linker `ld` and gcc's \
                    start files, which a static build does not: on Alpine, \
                    `apk add build-base`."
            .to_string());
    }
    drive_clang(objects, &[runtime.as_path()], to, library, profile, &natives)
}

/// Links a static executable against musl, naming every input.
///
/// **`-nostdlib`, so that nothing comes from the machine.** Without it the
/// driver adds the host's start files and `-lc`, which on a glibc host are
/// glibc's: the link succeeds, and the result is a static executable carrying
/// glibc's `crt1.o` on top of musl's `libc.a`. Every file here is named, in
/// the order a static link needs -- start files, the program, the runtime,
/// what the program asked to link, the unwinder and the C library after all of
/// their callers, end files.
///
/// **`ld.lld` when there is one**, and it is required for another
/// architecture: the host's `ld` reads only its own machine's objects, and
/// said `file in wrong format` about an aarch64 one. For the host's own
/// architecture the default linker works too, so its absence is not an error
/// there.
///
/// **What it costs:** the whole of musl and Rust's standard library are in
/// every executable -- a debug hello world is tens of megabytes, almost all of
/// it debug information that `--release` drops. And musl's `malloc` is not in
/// play, because the runtime brings mimalloc, so the throughput gap between
/// glibc and musl allocators that `khora-rt`'s manifest records does not apply.
fn drive_static_musl(
    triple: &str,
    objects: &[&Path],
    runtime: &Path,
    sysroot: &Path,
    out: &Path,
    profile: Profile,
    natives: &Natives,
) -> Result<(), String> {
    let clang = linker().ok_or_else(no_linker)?;
    let lld = tool("ld.lld").or_else(|| which("ld.lld"));
    // **A driver is not a linker.** Alpine's `clang` package brings no linker
    // at all, and the link then failed with clang's `posix_spawn failed: No
    // such file or directory`, which names neither the missing program nor
    // the package that has it.
    if lld.is_none() && which("ld").is_none() {
        let install = match linker_command() {
            Some(command) => format!("to install one, run `{command}`"),
            None => "install `lld` from your package manager".to_string(),
        };
        return Err(format!(
            "linking for `{triple}` needs a linker, and neither `ld.lld` nor `ld` is on PATH. \
             {} is a C driver, which runs a linker rather than being one: {install}.",
            clang.display()
        ));
    }
    let mut cmd = std::process::Command::new(&clang);
    cmd.args(static_musl_flags(triple, &clang, lld.as_deref(), std::env::consts::ARCH)?);
    cmd.args(MUSL_START.iter().map(|f| sysroot.join(f)));
    cmd.args(objects).arg(runtime);
    cmd.args(musl_natives(triple, natives)?);
    cmd.args(MUSL_END.iter().map(|f| sysroot.join(f)));
    if profile.debug_info() {
        cmd.arg("-g");
    }
    cmd.arg("-o").arg(out);

    let output = cmd.output().map_err(|e| format!("running {}: {e}", clang.display()))?;
    if !output.status.success() {
        return Err(format!(
            "static link for `{triple}` failed ({}):\n{}",
            output.status,
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    Ok(())
}

/// The type of one value crossing into or out of a plugin, as wasm names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WasmType {
    /// A 32-bit integer: on wasm32, an offset into the plugin's memory.
    I32,
    /// A 64-bit integer: a Khora `Int`.
    I64,
}

/// One function a plugin host provides.
#[derive(Debug, Clone, Copy)]
pub struct HostImport {
    /// The import's name in the `env` module.
    pub name: &'static str,
    /// Its parameters.
    pub params: &'static [WasmType],
    /// What it returns, if anything.
    pub result: Option<WasmType>,
}

/// The functions a plugin host provides, and the only imports a plugin may
/// have: `env.<name>` with exactly this signature.
///
/// **What this prevents: a plugin that imports whatever it likes.** The link
/// may leave these, and only these, undefined (`drive_wasm_ld`), and a host
/// refuses at instantiation any import that is not on this list or whose
/// signature differs (`packages/plugin-host`). Each is a capability operation
/// with the host's grant check behind it. A plugin can ask for less -- it is
/// linked only against what it calls -- and cannot ask for more.
///
/// **Internal to the toolchain, `std/*_plugin.kh` and the host.** A plugin's
/// author writes `FsRead` and `Env`, never these, so that changing the
/// transport later (to a WIT component world) changes no plugin's source.
///
/// Negative answers: `-1` not found or not set, `-2` failed, `-3` not granted.
/// Each pointer is an offset into the plugin's own memory, which the host
/// bounds-checks with its length before reading or writing.
pub const PLUGIN_WORLD: &[HostImport] = &[
    // (text, length, stream): stream 1 is standard output, 2 standard error.
    HostImport {
        name: "khora_host_print",
        params: &[WasmType::I32, WasmType::I32, WasmType::I32],
        result: None,
    },
    // (path, length) -> size of the file.
    HostImport {
        name: "khora_host_fs_size",
        params: &[WasmType::I32, WasmType::I64],
        result: Some(WasmType::I64),
    },
    // (path, length, into, capacity) -> bytes the file holds; at most
    // `capacity` of them written at `into`.
    HostImport {
        name: "khora_host_fs_read",
        params: &[WasmType::I32, WasmType::I64, WasmType::I32, WasmType::I64],
        result: Some(WasmType::I64),
    },
    // (name, length, into, capacity) -> the value's length; at most
    // `capacity` bytes of it written at `into`.
    HostImport {
        name: "khora_host_env",
        params: &[WasmType::I32, WasmType::I64, WasmType::I32, WasmType::I64],
        result: Some(WasmType::I64),
    },
];

/// Which `wasm-ld` links a WebAssembly module: the LLVM prefix's, else the
/// first on `PATH`. Takes both lookups' answers, so a test can give it a
/// prefix that lacks the tool without moving one on disk.
///
/// **What it prevents: a released toolchain that cannot build for wasm on a
/// machine that has `wasm-ld`.** The prefix is the one `khora` was *built*
/// against, recorded at build time; on any other machine it is a path that
/// does not exist, so a lookup that stopped there refused every wasm build
/// from a downloaded `khora`, whatever the user had installed. [`linker`]
/// makes the same fallback for `clang`, for the same reason.
///
/// The refusal names both places, because "set LLVM_SYS_221_PREFIX" is
/// advice only somebody building the compiler can take.
///
/// **A `wasm-ld` from `PATH` must be LLVM [`LLVM_MAJOR`]'s.** The prefix's is
/// the one the compiler was built with; a `PATH` one is whatever the machine
/// has, and nothing else checked it: a stand-in that said "LLVM 14" and wrote
/// `NOTWASM` was taken, and the build reported a library. `version` reads its
/// `--version` (`LLD 22.1.8 (...)`); a major that is not ours, or no answer,
/// is refused naming both versions. Not applied to the prefix's own, which
/// is the build's by construction.
fn wasm_linker(
    in_prefix: Option<PathBuf>,
    on_path: Option<PathBuf>,
    prefix: Option<&Path>,
    version: impl Fn(&Path) -> Option<String>,
) -> Result<PathBuf, String> {
    if let Some(pinned) = in_prefix {
        return Ok(pinned);
    }
    let Some(found) = on_path else {
        let first = match prefix {
            Some(prefix) => format!("in {}", prefix.join("bin").display()),
            None => "in an LLVM prefix (this `khora` was built without one)".to_string(),
        };
        return Err(format!(
            "wasm-ld not found {first} or on PATH; install LLVM's `lld`, which provides \
             `wasm-ld`, and put it on PATH"
        ));
    };
    let said = version(&found);
    match said.as_deref().and_then(lld_major) {
        Some(major) if major == LLVM_MAJOR => Ok(found),
        Some(major) => Err(format!(
            "{} is LLVM {major}'s wasm-ld, and this khora was built with LLVM {LLVM_MAJOR}; \
             install LLVM {LLVM_MAJOR}'s `lld` and put its wasm-ld first on PATH",
            found.display()
        )),
        None => Err(format!(
            "{} did not say which LLVM it is (`--version` gave {}); this khora needs \
             LLVM {LLVM_MAJOR}'s wasm-ld",
            found.display(),
            said.map_or_else(|| "nothing".to_string(), |s| format!("{:?}", s.trim())),
        )),
    }
}

/// The LLVM major version this compiler was built against: the `llvm22-1`
/// feature of `inkwell`, and the `221` in `LLVM_SYS_221_PREFIX`.
const LLVM_MAJOR: u32 = 22;

/// The major version in `wasm-ld --version`'s first line, `LLD 22.1.8 (...)`.
/// Some builds prefix a vendor (`Homebrew LLD 22.1.8`, `Ubuntu LLD 22.1.8`),
/// so this takes the number after the word `LLD`.
fn lld_major(said: &str) -> Option<u32> {
    let line = said.lines().next()?;
    let mut words = line.split_whitespace();
    words.find(|word| *word == "LLD")?;
    words.next()?.split('.').next()?.parse().ok()
}

/// What `wasm-ld --version` printed, or `None` if it would not run.
fn tool_version(tool: &Path) -> Option<String> {
    let out = std::process::Command::new(tool).arg("--version").output().ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Links a WebAssembly module with `wasm-ld`.
///
/// **Not through `clang`**, which drives the *host* linker: `lld-link` reads a
/// perfectly good wasm object and says "unknown file type", which is true and
/// unhelpful. `wasm-ld` ships in the same LLVM toolchain the rest of this uses.
///
/// A wasm module needs no sysroot, which is why this target is reachable while
/// `aarch64-unknown-linux-gnu` is not: there is no libc to find and no CRT to
/// link, so the runtime archive and the emitted object are the whole input.
///
/// **Exports are named one at a time rather than with `--export-dynamic`.**
/// Exporting everything published 1,255 symbols from a three-function library
/// and defeated `wasm-ld`'s own dead-code elimination, which matters on a
/// platform with a size limit — `docs/design/targets.md` §"Which wasm, though"
/// puts Cloudflare Workers first, and a Worker is measured in megabytes.
fn drive_wasm_ld(
    objects: &[&Path],
    runtime: &Path,
    out: &Path,
    exports: &[String],
) -> Result<(), String> {
    let linker = wasm_linker(tool("wasm-ld"), which("wasm-ld"), prefix().as_deref(), tool_version)?;

    let mut cmd = std::process::Command::new(&linker);
    // No `_start`: a Khora library is called through its exports, and a wasm
    // module with an entry point the host never calls is a module that fails
    // to instantiate for want of one.
    cmd.arg("--no-entry");
    for symbol in exports.iter().map(String::as_str).chain(LIBRARY_CONTROL.iter().copied()) {
        cmd.arg(format!("--export={symbol}"));
    }
    // **No `--allow-undefined`, and that was a real bug rather than a
    // preference.** It reads like "let the host supply what is missing", and
    // what it actually does is stop resolving: `khora_overflow`,
    // `khora_contain_enabled` and `khora_export_call` are all *defined in the
    // archive on the command line*, and every one of them came out as an
    // `env.` import the embedder would have had to provide. The module linked,
    // validated, exported exactly the right two names, and would have failed
    // to instantiate on a Worker for want of four functions it already had.
    //
    // A link error naming a missing symbol is the better failure by a wide
    // margin. When a Worker genuinely needs a host import — entropy, a clock —
    // it will be declared, and declared imports do not need this flag.
    //
    // **`--fatal-warnings`, because the warning that mattered was a trap.** A
    // call whose signature differs from the definition's is only a warning to
    // `wasm-ld`, which then links the call to a stub whose body is
    // `unreachable`; and the warning was never shown, because this prints the
    // linker's output only when it fails. A runtime function taking a `usize`
    // where generated code passes an `i64` made every `print` in a wasm module
    // a trap that way. With the flag it is a link error naming the function.
    cmd.arg("--fatal-warnings");
    // **The plugin world, and nothing else, may be left for the host** -- on
    // the plugin target only. `--allow-undefined-file` names the symbols a
    // link may leave undefined, each becoming an `env.` import; every other
    // undefined symbol is still the link error described above, so a
    // plugin's own `extern fn open` fails here rather than becoming an import
    // a careless host might satisfy. A Worker build passes nothing, and so
    // imports nothing.
    if khora_db::is_plugin_target() {
        let mut world = out.as_os_str().to_os_string();
        world.push(".world");
        let world = PathBuf::from(world);
        let names: Vec<&str> = PLUGIN_WORLD.iter().map(|import| import.name).collect();
        std::fs::write(&world, names.join("\n"))
            .map_err(|e| format!("writing {}: {e}", world.display()))?;
        cmd.arg(format!("--allow-undefined-file={}", world.display()));
    }
    cmd.args(objects).arg(runtime).arg("-o").arg(out);

    let output = cmd.output().map_err(|e| format!("running {}: {e}", linker.display()))?;
    if !output.status.success() {
        return Err(format!(
            "wasm-ld failed ({}):\n{}",
            output.status,
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    Ok(())
}

fn drive_clang(
    objects: &[&Path],
    archives: &[&Path],
    to: Destination<'_>,
    library: bool,
    profile: Profile,
    natives: &Natives,
) -> Result<(), String> {
    let clang = linker().ok_or_else(no_linker)?;
    // See the end of this function: the link that needs a fixed output name
    // runs in the output's directory, where a relative path means another file.
    let fixed_name = cfg!(target_os = "macos") && !profile.debug_info();
    let given = |path: &Path| {
        let whole = if fixed_name { std::path::absolute(path).ok() } else { None };
        whole.unwrap_or_else(|| path.to_path_buf())
    };

    let mut cmd = std::process::Command::new(given(&clang));
    // A shared library rather than an executable: no entry point, and the
    // exported symbols are the whole interface. `docs/design/c-export.md`.
    if library {
        cmd.arg("-shared");
        for symbol in LIBRARY_CONTROL {
            if cfg!(windows) {
                // Publishes it *and* pulls the archive member in, which are
                // two problems with one flag.
                cmd.arg(format!("-Wl,/EXPORT:{symbol}"));
            } else {
                // `-u` forces the member to be linked; a shared object's
                // symbols are visible by default once it is.
                //
                // **Spelled the way the object file spells it, which is not
                // the same on both.** Mach-O prefixes every C symbol with an
                // underscore, and `-u` takes the name as it appears in the
                // object -- so `-u khora_alloc_count` asks a macOS linker for
                // a symbol nothing defines, and all six of these came back as
                // `Undefined symbols for architecture arm64 ... referenced
                // from: <initial-undefines>`. That phrasing is the tell: an
                // initial undefine is one *this flag* asked for, not one the
                // program referenced.
                //
                // ELF carries no such prefix, so Linux was always right and
                // only macOS was ever wrong -- which is why nothing found it
                // until the three-platform matrix ran again.
                let named = if cfg!(target_os = "macos") {
                    format!("_{symbol}")
                } else {
                    symbol.to_string()
                };
                cmd.arg(format!("-Wl,-u,{named}"));
            }
        }
    }
    cmd.args(objects.iter().chain(archives).map(|path| given(path)));
    // **After the program's own objects, before the system libraries.** A
    // static archive only contributes the members something already undefined
    // asks for, so an archive named ahead of the object that needs it
    // contributes nothing and the symbol is still missing at the end.
    for dir in &natives.search {
        cmd.arg(format!("-L{}", given(dir).display()));
    }
    for name in &natives.link {
        cmd.arg(format!("-l{name}"));
    }
    if !archives.is_empty() {
        cmd.args(SYSTEM_LIBS);
    }
    // **The link needs telling too.** The object carried `.debug$S` and
    // `.debug$T` all along and the executable had neither, because a linker
    // does not keep debug sections it was not asked for — on Windows that
    // means no PDB is written at all. Emitting perfect metadata into an
    // artifact that discards it is the failure mode worth guarding against
    // here: everything verifies, nothing is wrong, and no debugger can read
    // the program.
    // The *profile's* answer rather than the environment's, because a build
    // may have been asked for with `--release` and never touched a variable.
    // A link that adds `-g` to a module carrying no debug metadata is not
    // merely pointless: on Windows it costs the reproducibility that not
    // emitting debug information is what buys.
    if profile.debug_info() {
        cmd.arg("-g");
        // **The program names its `.pdb` by a whole path**, the one the linker
        // wrote it to, which is a directory that will be gone. This says where
        // it will be instead. `-Xlinker` and not `-Wl,`, which would cut the
        // path at a comma.
        if cfg!(windows) {
            let symbols = to.out.with_extension("pdb");
            let symbols = std::path::absolute(&symbols).unwrap_or(symbols);
            cmd.arg("-Xlinker").arg(format!("-pdbaltpath:{}", symbols.display()));
        }
    }
    // The same for the name a macOS library gives itself, which is what a
    // program linked against it looks for when it starts.
    if cfg!(target_os = "macos") && library && !fixed_name {
        cmd.args(["-Xlinker", "-install_name", "-Xlinker"]).arg(to.out);
    }

    // **No timestamp in the artifact.** `docs/project.md` §6.1 asks for
    // bit-for-bit reproducible builds, and a PE header carries a
    // `TimeDateStamp` that is the clock unless the linker is told otherwise.
    // `/Brepro` replaces it with a hash of the content, which is what the flag
    // is for.
    //
    // **It is not sufficient on Windows with debug information**, and that is
    // measured rather than assumed: relinking one unchanged object twice gives
    // identical bytes without `-g` and different bytes with it, `/Brepro` or
    // not. What varies is inside lld-link's PDB emission. Recorded in
    // `docs/roadmap.md` 12.9 rather than worked around, because a build that
    // is reproducible only without debug information is a real limit and
    // pretending otherwise would be worse than naming it.
    if cfg!(windows) {
        cmd.arg("-Wl,-Brepro");
    }

    // **`main` gets the stack a fiber gets, on Windows too.** A fiber's stack
    // is `khora_rt::stack::FIBER_STACK`, 8 MB, chosen as what `main` gets from
    // a default `ulimit -s` on Linux and from the system on macOS. A Windows
    // executable's main thread gets what its PE header asks for, and the
    // linker's default is 1 MB -- so on Windows the program that recursed
    // fifty thousand frames on a fiber overflowed doing it in `main`. Reserved,
    // not committed: pages are only taken as the stack grows into them.
    // Executables only; a library's host decides its own thread's stack.
    if cfg!(windows) && !library {
        cmd.arg(format!("-Wl,/STACK:{}", khora_rt::FIBER_STACK));
    }

    // **A Mach-O image's reproducibility is decided by the output file's
    // name, and by nothing else here.** Two fields vary with it: `LC_UUID`,
    // which `ld64` hashes over the content *and the path*, and the ad-hoc code
    // signature an `arm64` image carries by default, whose identifier is the
    // file name embedded in the image. Linking one unchanged set of objects to
    // `reused.exe` and to `fresh.exe` differed in both.
    //
    // So the link runs in the staging directory and writes
    // `khora-release-image` there, which is then renamed to what the caller
    // wants. One name for every build makes both fields constant, and the
    // bytes that were signed are the bytes that ship. **The name is relative
    // and the directory is where the linker runs**, because the directory's
    // own name differs from build to build and must not be in the path.
    //
    // **`-no_uuid` is not the fix, and was actively wrong.** It removes the
    // load command, and `dyld` on Apple Silicon then refuses to start the
    // program:
    //
    //     dyld[23193]: missing LC_UUID load command
    //
    // A reproducible binary that will not run is not a trade worth making, and
    // the flag is unnecessary once the name is stable -- measured both ways by
    // cross-linking `arm64` images on Linux and comparing hashes.
    //
    // Release only. Every other platform's link is the command it was before.
    let staging = to.staged.parent().filter(|dir| fixed_name && !dir.as_os_str().is_empty());
    match staging {
        Some(dir) => cmd.current_dir(dir).arg("-o").arg(RELEASE_IMAGE),
        None => cmd.arg("-o").arg(to.staged),
    };

    let output = cmd.output().map_err(|e| format!("running {}: {e}", clang.display()))?;
    if !output.status.success() {
        // **A cross build reaches here on its way to a linker that cannot help
        // it**, and the raw message is baffling: `lld-link` says "unknown file
        // type" about a perfectly good aarch64 object, because it is an ELF
        // and the Windows linker reads COFF. Code generation succeeded; what
        // is missing is a linker and a sysroot for the target, which
        // `docs/design/targets.md` lists as steps three and four and this is
        // step one. Saying so beats letting somebody debug their program.
        let crossing = khora_db::code_triple();
        let note = match &crossing {
            Some(triple) => format!(
                "\n\nThe object was generated for `{triple}` and this host's linker cannot \
                 read it. Code generation for another target works; linking for one needs a \
                 linker and a sysroot that this build does not yet fetch."
            ),
            None => String::new(),
        };
        return Err(format!(
            "link failed ({}):\n{}{note}",
            output.status,
            String::from_utf8_lossy(&output.stderr)
        ));
    }

    // A rename rather than a copy, so the bytes the linker signed are the
    // bytes that ship.
    if let Some(dir) = staging {
        let linked = dir.join(RELEASE_IMAGE);
        std::fs::rename(&linked, to.staged)
            .map_err(|e| format!("moving {} to {}: {e}", linked.display(), to.staged.display()))?;
    }
    Ok(())
}

/// The prefix of the symbol `khora-rt`'s build script defines, followed by
/// its target triple with `-` (and `.`) written `__`.
const BUILT_FOR: &str = "khora_rt_built_for_";

/// The target a runtime archive says it was built for, read from its symbol
/// table.
///
/// `None` for an archive that carries no mark -- one built before the mark
/// existed, or a format whose table this does not read (only the System V /
/// GNU `/` member, which every archive cargo writes for an ELF or wasm target
/// has). The check is a refusal of a known mismatch, never a requirement, so
/// an unreadable archive links as it always did.
pub fn archive_target(archive: &Path) -> Option<String> {
    use std::io::Read;
    let mut file = std::fs::File::open(archive).ok()?;
    let mut header = [0u8; 68];
    file.read_exact(&mut header).ok()?;
    if &header[..8] != b"!<arch>\n" || header[8] != b'/' || header[9] != b' ' {
        return None;
    }
    let size: usize = std::str::from_utf8(&header[56..66]).ok()?.trim().parse().ok()?;
    let mut table = vec![0u8; size];
    file.read_exact(&mut table).ok()?;
    let at = table.windows(BUILT_FOR.len()).position(|w| w == BUILT_FOR.as_bytes())?;
    let rest = &table[at + BUILT_FOR.len()..];
    let end = rest.iter().position(|&b| b == 0).unwrap_or(rest.len());
    Some(std::str::from_utf8(&rest[..end]).ok()?.replace("__", "-"))
}

/// Refuses a runtime archive that says it was built for another target.
///
/// What it prevents: `KHORA_RT_LIB` -- one variable for every target -- naming
/// a musl runtime in a glibc build, which linked silently and ran a glibc
/// program carrying a musl-built Rust standard library; and a glibc runtime in
/// a musl build, which failed on `undefined symbol: fstat64` and named no
/// file. Costs one read of the archive's symbol table per link, about 2 MB.
fn check_archive_target(archive: &Path) -> Result<(), String> {
    let Some(built_for) = archive_target(archive) else { return Ok(()) };
    let Some(wanted) = khora_db::code_triple().or_else(host_linux_triple) else {
        return Ok(());
    };
    if built_for == wanted {
        return Ok(());
    }
    let named = if std::env::var_os("KHORA_RT_LIB").is_some() {
        " It is the one `KHORA_RT_LIB` names; unset it, or point it at that target's archive."
    } else {
        ""
    };
    Err(format!(
        "the Khora runtime archive {} was built for `{built_for}`, and this build is for \
         `{wanted}`: a program is linked against the runtime built for its own target.{named}",
        archive.display()
    ))
}

/// The triple a build with no `KHORA_TARGET` is for, where this can say it
/// without a build script: a Linux compiler is built for the glibc or the musl
/// triple of its architecture, and those are the Linux toolchains published.
/// Elsewhere `None`, and a host build is not checked -- the mismatch this
/// guards against is between a glibc and a musl archive, and only Linux has
/// either.
fn host_linux_triple() -> Option<String> {
    if let Some(musl) = host_musl_triple() {
        return Some(musl);
    }
    cfg!(all(target_os = "linux", target_env = "gnu"))
        .then(|| format!("{}-unknown-linux-gnu", std::env::consts::ARCH))
}

/// Native libraries for a musl link, each one named by its path.
///
/// **Resolved here rather than by the linker**, because `-nostdlib` drops the
/// driver's start files and default libraries but *not* its default search
/// path: `-lz` found the host's glibc-built `/usr/lib/x86_64-linux-gnu/libz.a`
/// and linked it into a "musl" executable, `-lm` found glibc's `libm-2.41.a`
/// and failed on `_dl_x86_cpu_features`, and an aarch64 build of the same
/// manifest failed because that directory holds no arm64 files. A `.a`
/// looked up in `[build] link-search` and passed by path cannot come from
/// anywhere else, under clang, gcc, lld or bfd alike, and needs no `--sysroot`
/// that the gcc fallback would read differently. Static archives only: a
/// static executable has nothing to load a `.so` with.
///
/// The libraries musl folds into `libc.a` -- `m`, `pthread`, `dl`, `rt`,
/// `util`, `crypt`, `resolv`, `xnet` -- are dropped, since asking for them is
/// what every C build recipe does and musl satisfies them already.
fn musl_natives(triple: &str, natives: &Natives) -> Result<Vec<PathBuf>, String> {
    const IN_LIBC: &[&str] = &["c", "m", "pthread", "dl", "rt", "util", "crypt", "resolv", "xnet"];
    let mut found = Vec::new();
    for name in natives.link.iter().filter(|name| !IN_LIBC.contains(&name.as_str())) {
        let file = format!("lib{name}.a");
        match natives.search.iter().map(|dir| dir.join(&file)).find(|path| path.is_file()) {
            Some(path) => found.push(path),
            None => {
                return Err(format!(
                    "`[build] link` names `{name}`, and no `{file}` is in a `[build] link-search` \
                     directory. A `{triple}` build uses no system libraries -- the machine's own \
                     are built against its C library, not musl -- so build `{name}` for \
                     `{triple}` (a musl toolchain, or `CC=\"clang --target={triple}\"`) and put \
                     its `{file}` in a directory `link-search` names."
                ))
            }
        }
    }
    Ok(found)
}

/// The driver flags for a static musl link: everything before the inputs.
///
/// **gcc is not told the target**, because it refuses `--target=` outright
/// (`unrecognized command-line option`) and [`linker`] falls back to it on a
/// machine without clang. For the machine's own architecture it needs nothing
/// else: every input is named and `-nostdlib` keeps the host's away. For
/// another architecture gcc cannot be told the target at all, so that is
/// refused with the driver that can, rather than with gcc's message about a
/// flag the reader never wrote.
fn static_musl_flags(
    triple: &str,
    driver: &Path,
    lld: Option<&Path>,
    host_arch: &str,
) -> Result<Vec<String>, String> {
    let foreign = !triple.starts_with(host_arch);
    let clang = driver.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.contains("clang"));
    if foreign && !clang {
        return Err(format!(
            "linking for `{triple}` from this {host_arch} machine needs clang, which can be \
             told another target; the C compiler found here is {}, which cannot. Install \
             `clang` and `lld` from your package manager.",
            driver.display()
        ));
    }
    if foreign && lld.is_none() {
        return Err(format!(
            "linking for `{triple}` from this {host_arch} machine needs `ld.lld`, which reads \
             every architecture's objects; this machine's own linker reads only its own. \
             Install `lld` from your package manager, or put LLVM's `ld.lld` on PATH."
        ));
    }
    let mut flags = Vec::new();
    if clang {
        flags.push(format!("--target={triple}"));
        if let Some(lld) = lld {
            flags.push(format!("-fuse-ld={}", lld.display()));
        }
    }
    flags.extend(["-static-pie".to_string(), "-nostdlib".to_string()]);
    // The unwinder finds `.eh_frame` through `PT_GNU_EH_FRAME`, and gcc's
    // static spec does not ask the linker for one (clang's does). Without
    // it, `KHORA_BACKTRACE=1` on a trap prints `unsupported backtrace`.
    flags.push("-Wl,--eh-frame-hdr".to_string());
    Ok(flags)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Each system's own command, a derivative's by what it is like, and no
    /// guess for one that is not known.
    #[test]
    fn a_missing_linker_is_one_command_for_the_system() {
        for (os_release, command) in [
            ("PRETTY_NAME=\"Debian GNU/Linux 12\"\nVERSION_ID=\"12\"\nID=debian\n", "sudo apt install gcc libc6-dev"),
            ("ID_LIKE=\"ubuntu debian\"\nID=linuxmint\n", "sudo apt install gcc libc6-dev"),
            ("ID=fedora\n", "sudo dnf install gcc"),
            ("ID=\"rocky\"\nID_LIKE=\"rhel centos fedora\"\n", "sudo dnf install gcc"),
            ("ID=arch\n", "sudo pacman -S gcc"),
            ("ID='opensuse-tumbleweed'\nID_LIKE='opensuse suse'\n", "sudo zypper install gcc"),
            ("ID=alpine\n", "apk add clang lld"),
        ] {
            assert_eq!(linux_linker_command(os_release, false).as_deref(), Some(command), "{os_release}");
            let bare = command.trim_start_matches("sudo ");
            assert_eq!(linux_linker_command(os_release, true).as_deref(), Some(bare), "root: {os_release}");
        }
        for unknown in ["ID=nixos\n", "", "VARIANT_ID=debian\n"] {
            assert_eq!(linux_linker_command(unknown, false), None, "{unknown}");
        }
    }

    /// `install.ps1` has its own copy of the Windows advice, as `install.sh`
    /// has of the others, and the installation page has a third.
    #[test]
    fn the_windows_installer_names_the_same_command() {
        for copy in ["install.ps1", "website/content/docs/getting-started/installation.md"] {
            let text = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").join(copy)).expect(copy);
            for said in [WINDOWS_LINKER_COMMAND, WINDOWS_PROMPT, WINDOWS_COMPONENT.trim_matches('"')] {
                assert!(text.contains(said), "{copy} does not say {said}");
            }
            assert!(!text.contains("Developer PowerShell"), "{copy} names a prompt that is 32-bit by default");
        }
    }

    const LLD_22: &str = "LLD 22.1.8 (https://github.com/llvm/llvm-project ca7933e47d3a)\n";

    fn says(text: &'static str) -> impl Fn(&Path) -> Option<String> {
        move |_| Some(text.to_string())
    }

    /// **A prefix without `wasm-ld` falls back to `PATH`**: the prefix is
    /// where `khora` was built, and on a machine that downloaded it, a path
    /// that does not exist.
    #[test]
    fn wasm_ld_is_found_on_path_when_the_prefix_lacks_it() {
        let on_path = PathBuf::from("/usr/bin/wasm-ld");
        let found = wasm_linker(None, Some(on_path.clone()), Some(Path::new("/opt/llvm")), says(LLD_22));
        assert_eq!(found, Ok(on_path));
    }

    /// The prefix's own wins when it has one, so a build from the tree links
    /// with the LLVM it was built against; its version is not asked.
    #[test]
    fn wasm_ld_in_the_prefix_wins_over_path() {
        let pinned = PathBuf::from("/opt/llvm/bin/wasm-ld");
        let found =
            wasm_linker(Some(pinned.clone()), Some(PathBuf::from("/usr/bin/wasm-ld")), None, |_| None);
        assert_eq!(found, Ok(pinned));
    }

    /// The refusal names both places it looked, and says what to install.
    #[test]
    fn a_missing_wasm_ld_names_both_places_it_looked() {
        let refused =
            wasm_linker(None, None, Some(Path::new("/opt/llvm")), says(LLD_22)).expect_err("nowhere to find it");
        assert!(refused.contains(&format!("{}", Path::new("/opt/llvm").join("bin").display())), "{refused}");
        assert!(refused.contains("PATH"), "{refused}");
        assert!(refused.contains("lld"), "{refused}");
        let unprefixed = wasm_linker(None, None, None, says(LLD_22)).expect_err("nowhere to find it");
        assert!(unprefixed.contains("built without one") && unprefixed.contains("PATH"), "{unprefixed}");
    }

    /// **A `wasm-ld` on `PATH` from another LLVM is refused, naming both
    /// versions**, and so is one that does not say which it is. What it
    /// prevents: a stand-in reporting "LLVM 14" that wrote `NOTWASM` was
    /// taken, and the build reported a library.
    #[test]
    fn a_wasm_ld_on_path_from_another_llvm_is_refused() {
        let on_path = Some(PathBuf::from("/usr/bin/wasm-ld"));
        let old = wasm_linker(None, on_path.clone(), None, says("LLD 14.0.6\n")).expect_err("LLVM 14");
        assert!(old.contains("LLVM 14") && old.contains("LLVM 22"), "{old}");
        let silent = wasm_linker(None, on_path.clone(), None, |_| None).expect_err("no answer");
        assert!(silent.contains("did not say") && silent.contains("LLVM 22"), "{silent}");
        let other = wasm_linker(None, on_path, None, says("GNU ld 2.42\n")).expect_err("not LLD");
        assert!(other.contains("did not say"), "{other}");
    }

    /// A vendor in front of `LLD` is read past, and only the major counts.
    #[test]
    fn the_lld_major_is_read_past_a_vendor_name() {
        assert_eq!(lld_major(LLD_22), Some(22));
        assert_eq!(lld_major("Homebrew LLD 22.1.0\n"), Some(22));
        assert_eq!(lld_major("Ubuntu LLD 18.1.3 (compatible with GNU linkers)"), Some(18));
        assert_eq!(lld_major("LLD"), None);
        assert_eq!(lld_major(""), None);
    }

    /// gcc is a driver [`linker`] accepts on Linux, and it refuses `--target=`
    /// outright: `unrecognized command-line option`. A machine with gcc and no
    /// clang could not build a musl program even for its own architecture,
    /// which needs nothing gcc lacks.
    #[test]
    fn a_gcc_driver_links_musl_for_its_own_architecture() {
        let flags = static_musl_flags(
            "x86_64-unknown-linux-musl",
            Path::new("/usr/bin/gcc"),
            None,
            "x86_64",
        )
        .expect("gcc links for its own architecture");
        assert!(
            flags.iter().all(|f| !f.starts_with("--target")),
            "gcc does not take --target: {flags:?}"
        );
        assert!(flags.iter().any(|f| f == "-static-pie") && flags.iter().any(|f| f == "-nostdlib"));
        assert!(
            flags.iter().any(|f| f == "-Wl,--eh-frame-hdr"),
            "gcc's -static spec omits PT_GNU_EH_FRAME, so the link must ask: {flags:?}"
        );
    }

    /// gcc cannot be told the target, and reads `-fuse-ld=` as a linker name
    /// rather than a path, so it cannot produce another architecture's
    /// executable. The refusal has to name clang, which can.
    #[test]
    fn a_gcc_driver_refuses_another_architecture_by_naming_clang() {
        let refused = static_musl_flags(
            "aarch64-unknown-linux-musl",
            Path::new("/usr/bin/gcc"),
            Some(Path::new("/usr/bin/ld.lld")),
            "x86_64",
        )
        .expect_err("gcc cannot cross-link");
        assert!(refused.contains("clang"), "{refused}");
    }

    /// **`crtendS.o` closes the link.** It holds the zero word that ends
    /// `.eh_frame`; GNU ld does not write one, and a backtrace walking a list
    /// with no end runs off it: `KHORA_BACKTRACE=1` on a trapping static
    /// program linked by bfd segfaulted inside the trap report. lld writes its
    /// own terminator, which is why the suite -- linked by lld -- did not see
    /// it. The link must not depend on which linker the machine has.
    #[test]
    fn a_static_musl_link_ends_eh_frame_whichever_linker_runs() {
        assert!(MUSL_START.contains(&"crtbeginS.o"), "{MUSL_START:?}");
        assert!(MUSL_END.contains(&"crtendS.o"), "{MUSL_END:?}");
        assert_eq!(MUSL_END.last(), Some(&"crtn.o"), "crtn.o is last: {MUSL_END:?}");
    }

    /// **A musl executable is a static PIE.** What this prevents: a static
    /// executable at a fixed address, which ASLR cannot move -- the default
    /// output on Alpine, where the glibc build is a PIE. `-static-pie` needs
    /// the self-relocating start file `rcrt1.o`; `crt1.o` in a PIE link
    /// starts a program whose own relocations were never applied.
    #[test]
    fn a_musl_executable_is_a_static_pie() {
        assert_eq!(MUSL_START.first(), Some(&"rcrt1.o"), "{MUSL_START:?}");
        for driver in ["/usr/bin/gcc", "/opt/llvm/bin/clang"] {
            let flags = static_musl_flags(
                "x86_64-unknown-linux-musl",
                Path::new(driver),
                Some(Path::new("/opt/llvm/bin/ld.lld")),
                "x86_64",
            )
            .expect("a link for its own architecture");
            assert!(flags.iter().any(|f| f == "-static-pie"), "{driver}: {flags:?}");
            assert!(flags.iter().all(|f| f != "-static"), "{driver}: {flags:?}");
        }
    }

    /// **The packaged sysroot holds every file the musl link names.** What
    /// this prevents: `scripts/package.sh` copying its own list of start files
    /// into `targets/<triple>/sysroot/`, which the toolchain's list can move
    /// away from -- it did, when the link became `-static-pie` and the archive
    /// still carried `crt1.o crtbegin.o crtend.o`. A source build reads Rust's
    /// whole `self-contained/` directory, so every test here passed and every
    /// musl build from the packaged toolchain failed on a missing `rcrt1.o`.
    #[test]
    fn the_packaged_musl_sysroot_holds_what_the_link_names() {
        let script = std::fs::read_to_string(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/package.sh"),
        )
        .expect("scripts/package.sh");
        let copied = script
            .lines()
            .map(str::trim)
            .filter_map(|l| l.strip_prefix("for f in ").and_then(|l| l.strip_suffix("; do")))
            .find(|l| l.contains("libc.a"))
            .expect("package.sh's `for f in ... libc.a ...; do` sysroot list");
        let copied: Vec<&str> = copied.split_whitespace().collect();
        for file in MUSL_START.iter().chain(MUSL_END) {
            assert!(copied.contains(file), "package.sh does not package {file}: it copies {copied:?}");
        }
    }

    /// clang is told the triple, and given lld by path.
    #[test]
    fn a_clang_driver_is_told_the_target_and_the_linker() {
        let flags = static_musl_flags(
            "aarch64-unknown-linux-musl",
            Path::new("/opt/llvm/bin/clang"),
            Some(Path::new("/opt/llvm/bin/ld.lld")),
            "x86_64",
        )
        .expect("clang cross-links with lld");
        assert!(flags.contains(&"--target=aarch64-unknown-linux-musl".to_string()), "{flags:?}");
        assert!(flags.contains(&"-fuse-ld=/opt/llvm/bin/ld.lld".to_string()), "{flags:?}");
    }
}

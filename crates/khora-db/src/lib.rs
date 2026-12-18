//! The incremental query database.
//!
//! Every compiler pass downstream of parsing is a salsa query hanging off this
//! crate — decision A3, taken up front because retrofitting incrementality
//! means rewriting every pass's signature and ownership model, and sub-15 ms
//! LSP responses cannot be bolted on afterwards.
//!
//! `khora-syntax` stays salsa-free. It is a pure function from text to tree,
//! and this crate is what makes it incremental. Keeping that boundary means the
//! parser can be tested, fuzzed and reused without dragging a database along.
//!
//! ```
//! use khora_db::{Db, KhoraDatabase, SourceFile, parse};
//!
//! let db = KhoraDatabase::new();
//! let file = SourceFile::new(&db, "app.kh".into(), "module app;".to_string());
//! assert!(parse(&db, file).errors().is_empty());
//! ```

// No `#![deny(missing_docs)]` here, and it is not for want of trying.
// `salsa::input` generates `new`, a getter and a setter per field into an
// impl block of its own, and an `#[allow]` on the struct does not reach
// them -- so the lint fires on five items that have nowhere to carry a doc
// comment. Every crate that can take it has it; roadmap 15.1 has the rest.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

pub use salsa::Setter;

/// A source file, and the identity of one.
///
/// Salsa inputs are `Copy` handles into the database, so this doubles as the
/// `FileId` the rest of the compiler passes around. The text lives in the
/// database, not in the handle.
#[salsa::input(debug)]
pub struct SourceFile {
    /// Where it came from, and what a diagnostic names.
    #[returns(ref)]
    pub path: PathBuf,
    /// Its whole contents. Editing this is what invalidates a query.
    #[returns(deref)]
    pub text: String,
}

/// The set of files that make up a compilation.
///
/// Module and import resolution read this rather than touching the filesystem,
/// so that adding or removing a file is an ordinary input change and
/// invalidates exactly the queries that depended on the file set.
///
/// A **singleton**: there is one compilation per database, and resolving an
/// import from inside a per-file query needs the file set without every query
/// between here and there growing a parameter to carry it. `SourceRoot::get`
/// answers with the one that was created.
#[salsa::input(debug, singleton)]
pub struct SourceRoot {
    /// Every file in the compilation, `std` included.
    #[returns(deref)]
    pub files: Vec<SourceFile>,
}

/// The compilation's file set, or an empty one if nothing declared it.
///
/// Tests that check a single file in isolation never build a root, and asking
/// them to would be noise; they simply see no other modules.
pub fn source_root(db: &dyn Db) -> Option<SourceRoot> {
    SourceRoot::try_get(db)
}

/// The files that belong to a package this compilation depends on, as the
/// package resolver chose them.
///
/// **What this prevents: a dependency passing itself off as the package being
/// built.** Which package a file is in can otherwise only be read from its
/// `module` line, and a dependency chooses its own: one named `std`, or named
/// like the package that depends on it, was accepted by the resolver and wrote
/// `module std::..` or `module app::..` like any other. The resolver is the one
/// place that knows which directory each file came from, so the driver that
/// ran it says so here, and a rule about the root package asks this rather than
/// the module path.
///
/// Optional, like [`SourceRoot`]: a driver that never resolved anything -- a
/// test handing the database its own sources -- does not create it, and
/// [`dependency_files`] answers `None` so the asker can fall back on what the
/// imports say.
#[salsa::input(debug, singleton)]
pub struct DependencyFiles {
    /// Every file a dependency's source walk reached. A file the package's own
    /// walk reaches too is still listed: it is the dependency's.
    #[returns(deref)]
    pub files: Vec<SourceFile>,
}

/// The dependency files the driver declared, if it declared them.
pub fn dependency_files(db: &dyn Db) -> Option<DependencyFiles> {
    DependencyFiles::try_get(db)
}

/// The grants each root package's manifest refuses outright, as the driver
/// that read it found them.
///
/// **What this prevents: a program that checks and builds holding a
/// capability that can do nothing.** A real capability made under a manifest
/// that grants its kind
/// nothing raises a denial on every use; the checker refuses making it, and
/// needs the manifest's answer to do so. The checker reads no files, so the
/// driver that found the manifest -- `khora check`, every command that builds,
/// the editor -- reads it and declares the answer here.
///
/// Optional, like [`DependencyFiles`]: a driver that declares nothing -- a
/// test handing the database its own sources, a program outside any package
/// -- has no manifest, and nothing is refused.
///
/// **By package, because the editor holds several.** A workspace opened in
/// an editor is one database over every member, and each member's own
/// manifest decides for its files. A file answers to the package whose
/// directory is the nearest one above it -- the manifest `khora check` would
/// read for it -- so a package with no denials is declared too, or the one
/// around it would decide for its files.
#[salsa::input(debug, singleton)]
pub struct ManifestDenials {
    /// Each package, with the grants its manifest refuses outright.
    #[returns(deref)]
    pub packages: Vec<PackageDenials>,
}

/// One package's outright denials.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct PackageDenials {
    /// The directory holding its manifest, canonical.
    pub directory: PathBuf,
    /// Each grant its manifest refuses outright; empty for most.
    pub denied: Vec<Denied>,
}

/// One grant the manifest refuses outright.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Denied {
    /// The grant, as the compiler's table of capability constructors names
    /// it: `fs.read`, `fs.write`, `network`, `process`.
    pub grant: String,
    /// The manifest's line that refuses it and what would allow it, for the
    /// diagnostic to quote.
    pub why: String,
}

/// The denials the driver declared, if it declared them.
pub fn manifest_denials(db: &dyn Db) -> Option<ManifestDenials> {
    ManifestDenials::try_get(db)
}

/// The database interface queries are written against.
///
/// Queries take `&dyn Db` rather than the concrete database so that tests and
/// the eventual language server can supply their own implementations.
#[salsa::db]
pub trait Db: salsa::Database {}

/// Parses one file.
///
/// Returned by reference: a `Parse` owns a whole green tree, and callers
/// overwhelmingly want to walk it rather than own it.
#[salsa::tracked(returns(ref))]
pub fn parse(db: &dyn Db, file: SourceFile) -> khora_syntax::Parse {
    khora_syntax::parse(file.text(db))
}

/// Records which queries actually executed.
///
/// Incrementality is invisible when it works, which makes it easy to break
/// without noticing. This turns "did that recompute?" into something a test can
/// assert on.
#[derive(Clone, Default)]
pub struct QueryLog(Arc<Mutex<Vec<String>>>);

impl QueryLog {
    /// Drains the recorded executions.
    pub fn take(&self) -> Vec<String> {
        std::mem::take(&mut *self.0.lock().unwrap())
    }

    /// Reads the recorded executions without draining them.
    ///
    /// [`QueryLog::take`] is the right call when a test wants a count and then
    /// a clean slate. This one is for the tests that assert on *which* queries
    /// ran, since naming the offender in the failure message means reading the
    /// log twice: once to count, once to print.
    pub fn peek(&self) -> Vec<String> {
        self.0.lock().unwrap().clone()
    }

    /// Number of executions recorded since the last [`QueryLog::take`].
    pub fn len(&self) -> usize {
        self.0.lock().unwrap().len()
    }

    /// Whether nothing has been recorded.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

impl std::fmt::Debug for QueryLog {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("QueryLog").field(&*self.0.lock().unwrap()).finish()
    }
}

/// The database every query hangs off.
#[salsa::db]
#[derive(Clone)]
pub struct KhoraDatabase {
    storage: salsa::Storage<Self>,
}

impl KhoraDatabase {
    /// An empty database, recording nothing.
    pub fn new() -> Self {
        KhoraDatabase { storage: salsa::Storage::new(None) }
    }

    /// A database that records every query execution into the returned log.
    ///
    /// Used by the incrementality tests, and by tracing when we want to see
    /// what an edit actually invalidated.
    pub fn logged() -> (Self, QueryLog) {
        let log = QueryLog::default();
        let sink = log.clone();
        let db = KhoraDatabase {
            storage: salsa::Storage::new(Some(Box::new(move |event: salsa::Event| {
                if let salsa::EventKind::WillExecute { database_key } = event.kind {
                    sink.0.lock().unwrap().push(format!("{database_key:?}"));
                }
            }))),
        };
        (db, log)
    }
}

impl Default for KhoraDatabase {
    fn default() -> Self {
        Self::new()
    }
}

#[salsa::db]
impl salsa::Database for KhoraDatabase {}

#[salsa::db]
impl Db for KhoraDatabase {}

/// Every target suffix a file name may carry, and which targets it selects.
///
/// Ordered longest-first is not needed — the suffixes are disjoint — but they
/// are listed the way a reader would group them.
const TARGET_SUFFIXES: [(&str, &[&str]); 7] = [
    ("_windows", &["windows"]),
    ("_linux", &["linux"]),
    ("_macos", &["macos"]),
    // The two that share almost everything. A file that works on both says so
    // once rather than existing twice.
    ("_posix", &["linux", "macos"]),
    // **A plugin is a wasm module too**, so what a Worker can use without a
    // host -- `\` is not a separator -- a plugin can use.
    ("_wasm", &["wasm", "plugin"]),
    // **The capabilities that call a plugin host, and nothing else reads
    // them.** `fs_plugin.kh` is `std::fs` with `FsRead::real()` asking the
    // host through a `khora_host_*` import. A Worker selecting it would gain
    // an import no Worker runtime provides, and a native build would get a
    // file system with no grant check of its own -- the check is the host's.
    ("_plugin", &["plugin"]),
    // **Everything except WebAssembly.** The other three families are an
    // operating system with a libc and a filesystem; `wasm32-unknown-unknown`
    // is a sandbox with neither, so a file that needs `getenv` or `fseek`
    // belongs to the three and not to the four.
    //
    // Marked rather than left bare because bare means *every* target, and that
    // is what compiled POSIX bindings into a Worker. The default is the right
    // one for a pure module and the wrong one for a module that calls the
    // host, so the modules that call the host say so.
    ("_native", &["windows", "linux", "macos"]),
];

/// Whether a source file belongs in a build for `target`.
///
/// **The rule is in the file's name**, as it is in Go: `socket_windows.kh` is
/// compiled only on Windows, `socket_posix.kh` only on Linux and macOS, and
/// `socket.kh` always. Two files may then declare the same module, because at
/// most one of them is ever in the build.
///
/// A name rather than syntax, and deliberately. An `#[if(windows)]` attribute
/// would put two targets' code in one file, which means every reader reads
/// both and the compiler parses both — and the moment a third target appears,
/// so does a nest of conditions. A suffix keeps each target's version whole
/// and readable on its own, and makes "which files did this build use?" a
/// question `ls` can answer.
///
/// What it does not do is let a *fragment* differ. That is on purpose: if two
/// targets share ninety per cent of a file, the ten per cent belongs behind a
/// function they both call, which is what a reader would want anyway.
pub fn selected_for_target(path: &std::path::Path, target: &str) -> bool {
    let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
        return true;
    };
    match TARGET_SUFFIXES.iter().find(|(suffix, _)| stem.ends_with(suffix)) {
        Some((_, targets)) => targets.contains(&target),
        None => true,
    }
}

/// Which platform's `std` files a triple wants.
///
/// **WebAssembly is its own family and not a Unix.** A Worker has no sockets
/// and no filesystem, so selecting `socket_linux.kh` for it compiled bindings
/// to syscalls that are not there — `docs/design/targets.md` argues the point,
/// and until this it was mapped to `linux`, which the comment here admitted was
/// wrong while the code went on doing it.
///
/// Naming the family is most of the fix by itself: every file already carrying
/// a `_posix`, `_linux`, `_macos` or `_windows` suffix stops being selected the
/// moment `wasm` is not one of those, so the sockets and the process bindings
/// fall out without being touched. What was left is the *unsuffixed* modules
/// that call the host anyway, and those now say `_native`.
///
/// The `wasm32-wasip1` half of this is deliberately not attempted: WASI has
/// files, an environment and a clock, so it wants most of what `_native` holds
/// and a `_wasi` family of its own rather than being folded in here. Recorded
/// in `targets.md` rather than guessed at.
fn family_of(triple: &str) -> &'static str {
    if triple == PLUGIN_TRIPLE {
        "plugin"
    } else if triple.contains("wasm") {
        "wasm"
    } else if triple.contains("windows") {
        "windows"
    } else if triple.contains("apple") || triple.contains("darwin") {
        "macos"
    } else {
        "linux"
    }
}

/// The target a sandboxed plugin is built for: `khora build --plugin`.
///
/// **A name of its own rather than `wasm32-unknown-unknown` with a flag**,
/// because the two must never be mixed up and both are read from the one
/// variable, `KHORA_TARGET`. A Worker module imports nothing, which is what
/// lets it run on a platform that provides nothing; a plugin imports the fixed
/// plugin world from its host. One spelling for both made either the Worker
/// gain imports or the plugin lose its capabilities.
///
/// Not a triple LLVM knows. [`code_triple_of`] is what code is generated for.
pub const PLUGIN_TRIPLE: &str = "wasm32-khora-plugin";

/// Which file family a triple selects; see [`selected_for_target`].
pub fn family_of_triple(triple: &str) -> &'static str {
    family_of(triple)
}

/// The triple machine code and the runtime archive are for, given the one a
/// build names: the plugin target's code is plain `wasm32-unknown-unknown`,
/// and its runtime archive the same one a Worker links. Every other triple is
/// its own.
pub fn code_triple_of(triple: &str) -> &str {
    if triple == PLUGIN_TRIPLE {
        "wasm32-unknown-unknown"
    } else {
        triple
    }
}

/// [`target_triple`] as code generation and the linker need it, through
/// [`code_triple_of`].
pub fn code_triple() -> Option<String> {
    target_triple().map(|t| code_triple_of(&t).to_string())
}

/// Whether this build or check is a plugin's: `KHORA_TARGET` is
/// [`PLUGIN_TRIPLE`] or the bare `plugin` family.
///
/// **Both spellings, because both select the plugin's `std` files.** What
/// this prevents: `KHORA_TARGET=plugin khora check` -- and the editor, which
/// reads the same variable -- checking a plugin with the plugin's `std` and a
/// native build's forging rule, so that a package `khora build --plugin`
/// refuses checks clean.
pub fn is_plugin_target() -> bool {
    matches!(std::env::var("KHORA_TARGET").ok().as_deref(), Some(PLUGIN_TRIPLE | "plugin"))
}

/// The triple to generate code for.
///
/// The host's own unless `KHORA_TARGET` names another. Three-letter families
/// keep meaning the host triple, because they were only ever choosing `std`
/// files and a build that quietly changed architecture under them would be a
/// surprise.
pub fn target_triple() -> Option<String> {
    match std::env::var("KHORA_TARGET").ok() {
        Some(triple) if triple.contains('-') => Some(triple),
        _ => None,
    }
}

/// The target this compiler is running on, named as a file suffix would be.
///
/// Khora generates for the host triple, so the host's name is the target's —
/// the same assumption the code generator already makes about word size.
///
/// **`KHORA_TARGET` overrides it**, which cannot produce a runnable program and
/// is not meant to. Which `std` files are selected is a per-target decision, so
/// a bug that exists only in the combination some *other* platform compiles is
/// invisible from here — `std::fs` declares `close`, as do `socket_linux.kh`
/// and `socket_macos.kh`, while `socket_windows.kh` calls it `closesocket`, and
/// a collision between those is reproducible on exactly one host.
///
/// With this, `khora-codegen-llvm/tests/portability.rs` generates and
/// *verifies* a module for all three targets from whichever host it runs on. It
/// stops before linking, which is the honest limit: an unresolved symbol or a
/// wrong calling convention still needs the real platform.
pub fn host_target() -> &'static str {
    match std::env::var("KHORA_TARGET").ok().as_deref() {
        Some("windows") => return "windows",
        Some("macos") => return "macos",
        Some("linux") => return "linux",
        // A family of its own since it stopped being read as a Unix. Accepted
        // bare like the other three, so a build can select WebAssembly's `std`
        // subset without also asking for a triple this host cannot link for —
        // which is what checking that subset is coherent needs.
        Some("wasm") => return "wasm",
        // The plugin target's `std` subset, bare for the same reason.
        Some("plugin") => return "plugin",
        // **A full triple selects the family too.** `KHORA_TARGET` began as
        // three names because all it chose was which `std` files to read;
        // cross-compilation needs the same setting to reach the code
        // generator, and a triple is what a code generator wants. One variable
        // rather than two that could disagree about what is being built.
        Some(triple) if triple.contains('-') => return family_of(triple),
        Some(other) => panic!(
            "KHORA_TARGET={other:?} is not a target; expected `windows`, `macos`, `linux`, \
             `wasm`, `plugin`, or a target triple such as `aarch64-unknown-linux-gnu`"
        ),
        None => {}
    }
    if cfg!(windows) {
        "windows"
    } else if cfg!(target_os = "macos") {
        "macos"
    } else {
        "linux"
    }
}

/// The standard library's source directory, if it can be found.
///
/// **`std` is not a dependency anybody declares.** It is found beside the
/// compiler, the way `rustc` finds its sysroot and `go` finds `GOROOT`, so a
/// program with no manifest still has one.
///
/// Searched rather than configured, in the same order and for the same reasons
/// as the runtime archive:
///
/// 1. `KHORA_STD`, for a packaged toolchain or an unusual layout.
/// 2. Beside the running executable, and one directory up — which covers both
///    an installed `khora` and a `cargo test` binary in `target/*/deps`.
/// 3. This workspace's own `std/`, for a compiler still sitting in the tree it
///    was built from.
///
/// `None` when nothing plausible is on disk, so the caller can decide whether
/// that is fatal. It is not always: a test that hands the database its own
/// sources needs no standard library at all.
pub fn standard_library() -> Option<std::path::PathBuf> {
    if let Some(explicit) = std::env::var_os("KHORA_STD") {
        let path = std::path::PathBuf::from(explicit);
        if path.is_dir() {
            return Some(path);
        }
    }

    let mut candidates: Vec<std::path::PathBuf> = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join("std"));
            if let Some(parent) = dir.parent() {
                candidates.push(parent.join("std"));
            }
        }
    }
    // Baked in at build time, so this only helps a compiler still in its own
    // tree — which is exactly where the probes above miss.
    let manifest = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    if let Some(workspace) = manifest.parent().and_then(|c| c.parent()) {
        candidates.push(workspace.join("std"));
    }

    candidates.into_iter().find(|p| p.is_dir())
}

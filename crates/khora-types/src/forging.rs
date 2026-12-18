//! A dependency making a capability it was not given.
//!
//! **What this prevents: a signature that lies about what a function
//! touches.** A capability row is the one place a reader can see that a
//! function reads files, takes the time or draws randomness. `FsRead::real()`
//! builds the handler that does it, out of nothing, so a function that calls
//! it needs no row at all: a dependency's `fn parse(text: String) -> Doc` could
//! read `~/.ssh` and its signature would still say it reads nothing. The
//! manifest's grants refuse some of that at run time, and a program that grants
//! `read = ["**"]` refuses none of it.
//!
//! **The rule:** a [`CONSTRUCTORS`] function -- `real()`, and `HttpClient`'s
//! other ways to build a real client -- may be named only in the package being
//! built, in any of its modules, and in `std`, which defines them. A
//! dependency gets a capability from whoever calls it, through a `with` row or
//! a parameter, and so its signature says what it reaches. The name is refused
//! wherever it is written, not only where it is called: `let f = Clock::real`
//! is the same door.
//!
//! **Not tests or benches.** A `test` or `bench` block has no caller and runs
//! only when its own package is the one being tested, so a dependency's test
//! is code the build in hand never runs -- and refusing it would make a package
//! that forges a clock in its own tests impossible to depend on. **Only the
//! block**: a helper function the tests call, in the same file or in a
//! `_test.kh` module, is a function like any other. Nothing stops the
//! package's own code calling it, and a `_test.kh` module is a naming habit,
//! not a rule the build enforces, so exempting either would be a door. The
//! helper takes the capability, and the test makes it.
//!
//! **What it does not deliver:** this is about capability constructors.
//! A dependency that may declare `extern fn` (`[permissions] extern`, which
//! under the default `allow` is every package) can call `getrandom` with no
//! row, and `std::net::socket` and `std::net::tls` dial out with no row;
//! `[permissions] network` is what limits those, at run time. The capability
//! types that are not machine authority -- `Random::seeded`, `Log::plain`,
//! `Tracer::none`, `Scope::root` -- stay open to everyone.
//!
//! **What it costs:** one walk of each body's expressions, in a file that is
//! a dependency's, looking for a two-segment path; the root's files and `std`
//! return before the walk.
//!
//! **And one rule for the package being built**, beside it because it reads
//! the same table: making a real capability whose grant the manifest leaves
//! empty, which can do nothing ([`denied_capability_errors`]).

use khora_db::{Db, SourceFile};
use khora_hir::body::Expr;
use khora_hir::{HirError, ItemKind, ModulePath, Resolution};
use khora_syntax::ast::AstNode;

/// A std effect whose handler reaches the machine, and the functions that
/// build one.
#[derive(Debug, Clone, Copy)]
pub struct Constructor {
    /// The module that declares the effect, as a program spells it.
    pub module: &'static str,
    /// The effect.
    pub effect: &'static str,
    /// The label to advise for it, the one the capabilities page's table
    /// gives: `std`'s own signatures use it, and `SecureRandom`, which no std
    /// signature asks for, has one that cannot collide with `Random`'s.
    pub label: &'static str,
    /// The functions of `impl Effect` that build a real handler.
    pub functions: &'static [&'static str],
    /// The manifest grant without which the real handler refuses every
    /// operation -- `fs.read`, `network` -- or `None` where it can still do
    /// something with none, or no grant governs it at all. A real capability
    /// made in the package being built under a manifest that grants its kind
    /// nothing is refused at check: see `denied_capability_errors`.
    pub grant: Option<&'static str>,
}

/// Every capability a dependency may not build for itself.
///
/// **One table, so a new capability is one line here.** A std effect with a
/// public constructor that is not listed is refused by a test
/// (`khora-types/tests/forging.rs`, `every_constructor_in_std_is_decided`),
/// which makes the author decide which side it is on rather than leaving it
/// open by default.
pub const CONSTRUCTORS: [Constructor; 9] = [
    // `clock`, `random` and `nonces` are not manifest keys: there is nothing
    // to list about knowing the time, so no grant governs them.
    Constructor { module: "std::clock", effect: "Clock", label: "clock", functions: &["real"], grant: None },
    // `nonces`, not `random`: that is `Random`'s, and a function that needs
    // both -- `postgres`, which jitters its reconnects and signs a SCRAM
    // nonce -- cannot write one label twice in a row.
    Constructor {
        module: "std::crypto",
        effect: "SecureRandom",
        label: "nonces",
        functions: &["real"],
        grant: None,
    },
    Constructor { module: "std::random", effect: "Random", label: "random", functions: &["real"], grant: None },
    // **Not `env`, though `[permissions] env` governs it.** `Env::arguments`
    // reads the command line with no grant, so a program under `env = []`
    // that installs `Env::real()` for its arguments works; refusing it would
    // make the strict posture grant a variable it never reads.
    Constructor { module: "std::env", effect: "Env", label: "env", functions: &["real"], grant: None },
    Constructor { module: "std::fs", effect: "FsRead", label: "reads", functions: &["real"], grant: Some("fs.read") },
    Constructor {
        module: "std::fs",
        effect: "FsWrite",
        label: "writes",
        functions: &["real"],
        grant: Some("fs.write"),
    },
    Constructor {
        module: "std::process",
        effect: "Process",
        label: "process",
        functions: &["real"],
        grant: Some("process"),
    },
    // **Every one of them, not only `real`.** `within` and the two `bounded`
    // forms differ from `real` in a deadline and a size, and each is a client
    // that connects; refusing only `real` would leave `HttpClient::within(1)`
    // as the same door with a different name on it.
    Constructor {
        module: "std::net::http",
        effect: "HttpClient",
        label: "client",
        functions: &["real", "within", "bounded", "bounded_within"],
        grant: Some("network"),
    },
    // **Not `std`'s: the first package capability on the list.** Hosting a
    // plugin runs somebody else's code in this process, and a library that
    // does it says so in its row like one that dials out. The rule is by the
    // module that declares the effect, so it holds for the `plugin_host`
    // package wherever a program found it.
    Constructor {
        module: "plugin_host::host",
        effect: "PluginHost",
        label: "plugins",
        functions: &["real"],
        grant: None,
    },
];

/// A `std` item a program imports to bind a port, and the functions of it
/// that do.
#[derive(Debug, Clone, Copy)]
pub struct Listener {
    /// The module that declares it, as a program spells it.
    pub module: &'static str,
    /// What a program imports: the function itself, or the type whose
    /// functions bind.
    pub item: &'static str,
    /// The functions that bind a port, by name.
    pub functions: &'static [&'static str],
}

/// Every way a program can bind a port.
///
/// **What this prevents: a dependency that starts listening and shows
/// nothing for it.** Binding takes no capability -- `[permissions] listen`
/// is checked when it happens, and under the default `allow` grants every
/// port -- and `Router::listen` needs no import of `std::net::socket`, so the
/// lockfile's record of what a dependency reaches counts an import of any of
/// these as `listen`.
///
/// Matched by name, not signature, so a change to a binding function's
/// parameters does not take it off the list. `khora-types/tests/forging.rs`
/// walks `std` for every public function that ends in the socket layer's
/// `bind` and fails for one that is not here, and for an entry std does not
/// have. **What it costs:** the whole type for `Router`, so a package that
/// imports `Router` only to build routes for somebody else to serve is
/// counted as listening.
pub const LISTENERS: [Listener; 2] = [
    Listener { module: "std::net::socket", item: "listen_on", functions: &["listen_on"] },
    Listener {
        module: "std::net::http",
        item: "Router",
        functions: &["listen", "listen_quietly", "listen_tls", "bound"],
    },
];

/// A `std` module that is half of another, which only `std` may name.
#[derive(Debug, Clone, Copy)]
pub struct Internal {
    /// The module, as a program would spell it.
    pub module: &'static str,
    /// The module a program uses instead, for the advice.
    pub instead: &'static str,
}

/// The modules of `std` that exist to be imported by `std` alone.
///
/// **What this prevents: a capability's checks, skipped by calling what is
/// underneath them.** A module that is one target's half of another --
/// `process_posix.kh` and `process_windows.kh` are `std::process::shell` --
/// has to be `pub` for the other half to import it, and the language has no
/// visibility narrower than that. So `std::process::shell::run` was a shell
/// with no `Process` row and no `[permissions] process` check, open to any
/// package, the root included. Naming one of these anywhere but `std` is an
/// error.
///
/// Found by looking for modules declared by more than one file, each selected
/// for a target, and `khora-types/tests/forging.rs` holds every such module to
/// a decision. `std::permissions::separator` reaches nothing -- it answers
/// whether `\` separates paths here -- and is on the list because it is the
/// same kind of thing, half of `std::permissions`, which a program should not
/// come to depend on. `std::net::socket` is declared once per target too and
/// is not here: it is the module a program uses, the raw network, which
/// postgres dials through and `[permissions] network` governs.
pub const STD_INTERNAL: [Internal; 2] = [
    Internal { module: "std::process::shell", instead: "`std::process` with a `Process` capability" },
    Internal { module: "std::permissions::separator", instead: "`std::permissions`, which asks it for this target" },
];

/// The internal module `module` is, or is inside.
fn internal(module: &str) -> Option<&'static Internal> {
    STD_INTERNAL
        .iter()
        .find(|i| module == i.module || module.strip_prefix(i.module).is_some_and(|rest| rest.starts_with("::")))
}

/// Whether `file` is one of the standard library's own.
///
/// **By where it is on disk, not by its `module` line**, which any package
/// may set to `std::..`, when a driver resolved the program: `khora check`,
/// every command that builds, and the editor all read `std` from
/// [`khora_db::standard_library`], so a file under that directory is `std`
/// and a file elsewhere is not, whatever it calls itself.
///
/// **By the `module` line when nothing was resolved** -- no
/// [`khora_db::DependencyFiles`] declared, as for a test harness that copies
/// `std`'s files into a scratch directory and hands them over itself. There
/// the path says nothing about which files are `std`, and the harness wrote
/// every file it compiles. A driver that runs untrusted code declares.
///
/// **Fails closed when something was resolved.** A file whose real path
/// cannot be worked out is not `std`'s, and with no standard library found
/// nothing is; see [`really_under`].
///
/// Costs a `canonicalize` of the file's path each time it is asked. The
/// internal-module rule asks only for a file that names an internal module;
/// the trap rules ask twice for every file in the compilation (whether it may
/// call `contain_with`, and whether its bodiless functions may be
/// intrinsics). Measured on `khora check` over `examples/` and `std`: within
/// run-to-run noise, so it is not cached.
pub(crate) fn is_standard_library(db: &dyn Db, file: SourceFile) -> bool {
    let by_module_line = || crate::imports::package_of(db, file) == "std";
    if khora_db::dependency_files(db).is_none() {
        return by_module_line();
    }
    static STD: std::sync::OnceLock<Option<std::path::PathBuf>> = std::sync::OnceLock::new();
    let std_dir = STD.get_or_init(|| khora_db::standard_library().and_then(|d| d.canonicalize().ok()));
    really_under(std_dir.as_deref(), file.path(db))
}

/// Whether `path`, with every link followed and every `..` gone, is inside
/// `dir`, itself already canonical.
///
/// **What this prevents: a spelling being taken for a place.**
/// `Path::starts_with` compares components and keeps `..`, so
/// `<std>/../../elsewhere` starts with `<std>`. A path that cannot be
/// canonicalized -- one whose real path is longer than `PATH_MAX`, reached
/// through short links, still opens -- is therefore **not** inside, rather
/// than compared as written. No directory (the standard library was not
/// found, or its own path could not be canonicalized) has nothing inside it.
fn really_under(dir: Option<&std::path::Path>, path: &std::path::Path) -> bool {
    let Some(dir) = dir else { return false };
    path.canonicalize().is_ok_and(|real| real.starts_with(dir))
}

/// Each place in `file` that names a [`STD_INTERNAL`] module, unless `file`
/// is `std`'s own: an import of it, or a qualified path into it.
pub(crate) fn internal_module_errors(db: &dyn Db, file: SourceFile) -> Vec<HirError> {
    let refusal = |module: &str, made: &Internal| {
        format!(
            "`{module}` is part of `std`'s own implementation, and only `std` may name it; use {} \
             instead",
            made.instead
        )
    };
    let mut found = Vec::new();
    let mut imported: Vec<&'static str> = Vec::new();
    for import in khora_db::parse(db, file).source_file().imports() {
        let Some(path) = import.path() else { continue };
        let Some(made) = internal(&path.text_path()) else { continue };
        imported.push(made.module);
        found.push(HirError { message: refusal(made.module, made), range: import.syntax().text_range() });
    }
    // A qualified path, `std::process::shell::run(..)`, which needs no import.
    // A name the file imported resolves to the module as well, and its import
    // has been told already: once per module is the useful count.
    let every = khora_hir::body::bodies(db, file).iter().chain(khora_hir::body::const_bodies(db, file));
    for (_, body) in every {
        for (id, expr) in body.exprs() {
            let module = match expr {
                Expr::Path(Resolution::Item { module, .. } | Resolution::Variant { module, .. }) => module,
                _ => continue,
            };
            let Some(made) = internal(&module.segments().join("::")) else { continue };
            if imported.contains(&made.module) {
                continue;
            }
            found.push(HirError { message: refusal(made.module, made), range: body.range(id) });
        }
    }
    // Asked last, and only when there is something to excuse: it touches the
    // file system.
    if found.is_empty() || is_standard_library(db, file) {
        return Vec::new();
    }
    found
}

/// The capability `module::effect::function` builds, if it builds one.
pub fn constructor(module: &ModulePath, effect: &str, function: &str) -> Option<&'static Constructor> {
    let written = module.segments().join("::");
    CONSTRUCTORS
        .iter()
        .find(|c| c.module == written && c.effect == effect && c.functions.contains(&function))
}

/// Whether code in `file` may build a real capability.
///
/// **The answer for a file, and on the plugin target not the whole answer.**
/// There the package being built may make one only in its `pub extern fn`s,
/// which is a question about a function rather than a file;
/// [`forged_capability_errors`] asks it, for the files this says yes to.
///
/// The answer for a file: everything but a dependency's files. Which
/// files are a dependency's is the package resolver's to say, through
/// [`khora_db::DependencyFiles`], because a dependency picks its own module
/// path -- `module std::..` and `module app::..` are both open to it -- and so
/// the module path cannot be what decides. A driver that resolved nothing
/// falls back on the imports: the packages nothing else imports are the ones
/// being built, and `std` defines the constructors.
pub fn may_construct_capabilities(db: &dyn Db, file: SourceFile) -> bool {
    if let Some(declared) = khora_db::dependency_files(db) {
        return !declared.files(db).contains(&file);
    }
    let Some(root) = khora_db::source_root(db) else { return true };
    let package = crate::imports::package_of(db, file);
    package == "std" || crate::imports::root_packages(db, root).contains(&package)
}

/// The functions of `file` a plugin host calls: its `pub extern fn`s with a
/// body.
fn plugin_exports(db: &dyn Db, file: SourceFile) -> Vec<String> {
    khora_db::parse(db, file)
        .source_file()
        .decls()
        .filter_map(|decl| match decl {
            khora_syntax::ast::Decl::Fn(f) if f.is_exported() && f.is_extern() && f.body().is_some() => {
                f.name().and_then(|n| n.ident())
            }
            _ => None,
        })
        .collect()
}

/// Whether `body`, in `file`, names a capability's constructor.
fn makes_a_capability(db: &dyn Db, file: SourceFile, body: &khora_hir::body::Body) -> bool {
    let homes = crate::type_homes(db, file);
    body.exprs().any(|(_, expr)| {
        let Expr::Path(Resolution::TraitItem { owner, name: function }) = expr else { return false };
        homes.of(owner).is_some_and(|(module, effect)| constructor(&module, &effect, function).is_some())
    })
}

/// The exports of the package being built that make a capability, by the
/// module that declares each: what a call from inside the plugin may not
/// name.
///
/// Not a tracked query: it is asked only on the plugin target, of a plugin's
/// own files, and walks the plugin's own files once per file checked. A
/// plugin is one package, so that is a few files.
fn forging_exports(db: &dyn Db) -> Vec<(ModulePath, String)> {
    let Some(root) = khora_db::source_root(db) else { return Vec::new() };
    let mut found = Vec::new();
    for file in root.files(db) {
        if !may_construct_capabilities(db, *file) || is_standard_library(db, *file) {
            continue;
        }
        let Some(module) = khora_hir::item_map(db, *file).module.clone() else { continue };
        let exports = plugin_exports(db, *file);
        for (name, body) in khora_hir::body::bodies(db, *file) {
            if exports.contains(name) && makes_a_capability(db, *file, body) {
                found.push((module.clone(), name.clone()));
            }
        }
    }
    found
}

/// The module that declares the function `file` calls `called` in `module`,
/// and the name it declares it under.
///
/// **What this prevents: `import p::exports::{reader as harmless}` making an
/// export into another function.** A resolution carries the *local*
/// spelling, which every downstream map is keyed by; only an alias makes it
/// differ from the declared one, and the file's scope records where each
/// alias came from. A path written out in full, `p::exports::reader()`,
/// already carries the declared name, and so does a function of the file's
/// own module.
fn declared_as(scope: &khora_hir::FileScope, module: &ModulePath, called: &str) -> (ModulePath, String) {
    match scope.origin(called) {
        Some(origin) if &origin.module == module && origin.kind == ItemKind::Function => {
            (origin.module.clone(), origin.name.clone())
        }
        _ => (module.clone(), called.to_string()),
    }
}

/// Each place in `file` that names a capability's constructor it may not.
///
/// **On the plugin target, the package being built is not exempt as a
/// whole.** A plugin has no `main`: a host calls its `pub extern fn`s, so
/// those are its entry points and may make a capability, which there means
/// "whatever this host granted this instance". Every other function in the
/// plugin is held to the rule a dependency is, so that a plugin helper's
/// signature says what it reaches. `std` stays exempt, and a dependency of a
/// plugin is refused everywhere, its own exports included: a host calls the
/// plugin, never the dependency, and only the plugin's own exports are
/// published from the module.
///
/// **An export is an entry only when the host calls it.** Called from
/// inside the plugin it is an ordinary function, so naming an export that
/// makes a capability -- from a helper or from another export -- is refused
/// too: otherwise `fn innocent() -> Int { reader() }` reads a file with no
/// row saying so. An export that makes nothing may be called from anywhere.
///
/// What it costs on that target: a parse of each of the plugin's own files
/// for its exports, which the parse cache already holds, and a walk of the
/// plugin's export bodies per file checked.
pub(crate) fn forged_capability_errors(db: &dyn Db, file: SourceFile) -> Vec<HirError> {
    let entries = if may_construct_capabilities(db, file) {
        if !khora_db::is_plugin_target() || is_standard_library(db, file) {
            return Vec::new();
        }
        Some(plugin_exports(db, file))
    } else {
        None
    };
    let homes = crate::type_homes(db, file);
    let package = crate::imports::package_of(db, file);
    let mut found = Vec::new();
    let forging = if entries.is_some() { forging_exports(db) } else { Vec::new() };
    let scope = khora_hir::file_scope(db, file);
    let every = khora_hir::body::bodies(db, file).iter().chain(khora_hir::body::const_bodies(db, file));
    for (name, body) in every {
        if khora_hir::is_test(name) {
            continue;
        }
        for (id, expr) in body.exprs() {
            let Expr::Path(Resolution::Item { module, name: called, kind: ItemKind::Function }) = expr else {
                continue;
            };
            let (home, declared) = declared_as(scope, module, called);
            if forging.iter().any(|(m, n)| *m == home && *n == declared) {
                let named = if declared == *called {
                    format!("`{called}`")
                } else {
                    format!("`{called}`, imported as another name for `{}::{declared}`,", home.segments().join("::"))
                };
                found.push(HirError {
                    message: format!(
                        "{named} is an entry point -- a `pub extern fn` that makes a capability -- \
                         and an entry point is the host's to call, not the plugin's. Called from here \
                         it reaches that capability with no row saying so. Move what both need into \
                         a function that takes the capability as a parameter or in its `with` row, \
                         and call that from each"
                    ),
                    range: body.range(id),
                });
            }
        }
        if entries.as_ref().is_some_and(|exports| exports.contains(name)) {
            continue;
        }
        for (id, expr) in body.exprs() {
            // An alias, `import std::clock::{Clock as C}`, is still the
            // effect: `homes` maps the local spelling to the declaration, so
            // `C::real` is found and a type of the dependency's own that is
            // also called `Clock` is not.
            let Expr::Path(Resolution::TraitItem { owner, name: function }) = expr else { continue };
            let Some((module, effect)) = homes.of(owner) else { continue };
            let Some(made) = constructor(&module, &effect, function) else { continue };
            if entries.is_some() {
                found.push(HirError {
                    message: format!(
                        "`{owner}::{function}` makes a real `{effect}`, and in a plugin only its \
                         entry points -- each `pub extern fn` a host calls -- may make one. Take \
                         it from the caller instead, so this function's signature says it uses \
                         it: `with {{ {label}: {effect} }}` after the return type, or `{label}: \
                         {effect}` among the parameters, and make it in the export that calls \
                         this",
                        label = made.label,
                    ),
                    range: body.range(id),
                });
                continue;
            }
            found.push(HirError {
                message: format!(
                    "`{owner}::{function}` makes a real `{effect}`, and only the package being built \
                     may make one; `{package}` is a dependency here. Take it from the caller \
                     instead, so this function's signature says it uses it: `with {{ {label}: \
                     {effect} }}` after the return type, or `{label}: {effect}` among the \
                     parameters. Only code inside a `test` block is exempt; a helper the tests \
                     call takes it the same way",
                    label = made.label,
                ),
                range: body.range(id),
            });
        }
    }
    found
}

/// Each place in `file` that makes a real capability the manifest grants its
/// kind nothing for.
///
/// **What this prevents: a program that builds holding a capability that can
/// do nothing.** Under `default = "deny"` with no `fs` grant, `FsRead::real()`
/// checked and built, and every read through it raised `IoError::Denied` when
/// the program ran. The handler checks every operation against the grant, so
/// with the grant empty nothing it does can succeed.
///
/// **What it costs:** a program that catches the denial and falls back ran,
/// always on the fallback, and is refused. By decision it stays refused; its
/// author removes the construction or grants the kind.
///
/// **Only the package being built, and only outright denials.** A
/// dependency may not make one at all ([`forged_capability_errors`]), and
/// `std` makes none of these for a program. A grant with one entry stays a
/// run-time question, because whether a path is inside it is a question about
/// values. The manifest's answer comes from the driver through
/// [`khora_db::ManifestDenials`]; with none declared nothing is refused.
///
/// **Not on the plugin target**, where `FsRead::real()` asks the host that
/// loaded the plugin and the plugin's own manifest grants nothing either way.
/// **Test blocks are not exempt**: they are compiled with the same grants and
/// would be refused at run time the same way.
///
/// What it costs: nothing for a file when no grant is denied, which is every
/// project without `default = "deny"` or an empty key; otherwise one walk of
/// each body's expressions.
pub(crate) fn denied_capability_errors(db: &dyn Db, file: SourceFile) -> Vec<HirError> {
    let Some(declared) = khora_db::manifest_denials(db) else { return Vec::new() };
    let packages = declared.packages(db);
    if packages.iter().all(|package| package.denied.is_empty())
        || khora_db::is_plugin_target()
        || !may_construct_capabilities(db, file)
    {
        return Vec::new();
    }
    let Some(denied) = governing(packages, file.path(db)).map(|package| &package.denied) else {
        return Vec::new();
    };
    if denied.is_empty() {
        return Vec::new();
    }
    let homes = crate::type_homes(db, file);
    let mut found = Vec::new();
    let every = khora_hir::body::bodies(db, file).iter().chain(khora_hir::body::const_bodies(db, file));
    for (_, body) in every {
        for (id, expr) in body.exprs() {
            let Expr::Path(Resolution::TraitItem { owner, name: function }) = expr else { continue };
            let Some((module, effect)) = homes.of(owner) else { continue };
            let Some(made) = constructor(&module, &effect, function) else { continue };
            let Some(grant) = made.grant else { continue };
            let Some(refused) = denied.iter().find(|d| d.grant == grant) else { continue };
            found.push(HirError {
                message: format!(
                    "`{owner}::{function}` makes a real `{effect}`, and every use of it would be \
                     refused at run time: {}",
                    refused.why
                ),
                range: body.range(id),
            });
        }
    }
    // Asked last, and only when there is something to excuse: it touches the
    // file system.
    if found.is_empty() || is_standard_library(db, file) {
        return Vec::new();
    }
    found
}

/// The package whose manifest decides for the file at `path`: the declared
/// one whose directory is nearest above it.
///
/// **By where the file really is**, as [`is_standard_library`] asks, so a
/// spelling with `..` or a link is not read as a place. A file that cannot be
/// canonicalized -- not on disk -- answers to none, and is refused nothing:
/// the build that would refuse it reads it from disk.
fn governing<'a>(
    packages: &'a [khora_db::PackageDenials],
    path: &std::path::Path,
) -> Option<&'a khora_db::PackageDenials> {
    let real = path.canonicalize().ok()?;
    packages
        .iter()
        .filter(|package| real.starts_with(&package.directory))
        .max_by_key(|package| package.directory.components().count())
}

#[cfg(test)]
mod tests {
    use super::really_under;

    /// A spelling that leaves the directory with `..` is outside it, whether
    /// or not anything is there: one that exists canonicalizes to its real
    /// place, and one that does not cannot be canonicalized and is outside
    /// every directory. The second stands in for the `PATH_MAX` case, which
    /// fails `canonicalize` the same way while still starting, as written,
    /// with `dir`.
    #[test]
    fn a_path_is_under_a_directory_only_by_where_it_really_is() {
        // Both directories are made here, so the test writes nowhere it does
        // not own: a CI runner's temporary directory is `/tmp`, whose parent
        // is not writable.
        let base = std::env::temp_dir().join(format!("khora_really_under_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let dir = base.join("std");
        std::fs::create_dir_all(&dir).expect("the directory");
        let base = base.canonicalize().expect("its real path");
        let dir = base.join("std");
        let inside = dir.join("really_under_probe.kh");
        std::fs::write(&inside, "").expect("a file inside");
        assert!(really_under(Some(&dir), &inside));
        std::fs::write(base.join("really_under_outside.kh"), "").expect("a file beside the directory");
        assert!(!really_under(Some(&dir), &dir.join("..").join("really_under_outside.kh")));
        assert!(!really_under(Some(&dir), &dir.join("..").join("really_under_no_such_file.kh")));
        assert!(!really_under(None, &inside));
        let _ = std::fs::remove_dir_all(&base);
    }
}
//! Every way `std` binds a port is in `khora_types::LISTENERS`, and every
//! other way it reaches the machine without a capability is decided.
//!
//! **What this guards: a new binding function in `std` that the lockfile's
//! record of a dependency's reach does not count.** Reach counts `listen` for
//! an import of a [`khora_types::LISTENERS`] item, so a function that binds and
//! is not in the table is a dependency listening with nothing to show for it.
//! The table is checked against `std` rather than trusted: this walks every
//! file, for every target, finds each public function that ends in the socket
//! layer's `bind`, and fails for one the table does not name. The second test
//! does the same for every foreign function that reaches the machine.
//!
//! **What it costs:** the call graph is read by name from the text of each
//! body, not resolved, so a method call matches every method of that name.
//! That errs toward reporting a function, which a reader then decides.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};

use khora_syntax::ast::{self, AstNode};

fn std_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..").join("std")
}

/// Every `.kh` file under `dir`, for every target.
fn sources(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).expect("the std directory").flatten() {
        let path = entry.path();
        if path.is_dir() {
            sources(&path, out);
        } else if path.extension().is_some_and(|e| e == "kh") {
            out.push(path);
        }
    }
}

/// A function of `std`: its module, the type whose `impl` it is in, its name.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
struct Function {
    module: String,
    owner: Option<String>,
    name: String,
}

/// One name a body refers to.
enum Call {
    /// `Type::name`.
    Qualified(String, String),
    /// `value.name(..)`.
    Method(String),
    /// `name(..)`.
    Bare(String),
}

struct Defined {
    function: Function,
    public: bool,
    is_extern: bool,
    calls: Vec<Call>,
    /// The file's imports: local name to `(module, declared)`.
    imports: HashMap<String, (String, String)>,
}

/// The names a body refers to, read from its text.
///
/// By name, not resolution: a coarse graph errs toward a function reaching
/// more, which this test would report, not less.
fn calls(body: &str) -> Vec<Call> {
    let bytes = body.as_bytes();
    let ident = |c: u8| c.is_ascii_alphanumeric() || c == b'_';
    let mut out = Vec::new();
    let mut at = 0;
    while at < bytes.len() {
        if !ident(bytes[at]) || (at > 0 && ident(bytes[at - 1])) {
            at += 1;
            continue;
        }
        let start = at;
        while at < bytes.len() && ident(bytes[at]) {
            at += 1;
        }
        let word = &body[start..at];
        let before = body[..start].trim_end();
        let rest = body[at..].trim_start();
        if let Some(after) = rest.strip_prefix("::") {
            let after = after.trim_start();
            let len = after.bytes().take_while(|c| ident(*c)).count();
            if len > 0 && word.starts_with(|c: char| c.is_ascii_uppercase()) {
                out.push(Call::Qualified(word.to_string(), after[..len].to_string()));
            }
        } else if before.ends_with('.') && rest.starts_with('(') {
            out.push(Call::Method(word.to_string()));
        } else if !before.ends_with("::") && rest.starts_with('(') {
            out.push(Call::Bare(word.to_string()));
        }
    }
    out
}

fn read_std() -> Vec<Defined> {
    let mut paths = Vec::new();
    sources(&std_dir(), &mut paths);
    paths.sort();
    let mut defined = Vec::new();
    for path in paths {
        let text = std::fs::read_to_string(&path).expect("readable");
        let file = khora_syntax::parse(&text).source_file();
        let Some(module) = file.module().and_then(|m| m.path()).map(|p| p.text_path()) else { continue };
        let mut imports = HashMap::new();
        for import in file.imports() {
            let Some(from) = import.path().map(|p| p.text_path()) else { continue };
            for item in import.items() {
                let Some(declared) = item.name().and_then(|n| n.ident()) else { continue };
                let local = item.alias().and_then(|a| a.ident()).unwrap_or_else(|| declared.clone());
                imports.insert(local, (from.clone(), declared));
            }
        }
        let mut add = |f: &ast::FnDecl, owner: Option<String>| {
            let Some(name) = f.name().and_then(|n| n.ident()) else { return };
            let body = f.body().map(|b| b.syntax().text().to_string()).unwrap_or_default();
            defined.push(Defined {
                function: Function { module: module.clone(), owner, name },
                public: f.is_exported(),
                is_extern: f.is_extern() && f.body().is_none(),
                calls: calls(&body),
                imports: imports.clone(),
            });
        };
        for declaration in file.decls() {
            match declaration {
                ast::Decl::Fn(f) => add(&f, None),
                ast::Decl::Impl(i) if i.is_inherent() => {
                    let owner = match i.self_type() {
                        Some(ast::Type::Path(p)) => {
                            p.path().and_then(|p| p.segments().next()).and_then(|s| s.ident())
                        }
                        _ => None,
                    };
                    for f in i.functions() {
                        add(&f, owner.clone());
                    }
                }
                _ => {}
            }
        }
    }
    defined
}

/// Every function that reaches one of `roots`, through any number of calls.
fn reaching(defined: &[Defined], roots: &[Function]) -> BTreeSet<Function> {
    let mut reached: HashSet<Function> = roots.iter().cloned().collect();
    loop {
        let mut grew = false;
        for d in defined {
            if reached.contains(&d.function) {
                continue;
            }
            let hits = d.calls.iter().any(|call| match call {
                Call::Qualified(owner, name) => {
                    reached.iter().any(|f| f.owner.as_deref() == Some(owner.as_str()) && &f.name == name)
                }
                Call::Method(name) => reached.iter().any(|f| f.owner.is_some() && &f.name == name),
                Call::Bare(name) => {
                    let (module, declared) = d
                        .imports
                        .get(name)
                        .cloned()
                        .unwrap_or_else(|| (d.function.module.clone(), name.clone()));
                    reached.iter().any(|f| f.owner.is_none() && f.module == module && f.name == declared)
                }
            });
            if hits {
                reached.insert(d.function.clone());
                grew = true;
            }
        }
        if !grew {
            return reached.into_iter().collect();
        }
    }
}

fn listed(function: &Function) -> bool {
    let item = function.owner.as_deref().unwrap_or(&function.name);
    khora_types::LISTENERS
        .iter()
        .any(|l| l.module == function.module && l.item == item && l.functions.contains(&function.name.as_str()))
}

/// The modules whose foreign functions reach the machine: the clock, files,
/// standard input, the environment, processes, sockets, entropy.
fn machine(module: &str) -> bool {
    ["std::clock", "std::fs", "std::io", "std::env", "std::process", "std::net::socket", "std::net::tls", "std::random"]
        .iter()
        .any(|m| module == *m || module.strip_prefix(m).is_some_and(|rest| rest.starts_with("::")))
}

/// Modules every import of which the lockfile counts as `network`.
const NETWORK: [&str; 2] = ["std::net::socket", "std::net::tls"];

/// Public functions that reach the machine and are not counted in a
/// dependency's reach, each with why that is accepted. The ones that take a
/// socket need `net: Net`, which `silent_rows.rs` holds.
const UNGUARDED: [(&str, &str); 11] = [
    // The `Date` header: the current second, from the real clock. The
    // capabilities page lists it as unguarded.
    ("std::net::http::Connection::over", "reads the real clock for `Date`"),
    ("std::net::http::Connection::holding", "reads the real clock for `Date`"),
    // Serving over a handle somebody already has: the bind, which is the
    // authority, is `listen_on` or a `Router` listener, both counted.
    ("std::net::http::Router::serve_forever", "serves a socket bound elsewhere"),
    ("std::net::http::Router::serve_secured", "serves a socket bound elsewhere"),
    ("std::net::http::Router::answer_on", "serves a transport made elsewhere"),
    ("std::net::http::Router::answer_on_holding", "serves a transport made elsewhere"),
    ("std::net::http::over_socket", "wraps a socket handle made elsewhere"),
    ("std::net::http::over_tls", "wraps a TLS connection made elsewhere"),
    // Asks for `reads: FsRead` and checks the manifest's read grant itself
    // (whatever handler is installed), then resolves the name without
    // reading the file: guarded by the grant, not by a handler.
    ("std::fs::real_path", "takes `reads: FsRead` and checks the read grant itself"),
    // Every byte comes from `reads: FsRead`. What they reach themselves is
    // `khora_fs_read_done`, which closes a pipe the real handler left open
    // for this fiber at that path, and opens and reads nothing.
    ("std::fs::fold_chunks", "takes `reads: FsRead`; only closes what its handler opened"),
    ("std::fs::fold_lines", "takes `reads: FsRead`; only closes what its handler opened"),
];

fn spelled(f: &Function) -> String {
    match &f.owner {
        Some(owner) => format!("{}::{owner}::{}", f.module, f.name),
        None => format!("{}::{}", f.module, f.name),
    }
}

/// **Every public function of `std` that reaches the machine is decided**:
/// a capability's own handler, behind the forging rule; in a module reach
/// counts as `network`; a [`khora_types::LISTENERS`] entry, counted as
/// `listen`; in a module only `std` may name; or in [`UNGUARDED`] with a
/// reason. A new one fails here rather than reaching the machine with
/// nothing in a dependency's reach to show for it.
#[test]
fn every_way_std_reaches_the_machine_without_a_capability_is_decided() {
    let defined = read_std();
    let roots: Vec<Function> =
        defined.iter().filter(|d| d.is_extern && machine(&d.function.module)).map(|d| d.function.clone()).collect();
    assert!(roots.len() >= 20, "found only {} foreign functions: the scan has stopped reading std", roots.len());
    let reached = reaching(&defined, &roots);
    let effects: Vec<&str> = khora_types::CONSTRUCTORS.iter().map(|c| c.effect).collect();
    let internal = |module: &str| {
        khora_types::STD_INTERNAL
            .iter()
            .any(|i| module == i.module || module.strip_prefix(i.module).is_some_and(|r| r.starts_with("::")))
    };
    let undecided: BTreeSet<String> = defined
        .iter()
        .filter(|d| d.public && !d.is_extern && reached.contains(&d.function))
        .map(|d| &d.function)
        .filter(|f| !f.owner.as_deref().is_some_and(|o| effects.contains(&o)))
        .filter(|f| !internal(&f.module) && !NETWORK.contains(&f.module.as_str()) && !listed(f))
        .map(spelled)
        .collect();
    let decided: BTreeSet<String> = UNGUARDED.iter().map(|(name, _)| name.to_string()).collect();
    let new: Vec<&String> = undecided.difference(&decided).collect();
    assert!(
        new.is_empty(),
        "these reach the machine with no capability, and a dependency's reach does not show \
         them: {new:?}. Count them (a `LISTENERS` entry, or a module reach counts), take a \
         capability, or add them to `UNGUARDED` with the reason"
    );
    let gone: Vec<&String> = decided.difference(&undecided).collect();
    assert!(gone.is_empty(), "`UNGUARDED` lists what no longer reaches the machine: {gone:?}");
}

/// **Every public function of `std` that ends in `bind` is in the table**,
/// and the table names nothing that does not.
#[test]
fn every_way_std_binds_a_port_is_a_listener() {
    let defined = read_std();
    let roots: Vec<Function> = defined
        .iter()
        .filter(|d| d.is_extern && d.function.module == "std::net::socket" && d.function.name == "bind")
        .map(|d| d.function.clone())
        .collect();
    assert!(!roots.is_empty(), "no `extern fn bind` in std::net::socket: the scan has stopped reading std");
    let reached = reaching(&defined, &roots);
    let internal = |module: &str| {
        khora_types::STD_INTERNAL
            .iter()
            .any(|i| module == i.module || module.strip_prefix(i.module).is_some_and(|r| r.starts_with("::")))
    };
    let public: BTreeSet<&Function> = defined
        .iter()
        .filter(|d| d.public && !d.is_extern && !internal(&d.function.module))
        .map(|d| &d.function)
        .filter(|f| reached.contains(*f))
        .collect();
    assert!(public.len() >= 2, "found only {public:?}: the scan has stopped following calls");

    let unlisted: Vec<String> = public
        .iter()
        .filter(|f| !listed(f))
        .map(|f| match &f.owner {
            Some(owner) => format!("{}::{owner}::{}", f.module, f.name),
            None => format!("{}::{}", f.module, f.name),
        })
        .collect();
    assert!(
        unlisted.is_empty(),
        "these bind a port and are not in `khora_types::LISTENERS`, so a dependency calling \
         them shows no `listen` in its reach: {unlisted:?}"
    );

    for listener in khora_types::LISTENERS {
        for name in listener.functions {
            let binds = public.iter().any(|f| {
                f.module == listener.module
                    && &f.name == name
                    && f.owner.as_deref().unwrap_or(&f.name) == listener.item
            });
            assert!(binds, "`{}::{}` names `{name}`, which std does not have binding a port", listener.module, listener.item);
        }
    }
}

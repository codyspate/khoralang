//! What each dependency can reach beyond computing, and the lockfile's record
//! of what the root approved.
//!
//! **What this prevents: a dependency coming to reach something new without
//! anybody noticing.** Only the package being built may make a real
//! capability, so a dependency's authority arrives through what it names; a
//! dependency that starts naming `FsWrite`, importing `std::net::socket` or
//! declaring an `extern fn` has started reaching further. `khora.lock` records
//! the reach the root approved, and a build that finds more refuses until
//! somebody runs `khora approve`. It is least privilege against careless code
//! and visible in review, **not a sandbox**: an `extern fn` the root approved
//! can do anything, and code that means harm is what plugins are for.
//!
//! # What counts
//!
//! - `capability <Effect>`, for every effect in the forging rule's table
//!   ([`khora_types::CONSTRUCTORS`]), when one of the package's files imports
//!   it, under its own name or another, **or imports a declaration of
//!   another dependency whose interface names it**: a function's signature, a
//!   record's or variant's fields, an effect's operations, a `row`, a trait's
//!   method signatures, through as many dependencies as it takes.
//!   Imports rather than signature rows because every name a Khora file uses
//!   is imported unqualified, so this also sees a capability arriving in a
//!   record field or a return value, which no row of the package names.
//! - `network std::net::socket` and `network std::net::tls`: an import from
//!   either. They need `net: Net`, which is recorded as a capability too;
//!   this line says that the package handles sockets itself.
//! - `listen`: an import of an item that binds a port
//!   ([`khora_types::LISTENERS`]: `listen_on`, and `Router`, whose `listen`
//!   needs no import of `std::net::socket`), or of another dependency's
//!   declaration whose interface names one, as for a capability.
//! - `extern <symbol>`: an `extern fn` without a body, foreign code the
//!   package calls.
//! - `export <symbol>`: a `pub extern fn` with a body. In a plugin it is what
//!   the host calls; in a dependency of a native program it is a global C
//!   symbol, and one named like a C library function (`write`) takes that
//!   function's place for the whole process, the runtime included.
//!
//! **Every target's files**, `_windows.kh` beside `_linux.kh`, not only the
//! host's: the lockfile is committed, and a reach that depended on the
//! machine would refuse on one operating system what another approved.
//!
//! # What it does not see
//!
//! The current time to the second, which `Connection::over` and
//! `Connection::holding` read from the real clock for the `Date` header of
//! each response. Nor anything a dependency does with a closure its caller
//! handed it, which runs the caller's code.
//!
//! # What it costs
//!
//! Every file of every dependency read and parsed once more, after the
//! resolution, and no type checking: imports and declarations are syntax.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use khora_syntax::ast::{self, AstNode};
use khora_syntax::{SyntaxKind, SyntaxNode};

use crate::compilation::{is_bin_dir, module_belongs_to};
use crate::{Lockfile, Resolution};

/// The modules whose every import is raw network.
const NETWORK: [&str; 2] = ["std::net::socket", "std::net::tls"];

/// Where an item was found: a file, and the one-based line and column.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Place {
    /// The file.
    pub file: PathBuf,
    /// One-based.
    pub line: usize,
    /// One-based, in characters.
    pub column: usize,
}

impl fmt::Display for Place {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}:{}", self.file.display(), self.line, self.column)
    }
}

/// One package's reach: each item, with the first place it was found.
///
/// The item text is what the lockfile records; the place is only for the
/// message, which is why it is not in the lockfile -- a line number would
/// make every edit above an import a lockfile change.
pub type Reach = BTreeMap<String, Place>;

/// The reach of every package `resolution` hands the compiler, by name.
pub fn of(resolution: &Resolution) -> Result<BTreeMap<String, Reach>> {
    let program = Program::read(resolution)?;
    let closed = program.closure();
    let mut out = BTreeMap::new();
    for package in &resolution.packages {
        out.insert(package.name.clone(), program.reach_of(&package.name, &closed));
    }
    Ok(out)
}

/// What a command means to do with reach that differs from the lockfile's.
#[derive(Debug, Clone, Copy)]
pub enum Approval<'a> {
    /// A build, and `khora install`: record a package new to the lockfile,
    /// record what is missing from a lockfile written before reach was, record
    /// what shrank, and refuse what grew.
    Build {
        /// `--locked`: write nothing.
        locked: bool,
    },
    /// `khora approve <name>...`: record these, leave the rest alone.
    Packages(&'a [String]),
    /// `khora approve --all`: record every package.
    All,
}

/// One package whose reach was written down, and how it moved.
#[derive(Debug, Clone)]
pub struct Recorded {
    /// The package.
    pub name: String,
    /// What it reaches that was not approved before, with where.
    pub added: Vec<(String, Place)>,
    /// What was approved before and it no longer reaches.
    pub removed: Vec<String>,
    /// Why it was written.
    pub why: Why,
}

/// Why a package's reach was written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Why {
    /// The package is new to the lockfile, so there was nothing to compare
    /// what it reaches with.
    New,
    /// The lockfile was written before reach was recorded.
    NotRecorded,
    /// `khora approve`.
    Approved,
}

/// What [`settle`] did.
#[derive(Debug, Clone, Default)]
pub struct Settled {
    /// Packages whose record was written or rewritten, for the caller to
    /// show. A record that only shrank during a build is written and not
    /// listed: shrinking is not news.
    pub recorded: Vec<Recorded>,
    /// Packages with no record that `--locked` kept from getting one.
    pub unrecorded: Vec<String>,
    /// What the lockfile becomes in this toolchain's format, **not written**:
    /// the caller writes it to [`Resolution::lock_path`] when its command
    /// succeeds, and `recorded` is true from then on.
    ///
    /// What this prevents: a toolchain somebody is only trying locking the
    /// one they had out of the project. An older toolchain refuses this
    /// format, a first check with a newer one usually fails, and after it
    /// moving the pin back was not enough to go back. Waiting costs nothing
    /// that is held: every commit is pinned already, and until it is written
    /// each run records the same thing again.
    ///
    /// `None` when there is nothing to say in the new format. Its number
    /// protects `version` and `reach` from a toolchain that would drop them,
    /// and a lockfile with neither has nothing to protect.
    pub upgrade: Option<Lockfile>,
}

/// Compares each package's reach with `khora.lock`, records what `approval`
/// allows, and refuses a build whose dependency reaches more than was
/// approved.
///
/// **A package already in the lockfile is held to what was approved, however
/// it was resolved this time** -- an edited `rev`, a parent that moved it, a
/// new `subdir`, `khora install`. Choosing a version is not reading what it
/// reaches, and a rule that approved every re-resolution would refuse only
/// path dependencies in practice, since a git dependency's code changes only
/// with a new commit. A package new to the lockfile has nothing to compare
/// with, and is recorded and shown.
///
/// **A missing record means "written before reach was recorded" only when no
/// entry has one.** Next to recorded entries it is a deleted line, held to
/// nothing approved, and under `--locked` an error: otherwise deleting it in
/// a review would turn the check off for that package for good.
///
/// **A refusal approves nothing.** It still writes the records of packages
/// new to the lockfile, which the resolution has already added: left without
/// one next to recorded entries, they would be held to nothing approved and
/// refused next time without ever having been shown. The resolution's own
/// write -- a new commit for an edited `rev` -- has already happened, so the
/// next build refuses the same way until the growth is approved.
pub fn settle(resolution: &Resolution, approval: Approval<'_>) -> Result<Settled> {
    let reach = of(resolution)?;
    let mut lockfile = resolution.lockfile.clone();
    let mut settled = Settled::default();
    let mut grew: Vec<(String, Vec<(String, Place)>)> = Vec::new();
    let locked = matches!(approval, Approval::Build { locked: true });

    if let Approval::Packages(names) = approval {
        for name in names {
            if !reach.contains_key(name) {
                let known: Vec<&str> = reach.keys().map(String::as_str).collect();
                if known.is_empty() {
                    bail!("`{name}` is not a dependency here: this package has none");
                }
                bail!("`{name}` is not a dependency here. Its dependencies: {}", known.join(", "));
            }
        }
    }

    // A lockfile from before reach was recorded has no record anywhere; one
    // with records somewhere has had this one deleted. New entries do not
    // count either way: the resolution has only just written them.
    let recorded_before = resolution
        .packages
        .iter()
        .filter(|p| !p.new_to_lock)
        .any(|p| resolution.lockfile.get(&p.name).is_some_and(|e| e.reach.is_some()));

    for package in &resolution.packages {
        let Some(found) = reach.get(&package.name) else { continue };
        let Some(entry) = lockfile.packages.iter_mut().find(|p| p.name == package.name) else {
            continue;
        };
        let now: Vec<String> = found.keys().cloned().collect();
        let added = |approved: &[String]| -> Vec<(String, Place)> {
            found.iter().filter(|(item, _)| !approved.contains(item)).map(|(i, p)| (i.clone(), p.clone())).collect()
        };
        let removed = |approved: &[String]| -> Vec<String> {
            approved.iter().filter(|item| !found.contains_key(*item)).cloned().collect()
        };
        let named = match approval {
            Approval::Build { .. } => false,
            Approval::Packages(names) => names.contains(&package.name),
            Approval::All => true,
        };
        let before = entry.reach.clone();
        match (package.new_to_lock, named, before) {
            // Nothing to compare with, whichever command resolved it.
            (true, false, _) => {
                settled.recorded.push(Recorded {
                    name: package.name.clone(),
                    added: added(&[]),
                    removed: Vec::new(),
                    why: Why::New,
                });
                entry.reach = Some(now);
            }
            (_, true, before) => {
                let approved = before.unwrap_or_default();
                settled.recorded.push(Recorded {
                    name: package.name.clone(),
                    added: added(&approved),
                    removed: removed(&approved),
                    why: Why::Approved,
                });
                entry.reach = Some(now);
            }
            // `khora approve` of other packages leaves this one alone, unless
            // nothing is recorded yet: the record it is about to write would
            // make this one's absence read as a record somebody deleted.
            (false, false, _) if recorded_before && !matches!(approval, Approval::Build { .. }) => {}
            (false, false, None) if !recorded_before => {
                settled.recorded.push(Recorded {
                    name: package.name.clone(),
                    added: added(&[]),
                    removed: Vec::new(),
                    why: Why::NotRecorded,
                });
                entry.reach = Some(now);
            }
            (false, false, None) if locked => bail!(
                "`{}` has no `reach` in {}, and the other entries do: a record was deleted, \
                 and `--locked` says not to write one. Run `khora approve {}` and commit the \
                 result",
                package.name,
                lock_name(&resolution.lock_path),
                package.name
            ),
            (false, false, approved) => {
                let approved = approved.unwrap_or_default();
                let more = added(&approved);
                if more.is_empty() {
                    entry.reach = Some(now);
                } else {
                    grew.push((package.name.clone(), more));
                }
            }
        }
    }

    if !grew.is_empty() {
        if !locked {
            let mut partial = resolution.lockfile.clone();
            for package in resolution.packages.iter().filter(|p| p.new_to_lock) {
                let recorded = lockfile.get(&package.name).and_then(|e| e.reach.clone());
                if let Some(entry) = partial.packages.iter_mut().find(|p| p.name == package.name) {
                    entry.reach = recorded;
                }
            }
            if partial != resolution.lockfile {
                write(&partial, &resolution.lock_path)?;
            }
        }
        bail!("{}", refusal(&grew, resolution));
    }

    if resolution.upgrade && matches!(approval, Approval::Build { .. }) {
        lockfile.normalize();
        let gains = lockfile.packages.iter().any(|p| p.version.is_some() || p.reach.is_some());
        settled.upgrade = gains.then_some(lockfile);
        return Ok(settled);
    }

    if lockfile != resolution.lockfile {
        if locked {
            settled.unrecorded = settled.recorded.drain(..).map(|r| r.name).collect();
            return Ok(settled);
        }
        write(&lockfile, &resolution.lock_path)?;
    }
    Ok(settled)
}

fn write(lockfile: &Lockfile, path: &Path) -> Result<()> {
    let mut sorted = lockfile.clone();
    sorted.normalize();
    sorted.write(path)
}

fn lock_name(lock_path: &Path) -> String {
    lock_path.file_name().map_or_else(|| lock_path.display().to_string(), |n| n.to_string_lossy().into_owned())
}

/// The chain of packages that pulled `name` in, root first: `app -> a -> b`.
///
/// Through the first package that asked for each, which is enough to say
/// why it is here; `khora why` lists every reason.
fn pulled_in(resolution: &Resolution, name: &str) -> Vec<String> {
    let mut chain = vec![name.to_string()];
    let mut here = name.to_string();
    while let Some(holder) = resolution
        .packages
        .iter()
        .find(|p| p.name == here)
        .and_then(|p| p.requested_by.iter().min().cloned())
    {
        if chain.contains(&holder) {
            break;
        }
        chain.push(holder.clone());
        here = holder;
    }
    chain.reverse();
    chain
}

/// The message for a build whose dependencies reach more than was approved.
fn refusal(grew: &[(String, Vec<(String, Place)>)], resolution: &Resolution) -> String {
    let lock = lock_name(&resolution.lock_path);
    let mut out = String::new();
    for (name, items) in grew {
        // A dependency of a dependency is one the reader may never have
        // named: say what pulled it in.
        let chain = pulled_in(resolution, name);
        let via = if chain.len() > 2 { format!(" (pulled in by {})", chain.join(" -> ")) } else { String::new() };
        out.push_str(&format!("`{name}`{via} reaches more than {lock} approved:\n"));
        let width = items.iter().map(|(item, _)| item.len()).max().unwrap_or(0);
        for (item, place) in items {
            out.push_str(&format!("  {item:width$}  {place}\n"));
        }
    }
    let names: Vec<&str> = grew.iter().map(|(name, _)| name.as_str()).collect();
    out.push_str(&format!(
        "A dependency reaching further is a change to review, like a new dependency. \
         Read what changed, then approve it:\n    khora approve {}",
        names.join(" ")
    ));
    out
}

/// One resolved name in a file: something that reaches the machine, or a
/// declaration of a module.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum Named {
    Held(Authority),
    Declared { module: String, name: String },
}

/// What a name can reach the machine through: a capability, or a port to
/// bind, which `Net` in a row does not tell from dialing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum Authority {
    Capability(&'static str),
    Listen,
}

impl fmt::Display for Authority {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Authority::Capability(effect) => write!(f, "capability {effect}"),
            Authority::Listen => f.write_str("listen"),
        }
    }
}

/// One import declaration.
struct Import {
    module: String,
    /// `(declared, local)` for each item.
    ///
    /// A glob, `import a::b::*;`, is refused by the parser, so a program that
    /// built has none to count.
    items: Vec<(String, String)>,
    place: Place,
}

/// One top-level declaration's name and the type names its interface writes.
struct Declaration {
    name: String,
    mentions: Vec<String>,
}

/// One file of one package.
struct File {
    package: String,
    module: String,
    imports: Vec<Import>,
    declarations: Vec<Declaration>,
    /// `extern <symbol>` and `export <symbol>`, with where.
    externs: Vec<(String, Place)>,
}

/// Every dependency's files, read for what reach needs.
struct Program {
    files: Vec<File>,
    /// Package names, longest first, for finding which package a module is in.
    packages: Vec<String>,
}

impl Program {
    fn read(resolution: &Resolution) -> Result<Program> {
        let mut files = Vec::new();
        for package in &resolution.packages {
            let mut paths = Vec::new();
            walk(&package.directory, &mut paths)?;
            paths.sort();
            for path in paths {
                let text = std::fs::read_to_string(&path)
                    .with_context(|| format!("reading {}", path.display()))?;
                let parsed = khora_syntax::parse(&text).source_file();
                let module = parsed.module().and_then(|m| m.path()).map(|p| p.text_path());
                if !module_belongs_to(module.as_deref(), &package.name) {
                    continue;
                }
                files.push(File::read(&package.name, module.unwrap_or_default(), &parsed, &path, &text));
            }
        }
        let mut packages: Vec<String> = resolution.packages.iter().map(|p| p.name.clone()).collect();
        packages.sort_by_key(|name| std::cmp::Reverse(name.len()));
        Ok(Program { files, packages })
    }

    /// The package that owns `module`, if a dependency does.
    fn package_of(&self, module: &str) -> Option<&str> {
        let dotted = module.replace("::", ".");
        self.packages
            .iter()
            .find(|name| dotted == **name || dotted.starts_with(&format!("{name}.")))
            .map(String::as_str)
    }

    /// What a name written in `file` refers to.
    fn resolve(&self, file: &File, local: &str) -> Option<Named> {
        if file.declarations.iter().any(|d| d.name == local) {
            return Some(Named::Declared { module: file.module.clone(), name: local.to_string() });
        }
        for import in &file.imports {
            if let Some((declared, _)) = import.items.iter().find(|(_, l)| l == local) {
                return Some(named(&import.module, declared));
            }
        }
        None
    }

    /// What each dependency declaration's interface reaches, directly or
    /// through the declarations it names in turn.
    ///
    /// Iterated to a fixed point rather than walked: declarations may name
    /// each other in a cycle (`type List = Cons(Int, List) | Nil`), and a
    /// fixed point of a union over a finite set has no cycle problem.
    fn closure(&self) -> HashMap<(String, String), BTreeSet<Authority>> {
        let mut edges: HashMap<(String, String), Vec<Named>> = HashMap::new();
        for file in &self.files {
            for declaration in &file.declarations {
                let key = (file.module.clone(), declaration.name.clone());
                let named = edges.entry(key).or_default();
                named.extend(declaration.mentions.iter().filter_map(|m| self.resolve(file, m)));
            }
        }
        let mut held: HashMap<(String, String), BTreeSet<Authority>> =
            edges.keys().map(|key| (key.clone(), BTreeSet::new())).collect();
        loop {
            let mut grew = false;
            for (key, named) in &edges {
                let mut more = BTreeSet::new();
                for target in named {
                    match target {
                        Named::Held(authority) => {
                            more.insert(*authority);
                        }
                        Named::Declared { module, name } => {
                            if let Some(found) = held.get(&(module.clone(), name.clone())) {
                                more.extend(found.iter().copied());
                            }
                        }
                    }
                }
                let into = held.get_mut(key).expect("every key was seeded");
                let before = into.len();
                into.extend(more);
                grew |= into.len() != before;
            }
            if !grew {
                return held;
            }
        }
    }

    /// One package's reach.
    fn reach_of(&self, package: &str, closed: &HashMap<(String, String), BTreeSet<Authority>>) -> Reach {
        let mut reach = Reach::new();
        let mut note = |item: String, place: &Place| {
            reach.entry(item).or_insert_with(|| place.clone());
        };
        for file in self.files.iter().filter(|f| f.package == package) {
            for import in &file.imports {
                if NETWORK.contains(&import.module.as_str()) {
                    note(format!("network {}", import.module), &import.place);
                }
                // A declaration of the package's own is counted where that
                // declaration's file imports what it names.
                let other = self.package_of(&import.module).filter(|owner| *owner != package);
                let mut held: BTreeSet<Authority> = BTreeSet::new();
                for (declared, _) in &import.items {
                    if let Some(authority) = authority(&import.module, declared) {
                        held.insert(authority);
                    } else if other.is_some() {
                        if let Some(found) = closed.get(&(import.module.clone(), declared.clone())) {
                            held.extend(found.iter().copied());
                        }
                    }
                }
                for authority in held {
                    note(authority.to_string(), &import.place);
                }
            }
            for (item, place) in &file.externs {
                note(item.clone(), place);
            }
        }
        reach
    }
}

impl File {
    fn read(package: &str, module: String, parsed: &ast::SourceFile, path: &Path, text: &str) -> File {
        let place = |node: &SyntaxNode, keyword: SyntaxKind| {
            let at = node
                .children_with_tokens()
                .filter_map(|it| it.into_token())
                .find(|t| t.kind() == keyword)
                .map_or_else(|| node.text_range().start(), |t| t.text_range().start());
            let (line, column) = line_and_column(text, usize::from(at));
            Place { file: path.to_path_buf(), line, column }
        };

        let mut imports = Vec::new();
        for import in parsed.imports() {
            let Some(module) = import.path().map(|p| p.text_path()) else { continue };
            let items = import
                .items()
                .filter_map(|item| {
                    let declared = item.name()?.ident()?;
                    let local = item.alias().and_then(|a| a.ident()).unwrap_or_else(|| declared.clone());
                    Some((declared, local))
                })
                .collect();
            imports.push(Import { module, items, place: place(import.syntax(), SyntaxKind::IMPORT_KW) });
        }

        let mut declarations: Vec<Declaration> = Vec::new();
        let mut externs = Vec::new();
        for declaration in parsed.decls() {
            let name = match &declaration {
                ast::Decl::Type(d) => d.name().and_then(|n| n.ident()),
                ast::Decl::Trait(d) => d.name().and_then(|n| n.ident()),
                ast::Decl::Effect(d) => d.name().and_then(|n| n.ident()),
                ast::Decl::Row(d) => d.name().and_then(|n| n.ident()),
                ast::Decl::Fn(d) => {
                    if d.is_extern() {
                        if let Some(symbol) = d.name().and_then(|n| n.ident()) {
                            // With a body it is a definition under a C name,
                            // global in the executable: it takes the place
                            // of the library function of that name for every
                            // caller, the runtime included.
                            let kind = if d.body().is_none() { "extern" } else { "export" };
                            let item = format!("{kind} {symbol}");
                            externs.push((item, place(d.syntax(), SyntaxKind::EXTERN_KW)));
                        }
                    }
                    d.name().and_then(|n| n.ident())
                }
                // An impl's method can hand out only a capability its type
                // holds, and what the type holds is in its fields, counted
                // with the type. A context's bindings are expressions, and a
                // test or bench has no interface anybody else can name. A
                // constant of a capability's type would have to be made by
                // the package, which the forging rule refuses in a dependency.
                ast::Decl::Impl(_)
                | ast::Decl::Context(_)
                | ast::Decl::Test(_)
                | ast::Decl::Bench(_)
                | ast::Decl::Const(_) => None,
            };
            let Some(name) = name else { continue };
            let mut mentions = Vec::new();
            interface_types(declaration.syntax(), &mut mentions);
            match declarations.iter_mut().find(|d| d.name == name) {
                Some(existing) => existing.mentions.extend(mentions),
                None => declarations.push(Declaration { name, mentions }),
            }
        }

        File { package: package.to_string(), module, imports, declarations, externs }
    }
}

/// The first segment of every type path under `node`, without entering a
/// body: an interface is what another package can see and name.
fn interface_types(node: &SyntaxNode, out: &mut Vec<String>) {
    for child in node.children() {
        if child.kind() == SyntaxKind::BLOCK || ast::Expr::can_cast(child.kind()) {
            continue;
        }
        if let Some(path) = ast::PathType::cast(child.clone()) {
            if let Some(first) = path.path().and_then(|p| p.segments().next()).and_then(|s| s.ident()) {
                out.push(first);
            }
        }
        interface_types(&child, out);
    }
}

/// What `module::name` reaches the machine through, if it is a capability
/// the forging rule lists or an item that binds a port.
fn authority(module: &str, name: &str) -> Option<Authority> {
    if let Some(c) = khora_types::CONSTRUCTORS.iter().find(|c| c.module == module && c.effect == name) {
        return Some(Authority::Capability(c.effect));
    }
    khora_types::LISTENERS.iter().any(|l| l.module == module && l.item == name).then_some(Authority::Listen)
}

fn named(module: &str, declared: &str) -> Named {
    match authority(module, declared) {
        Some(authority) => Named::Held(authority),
        None => Named::Declared { module: module.to_string(), name: declared.to_string() },
    }
}

/// Every `.kh` file of a package's tree, for every target.
///
/// The compilation's walk, without its target filter, for the reason in the
/// module comment.
fn walk(dir: &Path, out: &mut Vec<PathBuf>) -> Result<()> {
    for entry in std::fs::read_dir(dir).with_context(|| format!("reading {}", dir.display()))? {
        let path = entry?.path();
        if path.is_dir() {
            let skipped = path.file_name().is_some_and(|n| n == "build" || n == "target" || n == ".git")
                || khora_manifest::staging::is_staging(&path);
            if skipped || path.join("khora.toml").is_file() || is_bin_dir(&path) || khora_manifest::leads_out(&path) {
                continue;
            }
            walk(&path, out)?;
        } else if path.extension().is_some_and(|e| e == "kh") {
            out.push(path);
        }
    }
    Ok(())
}

/// The one-based line and column of byte `offset` in `text`.
fn line_and_column(text: &str, offset: usize) -> (usize, usize) {
    let before = &text[..offset.min(text.len())];
    let line = before.matches('\n').count() + 1;
    let start = before.rfind('\n').map_or(0, |at| at + 1);
    (line, before[start..].chars().count() + 1)
}

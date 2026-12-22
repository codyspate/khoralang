//! `khora new`, `khora why`, `khora graph`, `khora approve`, `khora tree`.
//!
//! Small commands, each the answer to a question people ask constantly
//! in a monorepo and currently answer by reading files. Roadmap 14.21.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use khora_manifest::Manifest;

/// Whether a manifest above `directory` already says which Khora to use.
///
/// `khora_toolchain::pinned_version` walks up from a path to the nearest pin,
/// which is the same walk every command does, so asking it is asking the
/// question the way it will actually be answered. `directory` does not exist as
/// a package yet when this is called for the first time -- it has an empty
/// `khora.toml` and nothing else -- and an empty manifest contributes no pin, so
/// the walk passes straight over it to the workspace above.
///
/// **Made absolute first, because the walk cannot climb out of a relative
/// path.** `khora new packages/member` hands this `packages/member`, whose
/// ancestors are `packages` and then the empty path, which has no parent -- so
/// the walk ended two directories below the workspace root and reported that
/// nothing above pinned anything.
///
/// **And started at the parent, because `directory` already holds a manifest
/// and it is a lie.** The scaffold writes an empty `khora.toml` first, so that
/// `packages/*` matches the directory and the membership question below has
/// something to answer. Inside a workspace that empty file does not load -- the
/// root lists it as a member and it declares no package -- and a manifest that
/// does not load stops the walk, because a manifest that cannot be read has not
/// said it has no pin. So the walk stopped at the placeholder, every one of
/// these scaffolds decided nothing above it pinned anything, and every member
/// got its own copy of the root's pin. Above means above.
fn pinned_above(directory: &Path) -> bool {
    let absolute = match std::env::current_dir() {
        Ok(cwd) => cwd.join(directory),
        Err(_) => directory.to_path_buf(),
    };
    let Some(above) = absolute.parent() else { return false };
    khora_toolchain::pinned_version(above).is_some()
}

/// Scaffolds a package at `directory`.
///
/// **The manifest it writes depends on where it lands.** Inside a workspace
/// that supplies a shared version, the new member says `version.workspace =
/// true`, because a scaffold that writes `version = "0.1.0"` into a monorepo
/// where every other member inherits one has quietly created the drift the
/// inheritance existed to prevent.
pub fn new(directory: &Path, library: bool) -> Result<()> {
    if directory.exists() && std::fs::read_dir(directory).is_ok_and(|mut d| d.next().is_some()) {
        bail!("{} already exists and is not empty", directory.display());
    }
    let name = directory
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .filter(|n| !n.is_empty() && n != ".")
        .with_context(|| format!("{} does not name a package", directory.display()))?;
    if !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
        bail!(
            "`{name}` is not a package name: a module path is made of identifiers, so letters, \
             digits and underscores. Rename the directory, or make one that is named for the \
             package"
        );
    }

    std::fs::create_dir_all(directory.join("src"))
        .with_context(|| format!("creating {}", directory.display()))?;
    // An empty manifest first, so that the membership question below has
    // something to answer. `packages/*` matches directories *with* a
    // `khora.toml`, deliberately -- see `khora_manifest::workspace` -- so a
    // directory that does not have one yet is not a member yet either.
    std::fs::write(directory.join("khora.toml"), "")
        .with_context(|| format!("creating {}", directory.join("khora.toml").display()))?;

    let shared = shared_fields(directory);
    let mut manifest = format!("[package]\nname = \"{name}\"\n");
    manifest.push_str(if shared.version { "version.workspace = true\n" } else { "version = \"0.1.0\"\n" });
    if library {
        manifest.push_str(
            "# Offered for other people to depend on. Absent means no.\npublish = true\n",
        );
    }
    // **Which Khora builds this, written into the first manifest anybody
    // sees.** A pin is required, and the version to write is the one doing the
    // writing: a scaffold that guessed would be wrong the first time somebody
    // ran an older `khora new`, and one that wrote a channel would hand a
    // newcomer a project that builds differently on their colleague's machine.
    //
    // Not written when a manifest above already pins one. The pin is found by
    // walking up, so a member that repeats it has said the same thing twice and
    // created somewhere for the two to disagree.
    if !pinned_above(directory) {
        manifest.push_str(&format!(
            "\n# Which Khora builds this project. Required.\n[toolchain]\nversion = \"{}\"\n",
            khora_toolchain::RUNNING,
        ));
    }
    if shared.fmt {
        manifest.push_str("\n[fmt]\nworkspace = true\n");
    }
    if shared.lints {
        manifest.push_str("\n[lints]\nworkspace = true\n");
    } else {
        // **A dropped `Result` is a failure nobody hears about, so a new
        // project refuses one.** `warn` is the default for code that predates
        // the lint; a project started here has none, and this is the one
        // place to set the level before there is. Not written where the
        // workspace decides the lints, for the reason the pin is not.
        manifest.push_str(
            "\n# A `Result` nobody looks at hides its failure. `let _ =` says it was \
             considered.\n[lints]\ndiscarded-result = \"deny\"\n",
        );
    }
    std::fs::write(directory.join("khora.toml"), manifest)
        .with_context(|| format!("writing {}", directory.join("khora.toml").display()))?;

    let (file, source) = if library {
        (
            "lib.kh",
            // **The package's own name, not `name::lib`.** The module path is
            // what a consumer writes, and `module semver::lib` makes them
            // write `import semver::lib::{..}` -- naming a file that is an
            // artifact of this scaffold rather than anything about the
            // library. `module semver` gives them `import semver::{..}`,
            // which is the import every doc page and every README writes.
            // Both forms check clean, so nothing enforced this and the
            // generated one was simply the worse default.
            format!("module {name};\n\n/// What this package offers.\npub fn hello() -> String {{\n  \"hello from {name}\"\n}}\n"),
        )
    } else {
        (
            "main.kh",
            format!("module {name}::main;\n\npub fn main() -> Int {{\n  0\n}}\n"),
        )
    };
    std::fs::write(directory.join("src").join(file), source)
        .with_context(|| format!("writing src/{file}"))?;

    // **What a build leaves beside the source, which nothing told anybody.**
    // **One line, because the output has one home.** This used to be four
    // patterns -- `src/*.exe`, `src/*.o`, `src/*.pdb`, `src/*.ll` -- naming
    // the things a build left among the sources, and every one of them was a
    // symptom rather than a rule: a compiled program landed in `src/` beside
    // the `.kh` it came from, so the first `git status` after a first build
    // listed files nobody recognized. `khora build` writes into `build/` now,
    // and one directory is the whole of what a package does not track.
    //
    // Written by the scaffold rather than documented, because a rule about a
    // directory belongs in a file rather than in a paragraph somebody has to
    // find and copy.
    //
    // Not overwritten if one is already there: `khora new` refuses a directory
    // that is not empty, so there cannot be one -- but that is `new`'s rule to
    // change and not this line's to depend on.
    let ignore = "# Where `khora build`, `khora test` and `khora bench` put what they make.\n\
                  build/\n";
    let ignore_path = directory.join(".gitignore");
    if !ignore_path.exists() {
        std::fs::write(&ignore_path, ignore)
            .with_context(|| format!("writing {}", ignore_path.display()))?;
    }

    println!("created {} ({})", directory.display(), if library { "library" } else { "program" });
    println!("  khora.toml");
    println!("  src/{file}");
    println!("  .gitignore");
    // **A note about what listing buys, not a warning that something is
    // wrong.** The old wording -- "does not list this directory. Add it to
    // `members`." -- read as an error, and the first thing a newcomer did was
    // go and edit a file. Nothing was broken: `khora build`, `khora check`,
    // `khora test` and `khora run` all take a path and all work on a package
    // the workspace has never heard of. What membership changes is whether the
    // *workspace-wide* commands sweep it up, which is a choice rather than a
    // repair, so the line says which choice it is.
    match enclosing_root(directory) {
        Some(root) if !lists(&root, directory) => {
            println!(
                "\nThis package works as it is. Add it to `members` in {} to have \n\
                 the workspace's own commands include it.",
                root.join("khora.toml").display()
            );
        }
        Some(_) => println!("\nAlready covered by the workspace's `members`."),
        None => {}
    }
    Ok(())
}

/// Which fields the enclosing workspace root offers to share.
struct Shared {
    version: bool,
    fmt: bool,
    lints: bool,
}

fn shared_fields(directory: &Path) -> Shared {
    let none = Shared { version: false, fmt: false, lints: false };
    let Some(root) = enclosing_root(directory) else { return none };
    let Ok(parsed) = Manifest::load(&root.join("khora.toml")) else { return none };
    let Some(table) = parsed.manifest.workspace else { return none };
    // Only offered if the directory really is a member: a scaffold that writes
    // `version.workspace = true` somewhere the root does not list produces a
    // manifest that does not load.
    if !lists(&root, directory) {
        return none;
    }
    let package = table.package.unwrap_or_default();
    Shared {
        version: package.version.is_some(),

        fmt: table.fmt.is_some(),
        lints: !table.lints.is_empty(),
    }
}

/// Explains why `name` is in the build.
///
/// A chain from something the workspace declares down to the package asked
/// about, because "`postgres` is here" is not the question — "who wants it" is.
pub fn why(path: &Path, name: &str) -> Result<()> {
    let store = khora_pkg::Store::open()?;
    let manifest = manifest_of(path)?;
    let resolution = khora_pkg::resolve(&manifest, &store, crate::locked_requested())?;

    let mut askers: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for package in &resolution.packages {
        askers
            .insert(package.name.as_str(), package.requested_by.iter().map(String::as_str).collect());
    }

    let Some(target) = resolution.packages.iter().find(|p| p.name == name) else {
        let known: Vec<&str> = resolution.packages.iter().map(|p| p.name.as_str()).collect();
        if known.is_empty() {
            bail!("nothing in this build depends on anything, so `{name}` is not here either");
        }
        bail!("`{name}` is not in this build. What is: {}", known.join(", "));
    };

    match &target.version {
        Some(version) => println!("{} {version} ({})", target.name, target.source),
        None => println!("{} ({})", target.name, target.source),
    }
    // Every path back, breadth-first, so the shortest explanation comes first.
    // A package reached three ways has three reasons and printing one of them
    // is how somebody removes a dependency and finds it still there.
    let mut printed = BTreeSet::new();
    let mut queue: Vec<Vec<&str>> = vec![vec![name]];
    while let Some(chain) = queue.pop() {
        let here = *chain.last().expect("a non-empty chain");
        match askers.get(here) {
            Some(holders) if !holders.is_empty() => {
                for holder in holders {
                    if chain.contains(holder) {
                        continue;
                    }
                    let mut longer = chain.clone();
                    longer.push(holder);
                    queue.push(longer);
                }
            }
            // Nobody in `packages` asked for it, so whoever did is a member or
            // the root: the end of the chain.
            _ => {
                let mut readable: Vec<&str> = chain.clone();
                readable.reverse();
                let line = readable.join(" -> ");
                if printed.insert(line.clone()) {
                    println!("  {line}");
                }
            }
        }
    }
    Ok(())
}

/// Draws the member graph.
pub fn graph(path: &Path, members: Option<&[PathBuf]>, dot: bool) -> Result<()> {
    let store = khora_pkg::Store::open()?;
    let subjects: Vec<PathBuf> = match members {
        Some(members) => members.to_vec(),
        None => vec![path.to_path_buf()],
    };

    let mut rows: Vec<(String, Vec<String>)> = Vec::new();
    for subject in &subjects {
        let manifest = subject.join("khora.toml");
        if !manifest.is_file() {
            continue;
        }
        let name = match Manifest::load(&manifest) {
            Ok(parsed) => parsed
                .manifest
                .package()
                .map(|p| p.name.clone())
                .unwrap_or_else(|| subject.display().to_string()),
            Err(why) => bail!("{why}"),
        };
        let resolution = khora_pkg::resolve(&manifest, &store, crate::locked_requested())?;
        // Direct dependencies only. The transitive set is what `khora why`
        // answers one package at a time; a graph that drew every edge would be
        // unreadable at exactly the size where somebody needs one.
        let direct: Vec<String> = resolution
            .packages
            .iter()
            .filter(|package| package.requested_by.contains(&name))
            .map(|package| package.name.clone())
            .collect();
        rows.push((name, direct));
    }

    if dot {
        println!("digraph khora {{");
        println!("  rankdir=LR;");
        for (name, direct) in &rows {
            println!("  {:?};", name);
            for to in direct {
                println!("  {:?} -> {:?};", name, to);
            }
        }
        println!("}}");
        return Ok(());
    }

    for (name, direct) in &rows {
        println!("{name}");
        for (at, to) in direct.iter().enumerate() {
            let last = at + 1 == direct.len();
            println!("{} {to}", if last { "└──" } else { "├──" });
        }
    }
    if rows.iter().all(|(_, direct)| direct.is_empty()) {
        println!("\nnothing depends on anything yet");
    }
    Ok(())
}

/// `khora approve`: records what the named dependencies reach, or every one.
///
/// **Prints what moved**, item by item, because the approval is only worth
/// what the person reading it took in: a command that said "approved" and
/// nothing else would be approving on their behalf.
pub fn approve(path: &Path, names: Option<&[String]>) -> Result<()> {
    crate::changes_the_lockfile("approve")?;
    let store = khora_pkg::Store::open()?;
    let manifest = manifest_of(path)?;
    let members = khora_manifest::read_workspace(&manifest).ok().flatten().map(|w| w.members).unwrap_or_default();
    if members.is_empty() {
        let resolution = khora_pkg::resolve(&manifest, &store, crate::locked_requested())?;
        let approval = match names {
            Some(names) => khora_pkg::reach::Approval::Packages(names),
            None => khora_pkg::reach::Approval::All,
        };
        print_approved(&khora_pkg::reach::settle(&resolution, approval)?);
        return Ok(());
    }

    // A workspace root has no dependencies of its own; its members' share
    // its lockfile, and `khora check` at the root names them as the root's.
    // A name no member depends on is refused before anything is written.
    if let Some(names) = names {
        let mut known: BTreeSet<String> = BTreeSet::new();
        for member in &members {
            let resolution = khora_pkg::resolve(&manifest_of(member)?, &store, crate::locked_requested())?;
            known.extend(resolution.packages.iter().map(|p| p.name.clone()));
        }
        let missing: Vec<&str> = names.iter().filter(|n| !known.contains(*n)).map(String::as_str).collect();
        if !missing.is_empty() {
            bail!("not a dependency of any member of this workspace: {}", missing.join(", "));
        }
    }
    // Each package once, at the first member that depends on it, so the
    // person approving reads each change once. Resolved again per member,
    // after the last one wrote, since they share the lockfile.
    let mut done: BTreeSet<String> = BTreeSet::new();
    for member in &members {
        let resolution = khora_pkg::resolve(&manifest_of(member)?, &store, crate::locked_requested())?;
        let wanted: Vec<String> = resolution
            .packages
            .iter()
            .map(|p| p.name.clone())
            .filter(|name| !done.contains(name) && names.is_none_or(|names| names.contains(name)))
            .collect();
        if wanted.is_empty() {
            continue;
        }
        print_approved(&khora_pkg::reach::settle(&resolution, khora_pkg::reach::Approval::Packages(&wanted))?);
        done.extend(wanted);
    }
    Ok(())
}

/// What an approval recorded, one package at a time: `+` for an item newly
/// approved, `-` for one it no longer reaches.
pub fn print_approved(settled: &khora_pkg::reach::Settled) {
    for recorded in &settled.recorded {
        // Not one that was named: filled in beside those that were.
        if recorded.why == khora_pkg::reach::Why::NotRecorded {
            println!("there was no record of what `{}` reaches, and now there is one:", recorded.name);
            for (item, place) in &recorded.added {
                println!("  + {item}  {place}");
            }
            if recorded.added.is_empty() {
                println!("  nothing");
            }
            continue;
        }
        if recorded.added.is_empty() && recorded.removed.is_empty() {
            println!("`{}`: nothing to approve, it reaches what was approved", recorded.name);
            continue;
        }
        println!("approved what `{}` reaches:", recorded.name);
        for (item, place) in &recorded.added {
            println!("  + {item}  {place}");
        }
        for item in &recorded.removed {
            println!("  - {item}");
        }
    }
    for name in &settled.unrecorded {
        println!("`{name}`: not recorded, because `--locked` says not to change the lockfile");
    }
}

/// `khora tree`: the dependency tree under a package, each package with what
/// it reaches.
///
/// Computed now, not read from the lockfile, so it shows what the next build
/// will hold the lockfile to; an item the lockfile has not approved is marked.
/// A package reached twice is drawn once, and named the second time.
pub fn tree(path: &Path) -> Result<()> {
    let store = khora_pkg::Store::open()?;
    let manifest = manifest_of(path)?;
    let Some(root) = Manifest::load(&manifest).map_err(|e| anyhow::anyhow!("{e}"))?.manifest.package else {
        bail!(
            "{} is a workspace root, which depends on nothing itself. Name a member: \
             `khora tree <member>`",
            manifest.display()
        );
    };
    let resolution = khora_pkg::resolve(&manifest, &store, crate::locked_requested())?;
    let reach = khora_pkg::reach::of(&resolution)?;

    println!("{}", root.name);
    let mut drawn = BTreeSet::new();
    branch(&resolution, &reach, &root.name, "", &mut drawn);
    Ok(())
}

/// Draws the packages `holder` asked for, under `prefix`.
fn branch(
    resolution: &khora_pkg::Resolution,
    reach: &BTreeMap<String, khora_pkg::reach::Reach>,
    holder: &str,
    prefix: &str,
    drawn: &mut BTreeSet<String>,
) {
    let mut children: Vec<&khora_pkg::Resolved> =
        resolution.packages.iter().filter(|p| p.requested_by.iter().any(|h| h == holder)).collect();
    children.sort_by(|a, b| a.name.cmp(&b.name));
    for (at, child) in children.iter().enumerate() {
        let last = at + 1 == children.len();
        let (fork, under) = if last { ("└── ", "    ") } else { ("├── ", "│   ") };
        if !drawn.insert(child.name.clone()) {
            println!("{prefix}{fork}{}  (above)", child.name);
            continue;
        }
        let entry = resolution.lockfile.get(&child.name);
        println!("{prefix}{fork}{}  {}", child.name, source_of(entry));
        let approved = entry.and_then(|e| e.reach.as_ref());
        for item in reach.get(&child.name).into_iter().flat_map(|r| r.keys()) {
            let mark = match approved {
                None => "  (not recorded)",
                Some(items) if !items.contains(item) => "  (not approved)",
                Some(_) => "",
            };
            println!("{prefix}{under}  {item}{mark}");
        }
        branch(resolution, reach, &child.name, &format!("{prefix}{under}"), drawn);
    }
}

/// Where a package comes from, as the lockfile records it: the version
/// first for one a `version` requirement selected.
fn source_of(entry: Option<&khora_pkg::LockedPackage>) -> String {
    let Some(entry) = entry else { return String::new() };
    match (entry.source.as_str(), &entry.url, &entry.path) {
        ("git", Some(url), inner) => {
            let short = || entry.revision.as_ref().map(|r| r.chars().take(12).collect::<String>());
            let inner = inner.as_ref().map(|i| format!(" in {i}")).unwrap_or_default();
            match &entry.version {
                Some(version) => format!("{version}  git {url}{inner} at {}", short().unwrap_or_default()),
                None => format!("git {url}{inner} at {}", entry.rev.clone().or_else(short).unwrap_or_default()),
            }
        }
        (_, _, Some(path)) => format!("path {path}"),
        (source, _, None) => source.to_string(),
    }
}

/// The manifest governing `path`.
fn manifest_of(path: &Path) -> Result<PathBuf> {
    let candidate = if path.is_dir() { path.join("khora.toml") } else { path.to_path_buf() };
    if candidate.is_file() {
        return Ok(candidate);
    }
    bail!("no `khora.toml` at {}", path.display())
}

/// The nearest workspace root above `directory`, including one at it.
fn enclosing_root(directory: &Path) -> Option<PathBuf> {
    khora_manifest::enclosing(directory).map(|found| found.root)
}

fn lists(root: &Path, directory: &Path) -> bool {
    khora_manifest::read_workspace(&root.join("khora.toml"))
        .ok()
        .flatten()
        .is_some_and(|found| found.members.iter().any(|member| same(member, directory)))
}

fn same(left: &Path, right: &Path) -> bool {
    match (left.canonicalize(), right.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => left == right,
    }
}

//! `khora new`, `khora why`, `khora graph`, `khora approve`, `khora tree`.
//!
//! Small commands, each the answer to a question people ask constantly
//! in a monorepo and currently answer by reading files. Roadmap 14.21.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use khora_manifest::staging::{self, Staging};
use khora_manifest::Manifest;

/// Whether a manifest above `directory` already says which Khora to use.
///
/// `khora_toolchain::pinned_version` walks up from a path to the nearest pin,
/// which is the same walk every command does, so asking it is asking the
/// question the way it will actually be answered.
///
/// **Made absolute first, because the walk cannot climb out of a relative
/// path.** `khora new packages/member` hands this `packages/member`, whose
/// ancestors are `packages` and then the empty path, which has no parent -- so
/// the walk ended two directories below the workspace root and reported that
/// nothing above pinned anything.
///
/// **And started at the parent**, because above means above, and `directory`
/// need not be there yet.
fn pinned_above(directory: &Path) -> bool {
    let absolute = match std::env::current_dir() {
        Ok(cwd) => cwd.join(directory),
        Err(_) => directory.to_path_buf(),
    };
    let Some(above) = absolute.parent() else { return false };
    khora_toolchain::pinned_version(above).is_some()
}

/// What `khora new` writes.
///
/// One value rather than two flags, so that a service that is also a library
/// is not a thing the code below can be asked for; clap refuses the pair.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// An empty `main`.
    Program,
    /// `--lib`: a `src/lib.kh`, and `publish = true`.
    Library,
    /// `--service`: the HTTP service in [`crate::service`].
    Service,
}

/// The package name for a directory called `spelled`.
///
/// **A hyphen becomes an underscore, and nothing else is changed.** `my-api`
/// was refused, which is how most directories and repositories are spelled,
/// and it has one obvious identifier. A dot, a space or a letter outside ASCII
/// does not, and a name somebody has to be told about twice is better chosen
/// by them. What the replacement gives is held to the same rule as any name,
/// so `9-lives` is refused, and so is a name with nothing but hyphens in it.
fn package_name(spelled: &str) -> Result<String> {
    let name = spelled.replace('-', "_");
    let problem = khora_manifest::package_name_problem(&name).or_else(|| {
        let empty = name.chars().all(|c| c == '_');
        empty.then(|| format!("`{spelled}` has no letter in it to make a package name of"))
    });
    match problem {
        Some(why) => {
            bail!("{why}. `khora new` names the package after its directory, so name the directory for the package")
        }
        None => Ok(name),
    }
}

/// What is in `directory`, by path from it, or `None` if some of it is not
/// what `files` would put there.
///
/// Not among it is what a command is writing in, or was: [`Staging::within`]
/// has just removed what was left.
fn already_put(directory: &Path, files: &[(&str, String)]) -> Option<BTreeSet<PathBuf>> {
    let mut found = BTreeSet::new();
    let mut left = vec![directory.to_path_buf()];
    while let Some(at) = left.pop() {
        for entry in std::fs::read_dir(&at).ok()? {
            let path = entry.ok()?.path();
            let name = path.strip_prefix(directory).ok()?.to_path_buf();
            if at == *directory && staging::is_staging(&path) {
                continue;
            }
            if path.is_dir() && files.iter().any(|(file, _)| Path::new(file).starts_with(&name)) {
                left.push(path);
                continue;
            }
            let (_, text) = files.iter().find(|(file, _)| Path::new(file) == name)?;
            if std::fs::read(&path).ok()? != text.as_bytes() {
                return None;
            }
            found.insert(name);
        }
    }
    Some(found)
}

/// Puts `files` in `directory`, in the order given: beside it and then as a
/// whole, or, for one that `was_there`, inside it and then one after the other.
fn put(directory: &Path, was_there: bool, files: &[(&str, String)]) -> Result<()> {
    let occupied = "it already exists and is not empty";
    let staging = if was_there {
        Staging::within(directory)?
    } else {
        // Its parents, which are not part of what is moved.
        if let Some(parent) = directory.parent() {
            std::fs::create_dir_all(parent)?;
        }
        Staging::beside(directory)?
    };
    let already = if was_there { already_put(directory, files).context(occupied)? } else { BTreeSet::new() };
    let project = staging.path("project");
    // The manifest first, though it is moved last: a directory with one is a
    // package of its own, which no walk for another package's sources enters.
    for (file, text) in files.iter().rev() {
        let at = project.join(file);
        std::fs::create_dir_all(at.parent().unwrap_or(&project))
            .and_then(|()| std::fs::write(&at, text))
            .with_context(|| format!("writing {}", directory.join(file).display()))?;
    }
    if !was_there {
        // Somebody else's may have appeared meanwhile, and is not replaced.
        return staging.publish("project", directory).map_err(|why| {
            if directory.exists() { anyhow::anyhow!(occupied) } else { why.into() }
        });
    }
    for (file, _) in files.iter().filter(|(file, _)| !already.contains(Path::new(file))) {
        let to = directory.join(file);
        if let Some(parent) = to.parent() {
            std::fs::create_dir_all(parent)?;
        }
        staging.publish(Path::new("project").join(file), &to).with_context(|| format!("writing {}", to.display()))?;
    }
    Ok(())
}

/// Scaffolds a package at `directory`, or leaves it as it was.
///
/// **What this prevents: half a package that is in the way of a whole one.** A
/// full disk or a Ctrl-C left an empty `khora.toml`, and the next try was
/// refused because the directory was not empty. So the package is written in a
/// [`Staging`] directory and moved. A directory that is not there yet appears
/// whole, in one rename. One that is there is kept, because it may be somebody's
/// working directory, or a volume; its files are moved in one at a time,
/// `khora.toml` last, and a `khora new` that finds some of them, as it would
/// write them, goes on from there.
///
/// Directories above `directory` that did not exist stay, whatever happens.
///
/// **The manifest it writes depends on where it lands.** Inside a workspace
/// that supplies a shared version, the new member says `version.workspace =
/// true`, because a scaffold that writes `version = "0.1.0"` into a monorepo
/// where every other member inherits one has quietly created the drift the
/// inheritance existed to prevent.
pub fn new(directory: &Path, kind: Kind) -> Result<()> {
    let occupied = || format!("{} already exists and is not empty", directory.display());
    let was_there = directory.exists();
    // Also when this one is refused: a whole package can have been stopped
    // after it was put there and before the rest was cleared away.
    staging::clear(directory.parent().filter(|at| !at.as_os_str().is_empty()).unwrap_or(Path::new(".")));
    staging::clear(directory);
    if directory.join("khora.toml").exists() {
        bail!(occupied());
    }
    let spelled = directory
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .filter(|n| !n.is_empty() && n != ".")
        .with_context(|| format!("{} does not name a package", directory.display()))?;
    let name = package_name(&spelled)?;

    let shared = shared_fields(directory);
    let mut manifest = format!("[package]\nname = \"{name}\"\n");
    manifest.push_str(if shared.version { "version.workspace = true\n" } else { "version = \"0.1.0\"\n" });
    if kind == Kind::Library {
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
    // **Nothing is reachable until a line says so.** A manifest with no
    // `[permissions]` allows everything, so a new project that left it out
    // told its reader nothing and refused nothing. What it costs is one
    // refusal on the first file or variable; the refusal names the line.
    if kind == Kind::Service {
        manifest.push_str(crate::service::PERMISSIONS);
    } else if shared.permissions {
        manifest.push_str("\n[permissions]\nworkspace = true\n");
    } else {
        manifest.push_str(
            "\n# What the program may reach: no file, host, port, variable or other program until it is \
             listed here.\n[permissions]\ndefault = \"deny\"\n",
        );
    }
    if shared.fmt.is_some() {
        manifest.push_str("\n[fmt]\nworkspace = true\n");
    }
    if shared.lints {
        manifest.push_str("\n[lints]\nworkspace = true\n");
    } else if kind == Kind::Service {
        manifest.push_str(crate::service::LINTS);
    } else {
        // **A dropped `Result` is a failure nobody hears about, so a new
        // project refuses one.** `warn` is the default for code that predates
        // the lint; a project started here has none, and this is the one
        // place to set the level before there is. Not written where the
        // workspace decides the lints, for the reason the pin is not.
        //
        // And a `!` with nothing to mark, which is the same failure one step
        // on: `let _p = check(input)!;` drops a `Result` and reads as though
        // it had been opened.
        manifest.push_str(
            "\n# A `Result` nobody looks at hides its failure. `let _ =` says it was \
             considered.\n# A `!` on a call that cannot raise checks nothing.\n\
             [lints]\ndiscarded-result = \"deny\"\nunused-mark = \"deny\"\n",
        );
    }
    // The two ways a service depends on a `khora.toml` above it. A package in
    // a workspace that does not list it is no member, and leaves the pin out
    // of its own manifest all the same, so its Dockerfile would read no version.
    let nested = pinned_above(directory) || enclosing_root(directory).is_some_and(|root| khora_manifest::lists(&root, directory));
    let mut files: Vec<(&str, String)> = match kind {
        Kind::Library => vec![(
            "src/lib.kh",
            // **The package's own name, not `name::lib`.** The module path is
            // what a consumer writes, and `module semver::lib` makes them
            // write `import semver::lib::{..}` -- naming a file that is an
            // artifact of this scaffold rather than anything about the
            // library. `module semver` gives them `import semver::{..}`,
            // which is the import every doc page and every README writes.
            // Both forms check clean, so nothing enforced this and the
            // generated one was simply the worse default.
            format!("module {name};\n\n/// What this package offers.\npub fn hello() -> String {{\n  \"hello from {name}\"\n}}\n"),
        )],
        Kind::Program => {
            vec![("src/main.kh", format!("module {name}::main;\n\npub fn main() -> Int {{\n  0\n}}\n"))]
        }
        Kind::Service => crate::service::files(&name, nested),
    };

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
    files.push((
        ".gitignore",
        "# Where `khora build`, `khora test` and `khora bench` put what they make.\nbuild/\n".to_string(),
    ));

    // **In the workspace's style where it has one.** The templates are written
    // in the default one, and a member whose first `khora fmt --check` fails
    // on files nobody has touched is a scaffold nobody trusts.
    if let Some(style) = shared.fmt.as_ref().map(crate::fmt_style) {
        for (_, text) in files.iter_mut().filter(|(file, _)| file.ends_with(".kh")) {
            if let Ok(styled) = khora_fmt::format_with(text, &style) {
                *text = styled;
            }
        }
    }
    files.push(("khora.toml", manifest));
    put(directory, was_there, &files).with_context(|| format!("creating {}", directory.display()))?;

    let what = match kind {
        Kind::Program => "program",
        Kind::Library => "library",
        Kind::Service => "service",
    };
    println!("created {} ({what})", directory.display());
    if name != spelled {
        println!("  the package is `{name}`, because a package name cannot have a hyphen in it");
    }
    println!("  khora.toml");
    for (file, _) in files.iter().filter(|(file, _)| *file != "khora.toml") {
        println!("  {file}");
    }
    // **A note about what listing buys, not a warning that something is
    // wrong.** The old wording -- "does not list this directory. Add it to
    // `members`." -- read as an error, and the first thing a newcomer did was
    // go and edit a file. Nothing was broken: `khora build`, `khora check`,
    // `khora test` and `khora run` all take a path and all work on a package
    // the workspace has never heard of. What membership changes is whether the
    // *workspace-wide* commands sweep it up, which is a choice rather than a
    // repair, so the line says which choice it is.
    match enclosing_root(directory) {
        Some(root) if !khora_manifest::lists(&root, directory) => {
            println!(
                "\nThis package works as it is. Add it to `members` in {} to have \n\
                 the workspace's own commands include it.",
                root.join("khora.toml").display()
            );
        }
        Some(_) => println!("\nAlready covered by the workspace's `members`."),
        None => {}
    }
    if kind == Kind::Service {
        if nested {
            println!(
                "It has no workflow or Dockerfile: GitHub reads workflows at the repository's root only, and \n\
                 an image needs the khora.toml above this one."
            );
        }
        // A `[workspace.policy]` caps who may listen by naming members, and
        // refuses a name that is no member yet, so nobody could have listed
        // this one before now.
        match Manifest::load(&directory.join("khora.toml")) {
            Err(why) => println!("\nIt does not build yet: {why}"),
            Ok(_) => println!("\nNext:\n  cd {}\n  khora test\n  khora run", directory.display()),
        }
    }
    Ok(())
}

/// Which fields the enclosing workspace root offers to share.
struct Shared {
    version: bool,
    fmt: Option<khora_manifest::Fmt>,
    lints: bool,
    permissions: bool,
}

fn shared_fields(directory: &Path) -> Shared {
    let none = Shared { version: false, fmt: None, lints: false, permissions: false };
    let Some(root) = enclosing_root(directory) else { return none };
    let Ok(parsed) = Manifest::load(&root.join("khora.toml")) else { return none };
    let Some(table) = parsed.manifest.workspace else { return none };
    // Only offered if the directory really is a member: a scaffold that writes
    // `version.workspace = true` somewhere the root does not list produces a
    // manifest that does not load.
    if !khora_manifest::lists(&root, directory) {
        return none;
    }
    let package = table.package.unwrap_or_default();
    Shared {
        version: package.version.is_some(),

        fmt: table.fmt,
        lints: !table.lints.is_empty(),
        permissions: table.permissions.is_some(),
    }
}

/// Explains why `name` is in the build.
///
/// A chain from something the workspace declares down to the package asked
/// about, because "`postgres` is here" is not the question — "who wants it" is.
///
/// **At a workspace root the question is about every member.** A root depends
/// on nothing itself, and resolving only it answered that nothing in the
/// build did.
pub fn why(path: &Path, name: &str) -> Result<()> {
    let store = khora_pkg::Store::open()?;
    let mut asked: Vec<(String, khora_pkg::Resolution)> = Vec::new();
    for manifest in subjects(path)? {
        let resolution = khora_pkg::resolve(&manifest, &store, crate::locked_requested())?;
        asked.push((name_of(&manifest)?, resolution));
    }

    let Some(target) = asked.iter().find_map(|(_, r)| r.packages.iter().find(|p| p.name == name)) else {
        let known: BTreeSet<&str> =
            asked.iter().flat_map(|(_, r)| r.packages.iter().map(|p| p.name.as_str())).collect();
        let known: Vec<&str> = known.into_iter().collect();
        if known.is_empty() {
            bail!("nothing in this build depends on anything, so `{name}` is not here either");
        }
        bail!("`{name}` is not in this build. What is: {}", known.join(", "));
    };

    match &target.version {
        Some(version) => println!("{} {version} ({})", target.name, target.source),
        None => println!("{} ({})", target.name, target.source),
    }
    let mut reasons: Vec<Vec<&str>> =
        asked.iter().flat_map(|(subject, resolution)| chains(resolution, subject, name)).collect();
    // Stable, so members keep the workspace's order among chains as long as
    // each other.
    reasons.sort_by_key(Vec::len);
    for chain in reasons {
        println!("  {}", chain.join(" -> "));
    }
    Ok(())
}

/// Every chain from `subject` down to `name`, shortest first.
///
/// A package reached three ways has three reasons and printing one of them is
/// how somebody removes a dependency and finds it still there.
///
/// **Only through what `subject` builds.** The one lockfile is the whole
/// workspace's, so a package's askers include members `subject` never
/// reaches, and their reasons are not its.
fn chains<'a>(resolution: &'a khora_pkg::Resolution, subject: &'a str, name: &'a str) -> Vec<Vec<&'a str>> {
    let mut found = Vec::new();
    let mut queue: VecDeque<Vec<&str>> = VecDeque::from([vec![name]]);
    while let Some(chain) = queue.pop_front() {
        let here = *chain.last().expect("a non-empty chain");
        if here == subject && chain.len() > 1 {
            found.push(chain.into_iter().rev().collect());
            continue;
        }
        let Some(package) = resolution.packages.iter().find(|p| p.name == here) else { continue };
        let holders: BTreeSet<&str> = package.requested_by.iter().map(String::as_str).collect();
        for holder in holders.into_iter().filter(|holder| !chain.contains(holder)) {
            queue.push_back(chain.iter().copied().chain([holder]).collect());
        }
    }
    found
}

/// The manifests a question about `path` is about: each member's at a
/// workspace root, and otherwise its own.
fn subjects(path: &Path) -> Result<Vec<PathBuf>> {
    let manifest = manifest_of(path)?;
    let members = khora_manifest::read_workspace(&manifest)
        .map_err(|why| anyhow::anyhow!("{}", why.with_file(&manifest)))?
        .map(|workspace| workspace.members)
        .unwrap_or_default();
    if members.is_empty() {
        return Ok(vec![manifest]);
    }
    Ok(members.iter().map(|member| member.join("khora.toml")).collect())
}

/// The package's name, or for a root with no members yet, its directory.
fn name_of(manifest: &Path) -> Result<String> {
    let parsed = Manifest::load(manifest).map_err(|why| anyhow::anyhow!("{why}"))?;
    Ok(match parsed.manifest.package() {
        Some(package) => package.name.clone(),
        None => manifest.parent().unwrap_or(Path::new(".")).display().to_string(),
    })
}

/// Draws the dependency graph of the package at `path`, or of every member.
///
/// **All of it.** It drew what each package asked for directly and stopped,
/// so a dependency of a dependency was nowhere in the drawing, and nothing
/// said it had been left out.
pub fn graph(path: &Path, dot: bool) -> Result<()> {
    let store = khora_pkg::Store::open()?;
    let mut drawings: Vec<(String, khora_pkg::Resolution)> = Vec::new();
    for manifest in subjects(path)? {
        let resolution = khora_pkg::resolve(&manifest, &store, crate::locked_requested())?;
        drawings.push((name_of(&manifest)?, resolution));
    }

    if dot {
        println!("digraph khora {{");
        println!("  rankdir=LR;");
        // A set, because members share dependencies and an edge drawn once
        // per member that reaches it is a line of a different thickness.
        let mut edges: BTreeSet<(&str, &str)> = BTreeSet::new();
        for (name, resolution) in &drawings {
            println!("  {name:?};");
            let mut left = vec![name.as_str()];
            let mut walked = BTreeSet::new();
            while let Some(holder) = left.pop() {
                if !walked.insert(holder) {
                    continue;
                }
                for child in asked_for_by(resolution, holder) {
                    edges.insert((holder, &child.name));
                    left.push(&child.name);
                }
            }
        }
        for (from, to) in edges {
            println!("  {from:?} -> {to:?};");
        }
        println!("}}");
        return Ok(());
    }

    for (name, resolution) in &drawings {
        println!("{name}");
        outline(resolution, name, "", &mut BTreeSet::new());
    }
    if drawings.iter().all(|(_, resolution)| resolution.packages.is_empty()) {
        println!("\nnothing depends on anything yet");
    }
    Ok(())
}

/// The packages `holder` asked for, by name.
fn asked_for_by<'a>(resolution: &'a khora_pkg::Resolution, holder: &str) -> Vec<&'a khora_pkg::Resolved> {
    let mut children: Vec<&khora_pkg::Resolved> =
        resolution.packages.iter().filter(|p| p.requested_by.iter().any(|h| h == holder)).collect();
    children.sort_by(|a, b| a.name.cmp(&b.name));
    children
}

/// Draws the names under `holder`, each package's own dependencies once.
fn outline(resolution: &khora_pkg::Resolution, holder: &str, prefix: &str, drawn: &mut BTreeSet<String>) {
    let children = asked_for_by(resolution, holder);
    for (at, child) in children.iter().enumerate() {
        let (fork, under) = if at + 1 == children.len() { ("└── ", "    ") } else { ("├── ", "│   ") };
        if !drawn.insert(child.name.clone()) {
            println!("{prefix}{fork}{}  (above)", child.name);
            continue;
        }
        println!("{prefix}{fork}{}", child.name);
        outline(resolution, &child.name, &format!("{prefix}{under}"), drawn);
    }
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
    let members = khora_manifest::read_workspace(&manifest)
        .map_err(|why| anyhow::anyhow!("{}", why.with_file(&manifest)))?
        .map(|w| w.members)
        .unwrap_or_default();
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
    let children = asked_for_by(resolution, holder);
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

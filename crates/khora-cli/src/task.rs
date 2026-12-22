//! `khora task <name>`.
//!
//! The `[tasks]` table has been parsed since the manifest existed, and
//! `khora_pkg::tasks::plan` has ordered it and refused cycles for just as
//! long. Nothing ran it. Roadmap 14.18.
//!
//! **This was `khora run` for about a day.** `run` is what every other
//! toolchain calls "build this program and start it", and a language that
//! spent it on a task runner would be surprising in the one command a
//! newcomer types first. Renamed while the cost was one commit.
//!
//! # What a task is allowed to be
//!
//! A `run` line, handed to the platform shell. `docs/project.md` §4.1 replaces
//! arbitrary build-time host code with sandboxed WASM plugins, and it is worth
//! being exact about why that argument does not reach here: it is about a
//! *dependency* running code on your machine because you fetched it. A task
//! runs only when somebody types its name in a manifest they are standing in.
//! Resolution does not reach it, building does not reach it, and a
//! dependency's `[tasks]` table is never read at all — `khora_pkg::resolve`
//! looks at `[dependencies]` and nothing else.
//!
//! The command goes to `cmd /C` on Windows and `sh -c` elsewhere, so a task
//! meant to be portable should invoke `khora` rather than shell built-ins.
//!
//! # What runs, given a name
//!
//! Three clauses, in order:
//!
//! 1. A declared task with a `run` runs it.
//! 2. A task with no `run` whose name is one of the toolchain's verbs — the
//!    `BUILT_IN` list — runs that verb. `[tasks.test] depends_on = ["lint"]`
//!    means "lint first, then test", not "instead of test".
//!
//!    `lint` runs `khora check`, because that is where the lints run:
//!    `khora_lint::findings` is called from the check, and there is no
//!    `khora lint`. Printed as the substitution it is rather than done
//!    quietly. `fmt` *formats* — a task wanting the check writes
//!    `run = "khora fmt . --check"`, because a verb that does not do what its
//!    name says is worse than one that surprises you into a diff.
//! 3. Anything else is a grouping and runs nothing of its own. `ci` exists to
//!    depend on three other things.
//!
//! # Across a workspace
//!
//! At a root, the task runs in every member that has something to run for it,
//! and **in dependency order**: a member that another member depends on goes
//! first. That order is not guessed — the resolver already reports which
//! directories each member compiles, so a member whose directory is among
//! another's dependencies is one that has to go first.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{bail, Context, Result};
use khora_manifest::{Manifest, Task};

/// Runs `goal` in the package or workspace at `path`.
pub fn run(path: &Path, goal: &str, members: Option<&[PathBuf]>) -> Result<bool> {
    // **A task the root itself declares is a workspace task**, and runs once,
    // at the root. `ci` at the top of a monorepo means "run the pipeline", not
    // "run something called ci in each of eight members" -- and a `[tasks]`
    // table in a root manifest that was silently never read would be one more
    // piece of configuration that parses and does nothing.
    if members.is_some() {
        let own = tasks_of(path)?;
        if own.contains_key(goal) {
            return Ok(one(path, &own, goal, false)? != Ran::Failed);
        }
    }

    match members {
        Some(members) => {
            let ordered = in_dependency_order(members);
            let mut ran = 0usize;
            let mut libraries = 0usize;
            for member in &ordered {
                let tasks = tasks_of(member)?;
                if !has_work(&tasks, goal) {
                    continue;
                }
                println!("== run {goal} in {}", member.display());
                match one(member, &tasks, goal, true)? {
                    Ran::Something => ran += 1,
                    Ran::OnlyALibrary => libraries += 1,
                    Ran::Failed => {
                        println!("\n`{goal}` failed in {}", member.display());
                        return Ok(false);
                    }
                }
            }
            if ran == 0 && libraries > 0 {
                bail!("no member has a program to build: all of them are libraries, which `khora check` compiles");
            }
            if ran == 0 {
                // Not an error, and not silence either. A workspace command
                // that did nothing has to say so, or a green tick means
                // "nothing to do" and "everything passed" interchangeably.
                bail!(
                    "no member has anything to run for `{goal}`. Declare it under `[tasks]` \
                     in the members it belongs to"
                );
            }
            println!("\n`{goal}` ran in {ran} member(s)");
            Ok(true)
        }
        None => {
            let tasks = tasks_of(path)?;
            Ok(one(path, &tasks, goal, false)? != Ran::Failed)
        }
    }
}

/// Prints the tasks a manifest declares, with the built-ins after them.
pub fn list(path: &Path) -> Result<()> {
    let tasks = tasks_of(path)?;
    if tasks.is_empty() {
        println!("no `[tasks]` in {}", path.display());
    } else {
        let width = tasks.keys().map(String::len).max().unwrap_or(0);
        for (name, task) in &tasks {
            match &task.description {
                Some(what) => println!("  {name:<width$}  {what}"),
                None => println!("  {name}"),
            }
        }
    }
    // **Task names, not commands, and `lint` is the one that is not both.**
    // This printed `always available: build, check, fmt, lint, test`, which
    // reads as a list of verbs `khora` takes -- while `docs/index.md` and
    // `reference/lints.md` both say in as many words that there is no `khora
    // lint`. One of the two was going to be believed and the other found out
    // by typing it. So the names are still listed, because a manifest may
    // depend on any of them, and the one that runs something else says so
    // here rather than only at the moment it runs. See `verb_for`.
    let (verbs, substituted): (Vec<&str>, Vec<&str>) = khora_pkg::tasks::BUILT_IN
        .iter()
        .copied()
        .partition(|name| verb_for(name) == Some(*name));
    println!("\nalways available as task names: {}", verbs.join(", "));
    for name in substituted {
        match verb_for(name) {
            Some(verb) => println!(
                "  and `{name}`, which runs `khora {verb}` — there is no `khora {name}`"
            ),
            // A built-in with no verb behind it is a grouping, which `one`
            // already reports as running nothing of its own.
            None => println!("  and `{name}`, which runs nothing of its own"),
        }
    }
    Ok(())
}

/// What running a goal in one package came to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ran {
    /// It ran, groupings included.
    Something,
    /// All it had to do was build a program, and the package has none.
    OnlyALibrary,
    /// A step failed, and the rest were not run.
    Failed,
}

/// Runs `goal` and everything it needs, in one package.
///
/// **As one of a workspace's members (`among_others`), a library has nothing
/// for `build` to do and says so.** `khora build` in a library is an error,
/// because somebody asked for a program that is not there; `khora task build`
/// at a root asks for the programs the workspace has, and stopping at the
/// first library meant that no workspace with one could be built.
fn one(directory: &Path, tasks: &BTreeMap<String, Task>, goal: &str, among_others: bool) -> Result<Ran> {
    let mut did = false;
    let mut library = false;
    for name in khora_pkg::tasks::plan(tasks, goal)? {
        match step(tasks, &name) {
            Step::Shell(command) => {
                println!("$ {command}");
                if !shell(directory, &command)? {
                    return Ok(Ran::Failed);
                }
                did = true;
            }
            Step::BuiltIn(verb) if verb == "build" && among_others && !crate::has_program(directory) => {
                println!("- {name} (a library, so there is no program to build)");
                library = true;
            }
            Step::BuiltIn(verb) => {
                if verb == name {
                    println!("$ khora {verb}");
                } else {
                    println!("$ khora {verb}   (`{name}` runs inside it)");
                }
                if !khora(directory, &verb)? {
                    return Ok(Ran::Failed);
                }
                did = true;
            }
            // A grouping. Reported, because a task that ran nothing and said
            // nothing is one somebody will assume did something.
            Step::Grouping => println!("- {name} (nothing of its own to run)"),
        }
    }
    Ok(if library && !did { Ran::OnlyALibrary } else { Ran::Something })
}

/// What running one name amounts to.
enum Step {
    Shell(String),
    BuiltIn(String),
    Grouping,
}

fn step(tasks: &BTreeMap<String, Task>, name: &str) -> Step {
    if let Some(command) = tasks.get(name).and_then(|task| task.run.clone()) {
        return Step::Shell(command);
    }
    match verb_for(name) {
        Some(verb) => Step::BuiltIn(verb.to_string()),
        None => Step::Grouping,
    }
}

/// The toolchain verb a built-in task name runs.
///
/// `lint` is the one that is not itself: the lints run inside `khora check`
/// and there is no `khora lint`. `docs/project.md` §4.1's own example has
/// `depends_on = ["lint", "test", "build"]`, so the name has to mean
/// something, and "the lints pass" is what it means.
fn verb_for(name: &str) -> Option<&'static str> {
    match name {
        "build" => Some("build"),
        "check" => Some("check"),
        "fmt" => Some("fmt"),
        "test" => Some("test"),
        "lint" => Some("check"),
        _ => None,
    }
}

/// Whether `goal` would run anything at all here.
///
/// A member with no `[tasks]` and a goal that is not a built-in has nothing to
/// contribute, and running the plan there would fail with "no task called" for
/// a member the person was not asking about.
fn has_work(tasks: &BTreeMap<String, Task>, goal: &str) -> bool {
    tasks.contains_key(goal) || khora_pkg::tasks::BUILT_IN.contains(&goal)
}

/// The `[tasks]` table of the manifest in `directory`.
fn tasks_of(directory: &Path) -> Result<BTreeMap<String, Task>> {
    let manifest = directory.join("khora.toml");
    if !manifest.is_file() {
        return Ok(BTreeMap::new());
    }
    let parsed = Manifest::load(&manifest).map_err(|why| anyhow::anyhow!("{why}"))?;
    Ok(parsed.manifest.tasks)
}

/// Runs `command` through the platform shell, in `directory`.
fn shell(directory: &Path, command: &str) -> Result<bool> {
    let mut process = if cfg!(windows) {
        let mut c = Command::new("cmd");
        c.arg("/C").arg(command);
        c
    } else {
        let mut c = Command::new("sh");
        c.arg("-c").arg(command);
        c
    };
    crate::pass_on_locked(&mut process);
    let status = process
        .current_dir(directory)
        .status()
        .with_context(|| format!("running `{command}`"))?;
    Ok(status.success())
}

/// Runs one of the toolchain's own verbs, as this very binary.
///
/// `current_exe` rather than the name `khora`, because the one on the `PATH`
/// may be a different version, or may not be there at all -- somebody running
/// a freshly built compiler out of `target/debug` should get that one.
fn khora(directory: &Path, verb: &str) -> Result<bool> {
    let exe = std::env::current_exe().context("finding this executable")?;
    let mut process = Command::new(exe);
    crate::pass_on_locked(&mut process);
    let status = process
        .arg(verb)
        .arg(".")
        .current_dir(directory)
        .status()
        .with_context(|| format!("running `khora {verb}`"))?;
    Ok(status.success())
}

/// Members sorted so that a member another one depends on comes first.
///
/// **Not guessed.** A member whose directory is among another member's
/// resolved dependency directories is one that has to go first, and the
/// resolver reports those because a build needs them. A cycle -- which the
/// resolver would have refused anyway -- falls back to the workspace's own
/// order rather than looping.
fn in_dependency_order(members: &[PathBuf]) -> Vec<PathBuf> {
    let store = khora_pkg::Store::open().ok();
    let mut needs: Vec<(PathBuf, BTreeSet<PathBuf>)> = Vec::new();
    for member in members {
        let mut directories = BTreeSet::new();
        if let Some(store) = &store {
            if let Ok(resolution) = khora_pkg::resolve(&member.join("khora.toml"), store, crate::locked_requested()) {
                for directory in resolution.directories() {
                    directories.insert(canonical(&directory));
                }
            }
        }
        needs.push((member.clone(), directories));
    }

    let mut ordered: Vec<PathBuf> = Vec::new();
    let mut placed: BTreeSet<PathBuf> = BTreeSet::new();
    // Repeated passes rather than a topological sort with its own bookkeeping:
    // a workspace has tens of members, and a pass that places nothing means a
    // cycle, which is the only case that needs saying anything about.
    while ordered.len() < needs.len() {
        let before = ordered.len();
        for (member, directories) in &needs {
            let key = canonical(member);
            if placed.contains(&key) {
                continue;
            }
            let waiting = needs.iter().any(|(other, _)| {
                let other_key = canonical(other);
                other_key != key && !placed.contains(&other_key) && directories.contains(&other_key)
            });
            if !waiting {
                ordered.push(member.clone());
                placed.insert(key);
            }
        }
        if ordered.len() == before {
            for (member, _) in &needs {
                if !placed.contains(&canonical(member)) {
                    ordered.push(member.clone());
                }
            }
            break;
        }
    }
    ordered
}

fn canonical(path: &Path) -> PathBuf {
    path.canonicalize().map(khora_manifest::readable).unwrap_or_else(|_| path.to_path_buf())
}

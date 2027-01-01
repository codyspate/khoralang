//! The `khora` toolchain driver.
//!
//! One binary for everything a person does with the language: check, format,
//! build, test, bench, document, add a dependency, and pick which version of
//! itself a project gets. `khora toolchain` is the part that manages the
//! others, so there is nothing else to install first.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context, Result};
use clap::{CommandFactory as _, FromArgMatches as _, Parser, Subcommand};
use khora_db::{KhoraDatabase, SourceFile, SourceRoot};
use khora_diagnostics::{
    render_hir_errors, render_hir_errors_as, render_parse_errors, Severity,
};
use khora_manifest::LintLevel;

mod affected;
#[cfg(feature = "llvm")]
mod cache;
mod dependencies;
mod overwrite;
#[cfg(feature = "llvm")]
mod passing;
mod publish;
mod release;
mod service;
mod task;
// Without the LLVM backend `khora test` can't run, so nothing builds a report.
#[cfg_attr(not(feature = "llvm"), allow(dead_code))]
mod test_report;
mod workspace_cmds;

use test_report::TestFormat;

#[derive(Parser)]
#[command(
    name = "khora",
    // The version *and* what it was built from. `RUNNING` is what a
    // `[toolchain]` pin compares against and stays a bare version; this is
    // what somebody pastes into a bug report. See `khora_toolchain`.
    version = khora_toolchain::VERSION_LINE,
    about = "The Khora language toolchain"
)]
struct Cli {
    /// Resolve dependencies without the network: version tags from the
    /// listings cached by an earlier resolution, commits from the package
    /// store. `KHORA_OFFLINE=1` says the same.
    #[arg(long, global = true)]
    offline: bool,
    #[command(subcommand)]
    command: Command,
}

/// `--locked`, for the commands that resolve dependencies.
///
/// Not global, as `--offline` is: `khora update --locked` and `khora approve
/// --locked` ask for the lockfile to change and not to, and a flag accepted
/// there would have to ignore one of the two.
#[derive(clap::Args)]
struct LockedFlag {
    /// Refuse to change `khora.lock`.
    ///
    /// Fails when the lockfile is missing, or does not match `khora.toml`,
    /// instead of resolving again and writing it. For CI. `KHORA_LOCKED` in
    /// the environment says the same to every command.
    #[arg(long)]
    locked: bool,
}

#[derive(Subcommand)]
enum Command {
    /// Parse and type check a file, reporting diagnostics.
    Check {
        /// One or more `.kh` files, or directories to walk.
        paths: Vec<PathBuf>,
        /// Only the members a diff since this revision can reach.
        ///
        /// A branch, a tag or a commit -- anything `git diff` takes. Exact
        /// rather than heuristic: the resolver already knows which packages
        /// each member compiles. A changed file that belongs to no member and
        /// to nothing a member depends on selects *everything*, and says which
        /// file did it. Only at a workspace root.
        /// https://khoralang.com/docs/reference/manifest/#--since--building-only-what-changed
        #[arg(long, value_name = "REV")]
        since: Option<String>,
        /// Rewrite each finding that carries a fix, then check again.
        ///
        /// Only lints the manifest has at `warn` or `deny`, so what is fixed
        /// is exactly what `khora check` would have reported. Files are
        /// written in place.
        #[arg(long)]
        fix: bool,
        #[command(flatten)]
        locked: LockedFlag,
    },
    /// Print the token stream.
    Lex { path: PathBuf },
    /// Print the concrete syntax tree.
    Parse {
        path: PathBuf,
        /// Hide whitespace and comment tokens.
        #[arg(long)]
        no_trivia: bool,
    },
    /// Rewrite files in canonical form.
    Fmt {
        /// One or more `.kh` files, or directories to walk.
        paths: Vec<PathBuf>,
        /// Report which files would change instead of writing them.
        #[arg(long)]
        check: bool,
        /// Only the members a diff since this revision can reach.
        ///
        /// A branch, a tag or a commit -- anything `git diff` takes. Exact
        /// rather than heuristic: the resolver already knows which packages
        /// each member compiles. A changed file that belongs to no member and
        /// to nothing a member depends on selects *everything*, and says which
        /// file did it. Only at a workspace root.
        /// https://khoralang.com/docs/reference/manifest/#--since--building-only-what-changed
        #[arg(long, value_name = "REV")]
        since: Option<String>,
        #[command(flatten)]
        locked: LockedFlag,
    },
    /// Manage the Khora versions installed on this machine.
    Toolchain {
        #[command(subcommand)]
        command: ToolchainCommand,
    },
    /// Speak the Model Context Protocol on stdin and stdout.
    ///
    /// For an AI coding agent: no model has training data for Khora, so this
    /// lets one ask the compiler instead of guessing. Started by the agent's
    /// client, not by a person.
    Mcp,
    /// Search the standard library.
    Std {
        #[command(subcommand)]
        command: StdCommand,
    },
    /// Speak the Language Server Protocol on stdin and stdout.
    ///
    /// Not for a person to run: an editor starts it. Running it by hand gets a
    /// process waiting for a `Content-Length` header, which is why it says so.
    Lsp {
        /// Accepted and ignored. stdin and stdout are the only transport, and
        /// `vscode-languageclient` (among other clients) appends this flag
        /// whenever a transport is named. Refusing it exited the server
        /// before it said anything.
        #[arg(long, hide = true)]
        stdio: bool,
    },
    /// Compile and run the program's tests, one fiber each.
    Test {
        /// A `.kh` file, or a directory to walk.
        #[arg(default_value = ".")]
        path: PathBuf,
        /// Run only the tests whose name contains this.
        #[arg(short, long)]
        filter: Option<String>,
        /// Compile even if the cache already has this exact build.
        ///
        /// The output still goes into the cache. For measuring how long a
        /// build takes, and for doubting the cache: a cached answer is one a
        /// rebuild can check.
        /// https://khoralang.com/docs/internals/build/#the-build-cache
        #[arg(long)]
        no_cache: bool,
        /// How to report: `human`, one line per test; `json`, one event per
        /// line; or `junit`, one XML document. In `json` and `junit`, what a
        /// test prints goes into its own event, not onto stdout.
        #[arg(long, value_enum, default_value_t = TestFormat::Human)]
        format: TestFormat,
        #[command(flatten)]
        locked: LockedFlag,
    },
    /// Compile and time the program's `bench` blocks.
    Bench {
        /// A `.kh` file, or a directory to walk.
        #[arg(default_value = ".")]
        path: PathBuf,
        /// Run only the benchmarks whose name contains this.
        #[arg(short, long)]
        filter: Option<String>,
        /// Compile even if the cache already has this exact build.
        ///
        /// The output still goes into the cache. For measuring how long a
        /// build takes, and for doubting the cache: a cached answer is one a
        /// rebuild can check.
        /// https://khoralang.com/docs/internals/build/#the-build-cache
        #[arg(long)]
        no_cache: bool,
        #[command(flatten)]
        locked: LockedFlag,
    },
    /// Compile to a native executable.
    Build {
        /// A `.kh` file, or a directory containing one.
        #[arg(default_value = ".")]
        path: PathBuf,
        /// Where to write the executable. Defaults to the source file's stem.
        ///
        /// A file that is there is replaced if an earlier build wrote it, and
        /// refused otherwise.
        #[arg(short, long)]
        out: Option<PathBuf>,
        /// Build a shared library instead of an executable.
        ///
        /// Its interface is the `pub extern fn`s, and a C header is written
        /// beside it.
        /// https://khoralang.com/docs/reference/ffi/#export-a-khora-function-to-c
        #[arg(long)]
        lib: bool,
        /// Optimize, drop debug information, and be reproducible.
        ///
        /// The default profile is `debug`: unoptimized, with debug information,
        /// which is what a crash you are about to read wants. `KHORA_PROFILE`
        /// says the same thing to `khora test` and `khora bench`, which have no
        /// flag of their own.
        /// https://khoralang.com/docs/internals/build/#two-profiles
        #[arg(long)]
        release: bool,
        /// Compile even if the cache already has this exact build.
        ///
        /// The output still goes into the cache. For measuring how long a
        /// build takes, and for doubting the cache: a cached answer is one a
        /// rebuild can check.
        /// https://khoralang.com/docs/internals/build/#the-build-cache
        #[arg(long)]
        no_cache: bool,
        /// The target triple to build for, such as `x86_64-unknown-linux-musl`.
        ///
        /// The host's own when absent. A musl triple produces a static
        /// executable that needs no C library on the machine it runs on. The
        /// same as setting `KHORA_TARGET`, which this overrides.
        #[arg(long, value_name = "TRIPLE")]
        target: Option<String>,
        /// Build a sandboxed WebAssembly plugin: `--target wasm32-khora-plugin`.
        ///
        /// A library module whose `pub extern fn`s are the plugin's entry
        /// points and whose only imports are the plugin world a host such as
        /// `packages/plugin-host` provides. `FsRead`, `Env` and `Log` ask that
        /// host; modules a plugin cannot have (`std::net`, `std::process`, a
        /// clock) are not there to import.
        #[arg(long, conflicts_with = "target")]
        plugin: bool,
        #[command(flatten)]
        locked: LockedFlag,
    },
    /// Write a software bill of materials for a package's dependencies.
    ///
    /// CycloneDX 1.5, JSON, on standard output unless `--out` names a file.
    /// The document is a pure function of `khora.toml` and `khora.lock` — no
    /// timestamp — so two runs over unchanged input produce identical bytes
    /// and a diff means something changed.
    Sbom {
        /// A directory containing a `khora.toml`, or a file beside one.
        #[arg(default_value = ".")]
        path: PathBuf,
        /// Where to write it. Standard output by default.
        #[arg(short, long)]
        out: Option<PathBuf>,
        // The document is rendered from the resolution rather than from the
        // lockfile, so without this a stale lockfile is absorbed rather than
        // reported -- the one case an audit most wants not to be misled about.
        #[command(flatten)]
        locked: LockedFlag,
    },
    /// Generate API documentation from `///` and `//!` comments.
    ///
    /// One markdown page per module, written into `--out`. That directory is
    /// *owned* by this command: pages for modules that no longer exist are
    /// deleted, so a stale page cannot outlive the code it documented.
    Doc {
        /// One or more `.kh` files, or directories to walk.
        ///
        /// Left out, this documents the nearest package's `src`, so `khora doc`
        /// in a package documents that package.
        paths: Vec<PathBuf>,
        /// Where the pages go. Defaults to `docs/api` beside the package's
        /// `khora.toml`.
        #[arg(short, long)]
        out: Option<PathBuf>,
        /// Report what would change and write nothing.
        ///
        /// The exit status is what CI reads: non-zero means the checked-in
        /// documentation no longer matches the source.
        #[arg(long)]
        check: bool,
        #[command(flatten)]
        locked: LockedFlag,
    },
    /// Add a package to this project, or fetch what it already asks for.
    ///
    /// By git URL, or by a name the package index lists, which is looked up
    /// there and written exactly as its URL would be: the manifest names the
    /// repository, never the index. Over editing `khora.toml` by hand, this
    /// finds out the package's real name and whether it offers itself at all
    /// *before* writing the entry. With neither `--version` nor `--rev`, the
    /// entry asks for the newest release, the newest `v<version>` tag that is
    /// not a pre-release, as its minimum.
    Install {
        /// The git URL of the repository holding the package, or the
        /// package's name in the index.
        ///
        /// Left out, this fetches and locks whatever `khora.toml` already
        /// declares -- the thing to run after cloning a project.
        url: Option<String>,
        /// A version requirement: `"1.2"`, `"=1.2.3"`, `">=1.2, <1.5"`.
        #[arg(long, value_name = "REQUIREMENT", conflicts_with = "rev")]
        version: Option<String>,
        /// A branch, tag or commit to depend on instead of a release.
        #[arg(long)]
        rev: Option<String>,
        /// Where in the repository the package is, if it is not the root.
        /// Only with a URL: an index entry already says.
        #[arg(long)]
        subdir: Option<String>,
        /// The project to add it to.
        #[arg(long, default_value = ".")]
        path: PathBuf,
        /// Fetch what `khora.lock` records, and refuse to change it.
        ///
        /// Only with no URL or name: adding a dependency changes the lockfile.
        #[arg(long, conflicts_with = "url")]
        locked: bool,
    },
    /// Compile the program and run it.
    ///
    /// What `cargo run` is for: the shortest path from a source file to its
    /// output. The build goes through the cache, so the second run of an
    /// unchanged program starts almost immediately.
    ///
    /// Arguments after `--` go to the program, not to `khora`. The program's
    /// exit status becomes this command's, so `khora run` is usable in a
    /// script the way running the executable directly would be.
    Run {
        /// A `.kh` file, or a directory containing one.
        #[arg(default_value = ".")]
        path: PathBuf,
        /// Optimize, and drop debug information.
        #[arg(long)]
        release: bool,
        /// Compile even if the cache already has this exact build.
        #[arg(long)]
        no_cache: bool,
        /// Start the program in this directory instead of the current one.
        ///
        /// **`khora run some/package` runs the program where *you* are.** That
        /// is what `cargo run` does and it is the right default -- a relative
        /// path a program is *given* should mean what it means to whoever
        /// typed it. It is also a trap for a package whose own data sits
        /// beside it: `[permissions.fs] read = ["./data/**"]` is written
        /// relative to the manifest, the program opens `data/thing.txt`, the
        /// grant matches, and the file is not there.
        ///
        /// So the fix is a flag rather than a change of default:
        /// `--cwd some/package` runs it where its data is.
        #[arg(long, value_name = "DIR")]
        cwd: Option<PathBuf>,
        #[command(flatten)]
        locked: LockedFlag,
        /// Arguments for the program.
        #[arg(last = true)]
        args: Vec<String>,
    },
    /// Run a task from `[tasks]`, and everything it depends on first.
    ///
    /// With no name, lists what there is to run. At a workspace root the task
    /// runs in every member that has something to run for it, in dependency
    /// order.
    ///
    /// A task's `run` line goes to the platform shell. That is not build-time
    /// code execution coming back: nothing reaches a task except somebody
    /// typing its name, and a dependency's `[tasks]` table is never read.
    /// https://khoralang.com/docs/reference/manifest/#tasks--project-commands
    Task {
        /// The task to run. Omitted, lists them.
        name: Option<String>,
        /// The package or workspace root.
        #[arg(long, default_value = ".")]
        path: PathBuf,
        /// Only the members a diff since this revision can reach.
        ///
        /// The same selection `khora check --since` makes. Only at a
        /// workspace root.
        #[arg(long, value_name = "REV")]
        since: Option<String>,
        #[command(flatten)]
        locked: LockedFlag,
    },
    /// Scaffold a new package.
    ///
    /// Inside a workspace that shares a version, the manifest it writes says
    /// `version.workspace = true` -- a scaffold that hard-codes one into a
    /// monorepo where everything else inherits has quietly created the drift
    /// the inheritance existed to prevent.
    New {
        /// The directory to create. The package is named after it, with `_`
        /// for each `-`.
        path: PathBuf,
        /// Offer it as a library: `publish = true` and a `src/lib.kh`.
        #[arg(long)]
        lib: bool,
        /// Write an HTTP service: routes, a validated body, typed errors, a
        /// store behind a capability, settings from the environment, tests, a
        /// Dockerfile and a GitHub workflow.
        #[arg(long, conflicts_with = "lib")]
        service: bool,
    },
    /// Explain why a package is in the build.
    ///
    /// Every chain from something you declared down to it, shortest first. A
    /// package reached three ways has three reasons, and printing one of them
    /// is how somebody removes a dependency and finds it still there.
    Why {
        /// The package to explain.
        name: String,
        /// The package or workspace to ask about.
        #[arg(long, default_value = ".")]
        path: PathBuf,
        #[command(flatten)]
        locked: LockedFlag,
    },
    /// Draw the dependency graph.
    Graph {
        /// The package or workspace root.
        #[arg(long, default_value = ".")]
        path: PathBuf,
        /// Emit Graphviz `dot` instead of a tree.
        #[arg(long)]
        dot: bool,
        #[command(flatten)]
        locked: LockedFlag,
    },
    /// Approve what a dependency reaches, after reading what changed.
    ///
    /// A build refuses a dependency that reaches more than `khora.lock`
    /// approved -- a capability its code names, a raw socket, an `extern fn`.
    /// This records what it reaches now, and prints what was added and what
    /// went away.
    Approve {
        /// The dependencies to approve.
        #[arg(required_unless_present = "all", conflicts_with = "all")]
        names: Vec<String>,
        /// Approve every dependency.
        #[arg(long)]
        all: bool,
        /// The package or workspace member whose dependencies these are.
        #[arg(long, default_value = ".")]
        path: PathBuf,
    },
    /// Print the dependency tree, with what each package reaches.
    ///
    /// An item `khora.lock` has not approved is marked: the next build
    /// refuses it.
    Tree {
        /// The package to start from.
        #[arg(default_value = ".")]
        path: PathBuf,
        #[command(flatten)]
        locked: LockedFlag,
    },
    /// Report what a release would contain, and what to call it.
    ///
    /// **It never tags and never pushes.** A person stands between "built"
    /// and "visible" on purpose; this reports, and with `--major`, `--minor`
    /// or `--patch` writes one number into the root manifest.
    Release {
        /// The revision to compare against, usually the last release's tag.
        #[arg(long, value_name = "REV")]
        since: String,
        /// The workspace root.
        #[arg(long, default_value = ".")]
        path: PathBuf,
        /// Move the major version, and write it.
        #[arg(long, group = "step")]
        major: bool,
        /// Move the minor version, and write it.
        #[arg(long, group = "step")]
        minor: bool,
        /// Move the patch version, and write it.
        #[arg(long, group = "step")]
        patch: bool,
        /// Draft the release notes into this file.
        ///
        /// A draft. The pre-1.0 rule wants every behavior change described in
        /// both directions, which a commit subject does not contain, so it
        /// leaves that section empty rather than pretending to have written
        /// it. A draft that has been written in is not drafted over.
        #[arg(long, value_name = "FILE")]
        notes: Option<PathBuf>,
        #[command(flatten)]
        locked: LockedFlag,
    },
    /// Show what the build cache holds, or empty it.
    ///
    /// One entry per (sources, compiler, linker, runtime, target, profile).
    /// https://khoralang.com/docs/internals/build/#the-build-cache
    Cache {
        /// Delete every entry.
        #[arg(long)]
        clear: bool,
    },
    /// Raise dependencies' version requirements to their newest releases.
    ///
    /// Each named dependency, or every one in `khora.toml`, is raised to the
    /// newest release on the line it is on (the same major, or the same
    /// `0.minor` before 1.0), the manifest is rewritten, and the dependencies
    /// are resolved again. A newer release on another line is named, not
    /// taken. A `rev` dependency on a branch moves to the branch's head.
    ///
    /// A dependency already in `khora.lock` that now reaches more than was
    /// approved is refused until `khora approve`, as in a build: updating
    /// is not approving.
    ///
    /// The toolchain's own update is `khora toolchain update`. Run with
    /// `--pre`, or outside any project, this still updates the toolchain,
    /// and says so.
    Update {
        /// The dependencies to update. Left out, every one the manifest
        /// declares. A dependency of a dependency may be named too: the
        /// manifest gains a requirement for it.
        dependencies: Vec<String>,
        /// The package or workspace whose dependencies these are.
        #[arg(long, default_value = ".")]
        path: PathBuf,
        /// The toolchain's update, with release candidates: moved to `khora
        /// toolchain update --pre`.
        #[arg(long, hide = true)]
        pre: bool,
    },
    /// Find packages in the package index by name, keyword or description.
    ///
    /// A name match ranks first, then a keyword, then the description; each
    /// hit is printed with the line that installs it. The index is a git
    /// repository kept in `KHORA_HOME`, fetched again when the copy is a day
    /// old; offline, or with the server unreachable, the copy is read and
    /// its age said. `KHORA_INDEX` names another index.
    Search {
        /// The words to look for.
        #[arg(required = true)]
        words: Vec<String>,
        /// Fetch the index now, whatever the age of the copy.
        #[arg(long)]
        refresh: bool,
        /// Also ask each hit's repository for its newest release.
        #[arg(long)]
        versions: bool,
    },
    /// Release the package's version: check it, then tag it and push the tag.
    ///
    /// The tag is `<subdir>/v<version>`, or `v<version>` at the repository
    /// root, on the current commit, with the version read from the manifest
    /// at that commit. Refused, with every problem listed: uncommitted
    /// changes in the package, a commit the remote does not have, a version
    /// already tagged or not newer than its line, a `path` dependency, a
    /// failing `check`, `fmt --check`, `test` or documentation build, and a
    /// version bump smaller than the public API's change since the previous
    /// release, naming each removed or changed item. There is no override
    /// for that one: the fix is the right version number.
    Publish {
        /// The package to release.
        #[arg(long, default_value = ".")]
        path: PathBuf,
        /// Run every check and report, and tag nothing.
        #[arg(long)]
        dry_run: bool,
        #[command(flatten)]
        locked: LockedFlag,
    },
}

impl Command {
    /// Whether this command line said `--locked`.
    ///
    /// Asked of what was parsed, because the argument list is not only
    /// khora's: `khora run . -- --locked` gives the flag to the program. Every
    /// variant is written out, so that a new command has to say which it is
    /// rather than quietly be one that ignores the flag.
    fn asks_locked(&self) -> bool {
        match self {
            Command::Check { locked, .. }
            | Command::Fmt { locked, .. }
            | Command::Test { locked, .. }
            | Command::Bench { locked, .. }
            | Command::Build { locked, .. }
            | Command::Sbom { locked, .. }
            | Command::Doc { locked, .. }
            | Command::Run { locked, .. }
            | Command::Task { locked, .. }
            | Command::Why { locked, .. }
            | Command::Graph { locked, .. }
            | Command::Tree { locked, .. }
            | Command::Release { locked, .. }
            | Command::Publish { locked, .. } => locked.locked,
            Command::Install { locked, .. } => *locked,
            // These two exist to change the lockfile.
            Command::Update { .. } | Command::Approve { .. } => false,
            // These read no lockfile.
            Command::Lex { .. }
            | Command::Parse { .. }
            | Command::Toolchain { .. }
            | Command::Mcp
            | Command::Std { .. }
            | Command::Lsp { .. }
            | Command::New { .. }
            | Command::Cache { .. }
            | Command::Search { .. } => false,
        }
    }

    /// What this command works on, for [`hand_over_if_pinned`] to look the pin
    /// up from. Empty is the working directory, and `None` is a command that is
    /// never handed over, which that function gives the reasons for.
    ///
    /// Only the project itself: `khora build -o out` and `khora run --cwd data`
    /// name directories too, and what those pin says nothing about the program.
    /// Every variant is written out, because a new command with a path that was
    /// missed here would be run by whatever version the caller's directory
    /// asks for, and say nothing.
    fn project(&self) -> Option<&[PathBuf]> {
        match self {
            Command::Check { paths, .. } | Command::Fmt { paths, .. } | Command::Doc { paths, .. } => Some(paths),
            Command::Lex { path }
            | Command::Parse { path, .. }
            | Command::Test { path, .. }
            | Command::Bench { path, .. }
            | Command::Build { path, .. }
            | Command::Sbom { path, .. }
            | Command::Run { path, .. }
            | Command::Tree { path, .. }
            | Command::Install { path, .. }
            | Command::Task { path, .. }
            | Command::Why { path, .. }
            | Command::Graph { path, .. }
            | Command::Approve { path, .. }
            | Command::Release { path, .. }
            | Command::Update { path, pre: false, .. }
            | Command::Publish { path, .. } => Some(std::slice::from_ref(path)),
            Command::Mcp
            | Command::Std { .. }
            | Command::Lsp { .. }
            | Command::Cache { .. }
            | Command::Search { .. } => Some(&[]),
            Command::Toolchain { .. } | Command::New { .. } | Command::Update { pre: true, .. } => None,
        }
    }
}

/// How much stack the compiler gets to walk a program with.
///
/// **A seventy-element list literal used to kill the process.** `[1, 2, ..]`
/// desugars to `Cons(1, Cons(2, ..))`, so a literal of *n* items is a tree *n*
/// deep, and every pass that walks an expression tree -- inference, the
/// reference-counting plan, code generation -- recurses once per level. On the
/// main thread, which Windows gives one megabyte, that ran out at sixty-nine
/// items in a debug build and somewhere past two hundred in a release one. The
/// whole of the output was
///
/// ```text
/// thread 'main' (23940) has overflowed its stack
/// ```
///
/// no file, no line, no note. It was found by somebody writing an ordinary
/// test: a hundred copies of `0.11d`, to show that decimal addition is exact.
///
/// Half a gigabyte, rather than rewriting a dozen recursive walks -- which is
/// what rustc, clang and swiftc all do for the same reason. It costs nothing:
/// the pages are reserved address space and are committed only as they are
/// touched, so a one-line program pays for none of them. Measured, on the
/// literal above: sixty-four megabytes held five hundred elements and not five
/// thousand, and this holds twenty thousand and not sixty.
///
/// It does not *remove* the recursion, so a generated file can still find the
/// new limit, and when it does the process still dies with that one line and
/// no diagnostic. `docs/design/limits.md` states the bargain and what it would
/// take to be rid of it.
const COMPILER_STACK: usize = 512 * 1024 * 1024;

/// Everything the process does, once it has a stack big enough to do it on.
fn run(handed: Handed) -> ExitCode {
    // Parsed first and complained about last: a project pinning a version
    // whose flags this build does not recognize must still work, so a line
    // that is refused here is offered to that version before the refusal is
    // printed.
    let line = parse_line();
    hand_over_if_pinned(line.as_ref().ok().map(|(name, cli)| (name.as_str(), &cli.command)), handed);
    let (_, cli) = line.unwrap_or_else(|why| why.exit());
    match dispatch(cli) {
        Ok(code) => code,
        Err(err) => {
            eprintln!("khora: {err:#}");
            ExitCode::FAILURE
        }
    }
}

/// The command line, with the name of its command.
///
/// `Cli::try_parse`, spelled out for the name: clap knows which word was the
/// command, and taking the first one is wrong for `khora --offline update`.
fn parse_line() -> std::result::Result<(String, Cli), clap::Error> {
    let mut command = with_own_docs(Cli::command());
    let mut matches = command.try_get_matches_from_mut(std::env::args_os())?;
    let name = matches.subcommand_name().unwrap_or_default().to_string();
    let cli = Cli::from_arg_matches_mut(&mut matches).map_err(|why| why.format(&mut command))?;
    Ok((name, cli))
}

/// How often this command had been handed over when it got here, which is what
/// ends the chain in [`hand_over_if_pinned`].
#[derive(Clone, Copy, PartialEq, Eq)]
enum Handed {
    /// Somebody typed it.
    Never,
    /// By a `khora` that may be too old to look at the project it names.
    Once,
    /// The variable names a version that is not this one.
    ///
    /// Two things leave it so. A toolchain up to 0.5.0-rc.3 passes the
    /// variable on to what its tasks start, so in a project pinned to 0.4.0
    /// the `khora` of a task's line is this one with 0.4.0's name in it:
    /// nobody handed it anything. Or a toolchain was linked under a version it
    /// does not report, and was handed the command after all. Looking at the
    /// pin again is right for the first, and costs the second one more start.
    Misnamed,
    /// By one that had been handed it too.
    Twice,
}

impl Handed {
    /// Read from the environment, **and taken out of it**.
    ///
    /// Left there, the variables reached whatever this process starts, and a
    /// `khora` in a task's shell line, or started by a program under `khora
    /// run`, took itself to be handed its command and ignored the pin.
    /// Removed here rather than where each child is started, so that a new way
    /// of starting one cannot forget. What an older toolchain starts still
    /// sees `KHORA_TOOLCHAIN`.
    ///
    /// Called before any other thread exists, since the environment belongs to
    /// the process.
    fn take() -> Handed {
        let active = std::env::var_os(khora_toolchain::ACTIVE);
        let handed = match (active, std::env::var_os(khora_toolchain::FINAL)) {
            (Some(_), Some(_)) => Handed::Twice,
            (Some(name), None) if name == khora_toolchain::RUNNING => Handed::Once,
            (Some(_), None) => Handed::Misnamed,
            // No `khora` sets the second alone, so this one is left over from
            // something else and stops nothing.
            (None, _) => Handed::Never,
        };
        std::env::remove_var(khora_toolchain::ACTIVE);
        std::env::remove_var(khora_toolchain::FINAL);
        handed
    }
}

fn main() -> ExitCode {
    let handed = Handed::take();
    khora_codegen_llvm::outlive_a_file_size_limit();
    // On a thread of our own, for the stack. `main`'s is fixed by the loader
    // before any of this runs, so the size can only be asked for here.
    let worker = std::thread::Builder::new()
        .name("khora".to_string())
        .stack_size(COMPILER_STACK)
        .spawn(move || run(handed));

    match worker {
        // A panic has already printed itself on the way out.
        Ok(handle) => handle.join().unwrap_or(ExitCode::FAILURE),
        // No thread to be had, which is a machine in trouble rather than a
        // program in trouble. Carry on where we are: a small stack is better
        // than refusing to compile at all.
        Err(_) => run(handed),
    }
}

/// `khora toolchain ...`.
#[derive(Subcommand)]
enum ToolchainCommand {
    /// Show what is installed, and which one is running.
    List,
    /// Download and unpack a published release.
    ///
    /// With no version, the newest stable one. Installing a version does not
    /// switch to it; `khora toolchain default` does that.
    Install {
        /// The version to get. Defaults to the newest release.
        version: Option<String>,
        /// Consider release candidates too.
        ///
        /// A candidate is published as a pre-release, which the newest-stable
        /// lookup skips. This means "candidates as well", not "candidates
        /// only": the day after a stable release, the newest release of any
        /// kind is that stable one.
        #[arg(long)]
        pre: bool,
    },
    /// Choose which version a directory with no pin gets.
    ///
    /// A project's own `[toolchain]` pin always wins over this.
    Default {
        /// The version to use. Left out, this says which one is set.
        version: Option<String>,
        /// Go back to using whatever is on the path.
        #[arg(long, conflicts_with = "version")]
        none: bool,
    },
    /// Register a Khora executable as the toolchain for a version.
    ///
    /// For a version you built yourself. `install` is the one that downloads.
    Link {
        /// The version it will be known as.
        version: String,
        /// The executable to register. It is copied, not pointed at.
        path: PathBuf,
    },
    /// Remove an installed toolchain.
    #[command(alias = "unlink")]
    Remove { version: String },
    /// Say which toolchain this directory would use, and why.
    Which {
        #[arg(default_value = ".")]
        path: PathBuf,
    },
    /// Get the newest Khora and make it the default.
    ///
    /// `khora toolchain install` plus `khora toolchain default`, which is what
    /// somebody wants almost every time. The version this replaces stays
    /// installed, so going back is `khora toolchain default <old>`.
    Update {
        /// Consider release candidates too.
        #[arg(long)]
        pre: bool,
    },
}

/// What a compiler built without the backend says to a command that needs it.
/// `so` is what follows from that for the command, comma and all.
#[cfg(not(feature = "llvm"))]
fn no_backend(so: &str) -> anyhow::Error {
    anyhow::anyhow!(
        "this `khora` was built without the LLVM backend{so}. \
         Rebuild with `--features llvm`; see {}",
        khora_diagnostics::docs_url("getting-started/installation/#build-the-compiler-from-source")
    )
}

/// `command` with the documentation links in its help, and in that of every
/// command under it, led to this version's pages.
///
/// The help is written as `///` comments, which take no arguments, so the
/// links in them are written without a version and get it here. One written
/// tomorrow gets it too.
fn with_own_docs(mut command: clap::Command) -> clap::Command {
    use khora_diagnostics::with_docs_urls;
    if let Some(about) = command.get_about().map(|text| with_docs_urls(&text.to_string())) {
        command = command.about(about);
    }
    if let Some(about) = command.get_long_about().map(|text| with_docs_urls(&text.to_string())) {
        command = command.long_about(about);
    }
    command
        .mut_args(|mut arg| {
            if let Some(help) = arg.get_help().map(|text| with_docs_urls(&text.to_string())) {
                arg = arg.help(help);
            }
            if let Some(help) = arg.get_long_help().map(|text| with_docs_urls(&text.to_string())) {
                arg = arg.long_help(help);
            }
            arg
        })
        .mut_subcommands(with_own_docs)
}

/// Runs the command, and says what to exit with.
///
/// **An `ExitCode` rather than a bool**, because `khora run` has to hand back
/// the program's own status. Every other command still answers "did it work",
/// and is mapped at the bottom; only the one that needs a number returns one.
fn dispatch(cli: Cli) -> Result<ExitCode> {
    if cli.offline {
        khora_pkg::set_offline(true);
    }
    LOCKED.store(cli.command.asks_locked(), std::sync::atomic::Ordering::Relaxed);
    let worked = match cli.command {
        Command::Check { paths, since, fix, locked: _ } => check(&paths, since.as_deref(), fix),
        Command::Fmt { paths, check, since, locked: _ } => fmt(&paths, check, since.as_deref()),
        Command::Lex { path } => lex(&path).map(|()| true),
        Command::Parse { path, no_trivia } => parse_cmd(&path, no_trivia),
        Command::Build { path, out, lib, release, no_cache, target, plugin, locked: _ } => {
            // **A plugin is a library**: its `pub extern fn`s are what a host
            // calls, and it has no `main` to run.
            let lib = lib || plugin;
            if plugin {
                select_target(khora_db::PLUGIN_TRIPLE)?;
            }
            if let Some(triple) = target {
                select_target(&triple)?;
            }
            if out.is_some() {
                report_programs_out_leaves_out(&path, lib);
            }
            build(&path, out.as_deref(), lib, release, no_cache, Denied::Refused)
        }
        Command::Release { since, path, major, minor, patch, notes, locked: _ } => {
            let step = match (major, minor, patch) {
                (true, _, _) => Some(release::Step::Major),
                (_, true, _) => Some(release::Step::Minor),
                (_, _, true) => Some(release::Step::Patch),
                _ => None,
            };
            let members = workspace_members(std::slice::from_ref(&path))?.with_context(|| {
                format!(
                    "{} is not a workspace root, and a release is about a workspace",
                    path.display()
                )
            })?;
            release::release(&path, &since, step, notes.as_deref(), &members)
        }
        Command::Cache { clear } => cache_command(clear).map(|()| true),
        Command::Sbom { path, out, locked: _ } => sbom(&path, out.as_deref()).map(|()| true),
        Command::Doc { paths, out, check, locked: _ } => {
            let (paths, out) = doc_targets(paths, out)?;
            doc(&paths, &out, check)
        }
        Command::Install { url, version, rev, subdir, path, locked: _ } => {
            let asked = match (&version, &rev) {
                (Some(version), _) => khora_pkg::Asked::Version(version),
                (None, Some(rev)) => khora_pkg::Asked::Rev(rev),
                (None, None) => khora_pkg::Asked::NewestRelease,
            };
            install(url.as_deref(), asked, subdir.as_deref(), &path).map(|()| true)
        }
        Command::Lsp { stdio: _ } => lsp().map(|()| true),
        Command::Mcp => mcp().map(|()| true),
        Command::Std { command } => std_command(command),
        Command::Toolchain { command } => toolchain(command),
        Command::Run { path, release, no_cache, cwd, locked: _, args } => {
            return run_program(&path, release, no_cache, cwd.as_deref(), &args)
        }
        Command::Task { name, path, since, locked: _ } => match name {
            Some(name) => {
                let members = match workspace_members(std::slice::from_ref(&path))? {
                    Some(members) => {
                        Some(narrow(std::slice::from_ref(&path), &members, since.as_deref())?)
                    }
                    None if since.is_some() => anyhow::bail!(
                        "`--since` selects members of a workspace, and this is not a \
                         workspace root. Run it where the `[workspace]` table is"
                    ),
                    None => None,
                };
                task::run(&path, &name, members.as_deref())
            }
            None => task::list(&path).map(|()| true),
        },
        Command::New { path, lib, service } => {
            let kind = match (lib, service) {
                (_, true) => workspace_cmds::Kind::Service,
                (true, false) => workspace_cmds::Kind::Library,
                (false, false) => workspace_cmds::Kind::Program,
            };
            workspace_cmds::new(&path, kind).map(|()| true)
        }
        Command::Why { name, path, locked: _ } => workspace_cmds::why(&path, &name).map(|()| true),
        Command::Graph { path, dot, locked: _ } => {
            workspace_cmds::graph(&path, dot).map(|()| true)
        }
        Command::Approve { names, all, path } => {
            workspace_cmds::approve(&path, (!all).then_some(names.as_slice())).map(|()| true)
        }
        Command::Tree { path, locked: _ } => workspace_cmds::tree(&path).map(|()| true),
        Command::Update { dependencies, path, pre } => {
            dependencies::must_exist(&path)?;
            if toolchain_update_spelled_old(&dependencies, &path, pre) {
                eprintln!(
                    "note: `khora update` updates a project's dependencies; the toolchain's own \
                     update is `khora toolchain update{}`. This spelling updates the toolchain \
                     when given `--pre` or run outside a project, for this release only.",
                    if pre { " --pre" } else { "" }
                );
                toolchain_update(pre)
            } else {
                update_dependencies(&path, &dependencies).map(|()| true)
            }
        }
        Command::Test { path, filter, no_cache, format, locked: _ } => test(&path, filter.as_deref(), no_cache, format),
        Command::Bench { path, filter, no_cache, locked: _ } => bench(&path, filter.as_deref(), no_cache),
        Command::Search { words, refresh, versions } => search(&words, refresh, versions).map(|()| true),
        Command::Publish { path, dry_run, locked: _ } => publish::publish(&path, dry_run),
    }?;
    if worked {
        upgrade_lockfiles()?;
    }
    Ok(if worked { ExitCode::SUCCESS } else { ExitCode::FAILURE })
}

/// Parse and type check.
///
/// **A workspace root fans out over its members**, one at a time, each as its
/// own package. That is not an optimization to skip: a member's dependencies
/// come from *its* manifest, so checking a whole directory as one compilation
/// resolves one manifest for several programs and finds neither the
/// dependency nor the reason it was missing. `scripts/baseline.sh` had that
/// loop written in shell, with a comment explaining the workaround.
fn check(paths: &[PathBuf], since: Option<&str>, fix: bool) -> Result<bool> {
    let paths = &here_if_empty(paths);
    if let Some(members) = workspace_members(paths)? {
        let members = narrow(paths, &members, since)?;
        return over_members(&members, "check", |directory| {
            let directory = std::slice::from_ref(directory);
            if fix {
                fix_all(directory)?;
            }
            check_one(directory)
        });
    }
    if since.is_some() {
        anyhow::bail!(
            "`--since` selects members of a workspace, and this is not a workspace root. \
             Run it where the `[workspace]` table is"
        );
    }
    if fix {
        fix_all(paths)?;
    }
    check_one(paths)
}

/// Writes every file of a pass, or, on an error before the last rename, none.
///
/// **The failure it prevents: a source file cut short.** Writing in place
/// truncates first, so a full disk or a quota partway through the write
/// leaves the first part of the file and loses the rest. Here each new text
/// goes to a file of its own ([`khora_manifest::saving::Saving::stage`]), and
/// only when every one is written are they renamed over their targets. A
/// rename within one file system replaces the file whole or not at all.
///
/// A target this process may not write is refused before anything is
/// written, by opening it for writing (without truncating): a rename would
/// replace it regardless, since renaming needs only the directory's
/// permission. The mode bits alone are not the question -- `0464` has write
/// bits and its owner still may not write it. A symbolic link is resolved, so
/// its target is replaced and the link kept.
///
/// What it costs, and what it does not deliver: a file with a second hard link
/// is split: the name `--fix` wrote gets the new text, and the other name keeps
/// the old. The renames are not one step across files: if one fails after
/// others succeeded, the error names exactly which files were written and which
/// were not. And nothing is flushed to the disk, so a power cut just afterward
/// can leave a file empty or cut short, for version control to give back.
fn write_pass(changed: &[khora_lint::fixing::Changed]) -> std::result::Result<(), String> {
    let nothing = |file: &khora_lint::fixing::Changed, cause: String| {
        format!("nothing was written: {}{cause}", file.path.display())
    };
    let mut targets = Vec::with_capacity(changed.len());
    for file in changed {
        let target = std::fs::canonicalize(&file.path).map_err(|e| nothing(file, format!(": {e}")))?;
        if std::fs::OpenOptions::new().write(true).open(&target).is_err() {
            return Err(nothing(file, " is read-only".to_string()));
        }
        targets.push((file, target));
    }

    allow_many_open_files();
    let mut saving = khora_manifest::saving::Saving::unflushed();
    let mut staged = Vec::with_capacity(targets.len());
    for (file, target) in &targets {
        staged.push(saving.stage(target, &file.text).map_err(|e| nothing(file, format!(": {e}")))?);
    }

    for (at, (new, (file, _))) in staged.into_iter().zip(&targets).enumerate() {
        if let Err(e) = new.publish() {
            let named = |files: &[(&khora_lint::fixing::Changed, PathBuf)]| -> Vec<String> {
                files.iter().map(|(f, _)| f.path.display().to_string()).collect()
            };
            let (done, not) = (named(&targets[..at]), named(&targets[at..]));
            return Err(format!(
                "writing {} failed ({e}); written: {}; not written: {}",
                file.path.display(),
                if done.is_empty() { "none".to_string() } else { done.join(", ") },
                not.join(", ")
            ));
        }
    }
    Ok(())
}

/// Raises how many files this process may have open, as far as it may itself.
///
/// For [`write_pass`], which holds one for each directory it writes in. The
/// limit a shell on macOS gives is 256, and a pass over more directories than
/// that was refused. What cannot be raised stays as it is, and the pass then
/// says which file it could not write.
fn allow_many_open_files() {
    #[cfg(unix)]
    {
        // As many as macOS takes, where "no limit" is refused.
        const ENOUGH: libc::rlim_t = 10240;
        let mut limit = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
        // SAFETY: both calls are given a `rlimit` this frame owns, the first to
        // fill and the second to read.
        unsafe {
            if libc::getrlimit(libc::RLIMIT_NOFILE, &raw mut limit) == 0 && limit.rlim_cur < ENOUGH.min(limit.rlim_max) {
                limit.rlim_cur = ENOUGH.min(limit.rlim_max);
                libc::setrlimit(libc::RLIMIT_NOFILE, &raw const limit);
            }
        }
    }
}

/// Removes what a killed `khora` was writing in, from the directories these
/// files are in and those of the manifests that govern them.
///
/// Here and not only where a file is written, because the next run may have
/// nothing to write in that directory, and the leftover would stay for good.
fn clear_leftovers<'a>(files: impl Iterator<Item = &'a Path>) {
    let mut directories = BTreeSet::new();
    for file in files {
        let directory = file.parent().filter(|at| !at.as_os_str().is_empty()).unwrap_or(Path::new("."));
        if directories.insert(directory.to_path_buf()) {
            directories.extend(nearest_manifest(directory).and_then(|at| Some(at.parent()?.to_path_buf())));
        }
    }
    for directory in &directories {
        khora_manifest::staging::clear(directory);
    }
}

/// `khora check --fix`: applies every fix a reported finding carries, then
/// leaves the checking to [`check_one`], which runs next.
///
/// **What is fixed is what `khora check` reports**: the findings come from
/// [`khora_lint::reported`] under the manifest's levels, so a lint at `allow`
/// -- the whole `idiomatic` group, unless the project switched it on -- is
/// never rewritten, and neither is a line a pragma allows.
///
/// Only files this command owns, as for lints; `std` and dependencies are
/// never written. A file with a parse or type error is skipped, because a
/// fix's safety argument is about a program that compiles.
///
/// **In passes, until one changes nothing.** Two fixes on nested ranges are
/// never applied together (see [`khora_lint::idiomatic::apply`]), so the
/// inner one waits for the next pass. Bounded, because a fix that undid
/// another would otherwise loop; a program where that happens is left as the
/// last pass wrote it, and the check that follows reports what is left.
///
/// **Each pass is verified before anything is written**, by
/// [`khora_lint::fixing::pass`]: a file whose fixed text would not parse, or
/// a fix that leaves an error anywhere in the compilation, is not written,
/// and is named here as `not fixed`.
///
/// **A file that does not parse stops it**, before any pass: the check behind
/// each fix counts a file's parse errors and cannot see what a fix does to
/// the rest of it.
///
/// **A pass is written whole or not at all** ([`write_pass`]), because it was
/// verified as a set: a fix in one file can depend on one in another.
fn fix_all(paths: &[PathBuf]) -> Result<()> {
    const PASSES: usize = 8;
    let (files, dependencies) = check_files(paths)?;
    clear_leftovers(files.iter().map(PathBuf::as_path).filter(|file| owned(paths, file)));
    let levels = PerManifest::of(paths.iter().map(PathBuf::as_path), |path| lint_levels(Some(path)))?;
    let mut fixed: Vec<(PathBuf, usize)> = Vec::new();
    let mut refused: Vec<khora_lint::fixing::Refused> = Vec::new();
    for _ in 0..PASSES {
        let mut db = KhoraDatabase::new();
        let mut inputs = Vec::with_capacity(files.len());
        for path in &files {
            inputs.push(SourceFile::new(&db, path.clone(), read(path)?));
        }
        dependencies.root(&db, inputs.clone());
        let unparsed: Vec<String> = inputs
            .iter()
            .filter(|file| !khora_db::parse(&db, **file).errors().is_empty())
            .map(|file| file.path(&db).display().to_string())
            .collect();
        if !unparsed.is_empty() {
            println!("not fixed: {} does not parse; fix the parse errors first", unparsed.join(", "));
            break;
        }

        let offer = |db: &KhoraDatabase, file: SourceFile| {
            levels
                .governing(file.path(db))
                .map(|levels| khora_lint::reported(db, file, levels))
                .unwrap_or_default()
                .into_iter()
                .filter_map(|(finding, _)| finding.fix.map(|fix| (finding.lint, fix)))
                .collect()
        };
        let pass = khora_lint::fixing::pass(&mut db, &inputs, &|path| owned(paths, path), &offer);
        for why in pass.refused {
            if !refused.iter().any(|seen| seen.path == why.path && seen.lints == why.lints) {
                refused.push(why);
            }
        }
        if pass.changed.is_empty() {
            break;
        }
        if let Err(failed) = write_pass(&pass.changed) {
            let earlier = if fixed.is_empty() {
                String::new()
            } else {
                let names: Vec<String> = fixed.iter().map(|(path, _)| path.display().to_string()).collect();
                format!(" (an earlier pass wrote {})", names.join(", "))
            };
            anyhow::bail!("{failed}{earlier}");
        }
        for changed in pass.changed {
            match fixed.iter_mut().find(|(seen, _)| *seen == changed.path) {
                Some((_, count)) => *count += changed.fixes.len(),
                None => fixed.push((changed.path, changed.fixes.len())),
            }
        }
    }
    if fixed.is_empty() {
        println!("nothing to fix");
    }
    for (path, count) in &fixed {
        println!("fixed {}: {count} fix(es)", path.display());
    }
    for why in &refused {
        println!("not fixed {} ({}): {}", why.path.display(), why.lints.join(", "), why.why);
    }
    Ok(())
}

/// The members a `--since` diff can reach, reporting what it left out.
///
/// Without `--since`, everything, unchanged. **The report is not optional**: a
/// command that quietly ran a third of what its name implies is one nobody can
/// read a green tick from, and the skipped list is how somebody checks the
/// answer against what they believe they changed.
fn narrow(paths: &[PathBuf], members: &[PathBuf], since: Option<&str>) -> Result<Vec<PathBuf>> {
    let Some(since) = since else { return Ok(members.to_vec()) };
    let root = paths.first().cloned().unwrap_or_else(|| PathBuf::from("."));
    let selection = affected::select(&root, members, since)?;

    if let Some(file) = &selection.everything_because {
        println!(
            "every member, because {} is not inside any of them or anything they depend on",
            file.display()
        );
        return Ok(selection.members);
    }
    if selection.members.is_empty() {
        println!("no member is affected by the changes since {since}");
    } else if !selection.skipped.is_empty() {
        println!(
            "{} of {} member(s) affected since {since}; skipping {}",
            selection.members.len(),
            members.len(),
            selection
                .skipped
                .iter()
                .map(|p| p.display().to_string())
                .collect::<Vec<_>>()
                .join(", ")
        );
    }
    Ok(selection.members)
}

/// Whether `file` is one of the things this command was pointed at.
///
/// A path named on the command line, or under a directory named on it. `std`
/// and anything in the package store are not, which is the whole point: see
/// the call site.
fn owned(paths: &[PathBuf], file: &Path) -> bool {
    let here = |path: &Path| path.canonicalize().map(khora_manifest::readable).ok();
    let Some(file) = here(file) else { return true };
    paths.iter().filter_map(|path| here(path)).any(|root| file == root || file.starts_with(&root))
}

/// `paths`, or the working directory when it is empty.
///
/// **`khora check` and `khora check .` have to be the same command.** They
/// were not: an empty list reached `collect_sources`, which substitutes `.`
/// there and nowhere else, so the bare form walked the whole repository as one
/// compilation while the explicit form fanned out over eight members. Two
/// commands, one name, and the difference was a character somebody did or did
/// not type.
///
/// Normalized here rather than by giving the argument a `default_value`,
/// because clap's default would make `paths` non-empty before anything could
/// tell the two apart -- which is the right answer, and this says why in a
/// place a reader will find it.
fn here_if_empty(paths: &[PathBuf]) -> Vec<PathBuf> {
    if paths.is_empty() {
        vec![PathBuf::from(".")]
    } else {
        paths.to_vec()
    }
}

/// The members of the workspace `paths` names, if it names exactly one and
/// that one is a root.
///
/// One path, because `khora check a b` is a request about two things and
/// fanning either of them out would make the report incomprehensible. And only
/// a root named *directly*: being inside a workspace does not mean a bare
/// `khora check .` in one member should check all of them.
///
/// **A root that cannot be read, or names a member that is not there, is an
/// error and not "no workspace".** Answering `None` for it ran the command on
/// the root as if it were a package, or on the members that were found.
fn workspace_members(paths: &[PathBuf]) -> Result<Option<Vec<PathBuf>>> {
    let [only] = paths else { return Ok(None) };
    let manifest = only.join("khora.toml");
    if !manifest.is_file() {
        return Ok(None);
    }
    let found = khora_manifest::read_workspace(&manifest).map_err(|why| anyhow::anyhow!("{}", why.with_file(&manifest)))?;
    Ok(found.map(|workspace| workspace.members).filter(|members| !members.is_empty()))
}

/// Runs `each` over every member, reporting per member and failing if any did.
///
/// **Every member runs even after one fails.** A monorepo command that stopped
/// at the first failure would make a reader fix one thing, run again, and find
/// the next — which is the loop the shell script had and the reason it was
/// worth replacing.
fn over_members(
    members: &[PathBuf],
    verb: &str,
    mut each: impl FnMut(&PathBuf) -> Result<bool>,
) -> Result<bool> {
    let mut all_clean = true;
    let mut failed = Vec::new();
    for member in members {
        println!("== {} {}", verb, member.display());
        match each(member) {
            Ok(true) => {}
            Ok(false) => {
                all_clean = false;
                failed.push(member.clone());
            }
            Err(why) => {
                // Reported and carried on with, for the reason above. The
                // status still says the run failed.
                eprintln!("khora: {}: {why:#}", member.display());
                all_clean = false;
                failed.push(member.clone());
            }
        }
    }

    // The count either way, so a clean run says how much it covered. "8
    // members clean" is a different claim from "clean", and the second is what
    // a workspace command silently makes when a pattern matched nothing.
    if all_clean {
        println!("\n{} member(s) clean", members.len());
    } else {
        println!(
            "\n{} of {} member(s) failed: {}",
            failed.len(),
            members.len(),
            failed.iter().map(|p| p.display().to_string()).collect::<Vec<_>>().join(", ")
        );
    }
    Ok(all_clean)
}

/// The files `khora check` compiles: the sources, and the programs in
/// `src/bin`. One function, so `--fix` rewrites exactly the files the check
/// that follows it reads.
fn check_files(paths: &[PathBuf]) -> Result<(Vec<PathBuf>, Dependencies)> {
    let (mut files, dependencies) = collect_program(paths)?;

    // **And the programs in `src/bin`, which the walk leaves out.**
    //
    // `walk` skips that directory so a *build* gets one entry point; a check
    // that inherited the skip would pass on a `src/bin` program that does not
    // parse, and `khora build` would then fail on it. That is a check/build
    // split, which is the shape this repository has fixed twice and reopened
    // once — here, by the commit that made `src/bin` real.
    //
    // One compilation rather than one per program: they are distinct modules
    // sharing the package's, so nothing in it is ambiguous, and the only thing
    // a combined check cannot see is a whole-program question like two `main`s
    // in one program — which is the backend's, and is what `build` reports.
    for root in paths {
        if let Some(package) = root.is_dir().then(|| package_of(root)).flatten() {
            for program in binaries(&package) {
                if !files.iter().any(|f| same_file(f, &program)) {
                    files.push(program);
                }
            }
        }
    }

    // **What was named, and not what came with it.** `files` holds `std` too,
    // so it is never empty: `khora check` in a directory with no code said
    // `checked 24 file(s): no errors`, and a CI step in the wrong directory
    // was green.
    for root in paths {
        // `check . packages/one` has named something to check under `.`, and
        // that is asked for its code in its own turn.
        let named_below = paths.iter().any(|other| under(root, other) && !same_file(root, other));
        if !named_below {
            has_code(root, "check")?;
        }
    }
    Ok((files, dependencies))
}

/// An error if `root` is a directory with no Khora code of its own, for the
/// commands whose success would read as "all of it was looked at".
///
/// A toolchain kept under `root` is not its code: a CI job that puts
/// `KHORA_HOME` in its working directory has a `std` there.
fn has_code(root: &Path, verb: &str) -> Result<()> {
    if !root.is_dir() {
        return Ok(());
    }
    let mut own = Vec::new();
    walk(root, &mut own, Files::OfEveryTarget)?;
    if let Some(std_dir) = khora_db::standard_library().filter(|dir| under(root, dir) && !same_file(root, dir)) {
        own.retain(|file| !under(&std_dir, file));
    }
    // The walk leaves `src/bin` out, for a build's sake.
    let programs = package_of(root).map(|package| binaries(&package)).unwrap_or_default();
    if !own.is_empty() || programs.iter().any(|program| under(root, program)) {
        return Ok(());
    }
    let hint = match package_below(root) {
        Some(package) => {
            format!(" itself. There is a package below it, to be named: `khora {verb} {}`", package.display())
        }
        None => String::new(),
    };
    anyhow::bail!("no `.kh` files found in {}{hint}", root.display())
}

/// The first package under `root`, for a message: a walk stops at a manifest,
/// so a directory that only holds packages has nothing of its own.
fn package_below(root: &Path) -> Option<PathBuf> {
    let mut entries: Vec<PathBuf> = std::fs::read_dir(root).ok()?.flatten().map(|e| e.path()).collect();
    entries.sort();
    entries.into_iter().filter(|p| p.is_dir() && !passed_over(p) && !khora_manifest::leads_out(p)).find_map(|directory| {
        if directory.join("khora.toml").is_file() { Some(directory) } else { package_below(&directory) }
    })
}

fn check_one(paths: &[PathBuf]) -> Result<bool> {
    PerManifest::of(paths.iter().map(PathBuf::as_path), |path| report_manifest_warnings(Some(path)))?;
    report_unimportable(paths)?;

    let (files, dependencies) = check_files(paths)?;

    // Through the query database even for a one-shot run, so there is no
    // second code path to drift from the one the language server uses.
    let db = KhoraDatabase::new();
    let mut inputs = Vec::with_capacity(files.len());
    for path in &files {
        let text = read(path)?;
        inputs.push((path, SourceFile::new(&db, path.clone(), text)));
    }
    dependencies.root(&db, inputs.iter().map(|(_, f)| *f).collect());

    // Read once. A file outside any package gets the defaults, so `khora check
    // scratch.kh` works without a manifest.
    let levels = PerManifest::of(paths.iter().map(PathBuf::as_path), |path| lint_levels(Some(path)))?;
    for (_, levels) in &levels.read {
        warn_about_unknown_lints(levels);
    }

    let found = report_findings(&db, paths, &inputs, &levels, Findings::All);
    if found.errors == 0 && found.warnings == 0 {
        println!("checked {} file(s): no errors", files.len());
    } else if found.errors == 0 {
        println!("checked {} file(s): no errors, {} warning(s)", files.len(), found.warnings);
    }
    Ok(found.errors == 0)
}

/// Which findings [`report_findings`] prints.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Findings {
    /// Every one the manifest does not `allow`: `khora check`.
    All,
    /// Errors, and what the manifest denies: `khora build`, whose reader asked
    /// for a program and has `check` for advice.
    #[cfg_attr(not(feature = "llvm"), allow(dead_code))]
    Denied,
}

/// How many of each [`report_findings`] printed.
struct Tally {
    errors: usize,
    warnings: usize,
}

/// Prints what is wrong in `inputs`: the errors in every file, and the lints
/// in the files `paths` names, and says how many errors there were.
///
/// **One function for `check` and `build`**, so that a denied lint is the same
/// words about the same files from both. `build` once did not look at `[lints]`
/// at all: a dropped `Result` that `check` refused was built and shipped.
fn report_findings<P: AsRef<Path>>(
    db: &KhoraDatabase,
    paths: &[PathBuf],
    inputs: &[(P, SourceFile)],
    levels: &PerManifest<khora_lint::Levels>,
    which: Findings,
) -> Tally {
    let mut total = 0usize;
    let mut warnings = 0usize;
    let mut wrong: Vec<&Path> = Vec::new();
    for (path, input) in inputs {
        let path = path.as_ref();
        let parse = khora_db::parse(db, *input);
        let text = input.text(db);
        debug_assert_eq!(parse.syntax().text().to_string(), text);

        // A file that did not parse has no meaningful tree to check, and
        // type errors invented on top of a syntax error are noise.
        if !parse.errors().is_empty() {
            total += parse.errors().len();
            wrong.extend(parse.errors().iter().map(|_| path));
            eprintln!("{}", render_parse_errors(path, text, parse.errors()));
            eprintln!();
            continue;
        }

        let semantic = khora_types::diagnostics(db, *input);
        if !semantic.is_empty() {
            total += semantic.len();
            wrong.extend(semantic.iter().map(|_| path));
            eprintln!("{}", render_hir_errors(path, text, semantic));
            eprintln!();
            // Half of what a lint sees downstream of a type error is an
            // artifact of it.
            continue;
        }

        // **Lints are about code somebody can change.** `collect_sources`
        // hands a compilation the package, its dependencies and all of `std`,
        // because that is what type checking needs; linting the lot means
        // reporting `std` under this package's `[lints]`, which nobody here
        // can act on. Errors above still cover every file, because an error in
        // a dependency does stop this build.
        if !owned(paths, path) {
            continue;
        }

        let Some(levels) = levels.governing(path) else { continue };
        for (finding, level) in khora_lint::reported(db, *input, levels) {
            if which == Findings::Denied && level != LintLevel::Deny {
                continue;
            }
            let error = khora_hir::HirError {
                message: format!("{} [{}]", finding.message, finding.lint),
                range: finding.range,
            };
            // A `warn` lint that prints `error:` and then exits zero teaches
            // people that the word means nothing.
            let severity = match level {
                LintLevel::Deny => Severity::Error,
                _ => Severity::Warning,
            };
            eprintln!(
                "{}",
                render_hir_errors_as(path, text, std::slice::from_ref(&error), severity)
            );
            eprintln!();
            match level {
                LintLevel::Deny => total += 1,
                _ => warnings += 1,
            }
        }
    }
    if total != 0 {
        eprintln!("{total} error(s) across {} file(s)", inputs.len());
        for said in dependencies::misfits(&wrong) {
            eprintln!("\n{said}");
        }
    }
    Tally { errors: total, warnings }
}

/// Warns about what a package offers and nobody can import.
///
/// **Said here because `khora publish` is late to hear it**: the author of a
/// renamed package meets it with a release ready, and a dependent by `path`
/// meets `cannot find module` with nothing saying why. Only for a package
/// that says `publish = true`, since a program's modules are nobody else's.
///
/// A warning: the package compiles, and a rename half done is not a failed
/// check. `khora publish` refuses.
fn report_unimportable(paths: &[PathBuf]) -> Result<()> {
    for directory in paths.iter().filter(|p| p.join("khora.toml").is_file()) {
        let Ok(parsed) = khora_manifest::Manifest::load(&directory.join("khora.toml")) else { continue };
        let Some(package) = parsed.manifest.package().filter(|p| p.publish == Some(true)) else { continue };
        for why in khora_pkg::unimportable(directory, &package.name)? {
            eprintln!("warning: {}: {why}", directory.join("khora.toml").display());
        }
    }
    Ok(())
}

/// Prints what the manifest audit noticed, if anything.
///
/// **Nothing printed these until now.** `khora-manifest` has read every
/// manifest a second time as a tree of keys since it existed, compared it
/// against a hand-written schema, and produced a `Warning` per key the schema
/// does not describe -- and every caller dropped the vector on the floor. A
/// whole module, its schema and its tests, arriving nowhere. Found while
/// giving `explicit-semicolons` a good message to be removed with, which is
/// its own small lesson about who reads a diagnostic. Roadmap 14.20b.
///
/// On stderr and never fatal: a manifest written against a newer toolchain has
/// to stay buildable by an older one, which is the whole reason the audit
/// warns rather than erroring.
///
/// **A manifest that does not load is fatal here**, which is a different thing
/// from a warning: see [`manifest_governing`]. So is a lint policy that cannot
/// be resolved -- a group file that is wrong, a group written as a string, a
/// lint's table with no `level` -- checked here so that `build`, `run`, `test`
/// and `bench` refuse it as `check` does. The manifest crate accepts all three,
/// because only `khora-lint` knows which names are groups; without this the
/// same `khora.toml` would stop `check` and build cleanly.
fn report_manifest_warnings(start: Option<&Path>) -> Result<()> {
    lint_levels(start)?;
    let Some((manifest_path, parsed)) = manifest_governing(start)? else { return Ok(()) };
    if let Some(why) = parsed.manifest.permissions.fs.as_ref().and_then(khora_manifest::FsGrants::grants_no_file) {
        anyhow::bail!("{}", why.with_file(&manifest_path));
    }
    for warning in &parsed.warnings {
        eprintln!("warning: {}: {warning}", manifest_path.display());
    }
    Ok(())
}

/// The manifest nearest `start`, loaded, or `None` outside any package.
///
/// **A manifest that exists and does not load is an error, never an empty
/// one.** Every reader of `[lints]` and `[fmt]` used to take a failed load as
/// "no settings", so one bad entry -- a level spelled `"loud"`, a table missing
/// its `level` -- silently replaced the whole policy with the defaults: every
/// `deny` beside it became a `warn`, and `khora check` exited zero on the
/// program the manifest said must fail. The setting somebody wrote down is the
/// one they stop thinking about, so the silent direction is the harmful one.
///
/// The cost is that a manifest with one mistake in it stops `check`, `build`,
/// `test` and `fmt` until it is fixed, where it used to let them run on the
/// defaults. The error names the file, the line and the key, so that is one
/// edit.
fn manifest_governing(start: Option<&Path>) -> Result<Option<(PathBuf, khora_manifest::Parsed)>> {
    let Some(manifest_path) = start.and_then(nearest_manifest) else { return Ok(None) };
    match khora_manifest::Manifest::load(&manifest_path) {
        Ok(parsed) => Ok(Some((manifest_path, parsed))),
        Err(why) => anyhow::bail!("{why}"),
    }
}

/// What the manifests say about the files a command was given, by manifest.
///
/// **What this prevents: a file judged by another package's settings.**
/// `khora fmt a/x.kh b/y.kh` and `khora check` of the same two read the first
/// one's manifest and held the second to it.
struct PerManifest<T> {
    /// By the manifest's real path; `None` for files that no manifest governs.
    read: Vec<(Option<PathBuf>, T)>,
}

impl<T> PerManifest<T> {
    /// `each` of a path governed by each manifest that governs any of `paths`.
    fn of<'a>(paths: impl Iterator<Item = &'a Path>, mut each: impl FnMut(&Path) -> Result<T>) -> Result<Self> {
        let mut all = PerManifest { read: Vec::new() };
        for path in paths {
            if all.governing(path).is_none() {
                all.read.push((Self::manifest(path), each(path)?));
            }
        }
        Ok(all)
    }

    fn manifest(path: &Path) -> Option<PathBuf> {
        nearest_manifest(path).map(|manifest| manifest.canonicalize().unwrap_or(manifest))
    }

    /// What was read for the manifest that governs `path`, if it was.
    fn governing(&self, path: &Path) -> Option<&T> {
        let manifest = Self::manifest(path);
        self.read.iter().find(|(read, _)| *read == manifest).map(|(_, held)| held)
    }
}

/// The `[fmt]` settings governing `start`, or the formatter's own defaults
/// when there is no manifest or it has no `[fmt]`.
///
/// A manifest that cannot be read is an error, for the reason on
/// [`manifest_governing`]: formatting a tree in the defaults because the
/// `[fmt]` table beside them had a typo rewrites every file against the style
/// the project asked for.
fn fmt_options(start: Option<&Path>) -> Result<khora_fmt::Options> {
    let Some((_, parsed)) = manifest_governing(start)? else {
        return Ok(khora_fmt::Options::default());
    };
    Ok(parsed.manifest.fmt.map_or_else(khora_fmt::Options::default, |table| fmt_style(&table)))
}

/// What a `[fmt]` table asks of the formatter.
fn fmt_style(table: &khora_manifest::Fmt) -> khora_fmt::Options {
    match table.indent_style {
        Some(khora_manifest::IndentStyle::Tab) => khora_fmt::Options::tabs(),
        // Spaces either way: `indent-width` on its own is a width in spaces,
        // because nobody writes `indent-width = 4` meaning four tabs.
        Some(khora_manifest::IndentStyle::Space) | None => match table.indent_width {
            Some(width) => khora_fmt::Options::spaces(width),
            None => khora_fmt::Options::default(),
        },
    }
}

/// How loud each lint is, from the `[lints]` table nearest `start` and the
/// lint groups it can see.
///
/// A manifest that cannot be read is an error, see [`manifest_governing`], and
/// so is a group file that cannot be used or a `[lints]` entry that misuses
/// one: the same silent direction, a policy replaced by the defaults.
fn lint_levels(start: Option<&Path>) -> Result<khora_lint::Levels> {
    let built_in = khora_lint::groups::built_in(khora_db::standard_library().as_deref())?;
    let governing = manifest_governing(start)?;
    let manifest = governing.as_ref().map(|(path, parsed)| (&parsed.manifest, path.as_path()));
    Ok(khora_lint::Levels::new(manifest, built_in)?)
}

/// Complains about a `[lints]` entry that names no lint.
///
/// **A typo here configured nothing and said nothing.** `no-such-lint = "deny"`
/// in a manifest was read, stored and never consulted, so a project that
/// believed it had turned something on had not — and the failure is silent in
/// the direction that matters, because the setting a person writes down is the
/// one they stop thinking about. `khora_lint::LINTS` exists for exactly this
/// and nothing had ever asked it; the constant's own doc comment says it is
/// "so that a manifest naming one that does not exist can be told what does".
///
/// A warning rather than an error. The manifest may be older or newer than the
/// toolchain reading it, and refusing to check a package because a future
/// release added a lint would make the toolchain pin harder to move than it
/// needs to be.
fn warn_about_unknown_lints(levels: &khora_lint::Levels) {
    let unknown = levels.unknown();
    if unknown.is_empty() {
        return;
    }
    for name in unknown {
        eprintln!("warning: `{name}` in `[lints]` is not a lint or a lint group, so it does nothing");
    }
    // Named once at the end rather than once per typo: the list is the same
    // twelve names either way and repeating it is what makes a warning noise.
    eprintln!("note: the lints are {}", khora_lint::LINTS.join(", "));
    let groups: Vec<&str> = levels.group_names().collect();
    if !groups.is_empty() {
        eprintln!("note: the lint groups are {}", groups.join(", "));
    }
    eprintln!();
}

/// Runs the MCP server over stdin and stdout.
///
/// Newline-delimited JSON, unlike `lsp`, which frames with `Content-Length`.
/// Anything this needs to say goes to stderr, because stdout is the protocol.
/// What `khora std` can be asked.
#[derive(Subcommand)]
enum StdCommand {
    /// Find what `std` offers, by name or by what its documentation says.
    ///
    /// **Read out of the compiler's own view of `std`, not out of an index.**
    /// Every entry is the item map over the standard library's real source:
    /// the signature is sliced from the declaration and the description is the
    /// `///` above it. Nothing to regenerate, nothing to fall out of step —
    /// a function added to `std` is findable here the next time this runs, and
    /// one that was removed stops being.
    ///
    /// Private items are left out, because writing code against one produces
    /// "not exported" and that is a worse teacher than never having seen it.
    Search {
        /// What to look for: one word, or several that all have to be there.
        /// Matched against names first, then documentation.
        #[arg(required = true)]
        query: Vec<String>,
        /// How many to show before saying how many more there were.
        #[arg(long, default_value_t = 20)]
        limit: usize,
    },
}

/// `khora std ..`.
fn std_command(command: StdCommand) -> Result<bool> {
    match command {
        StdCommand::Search { query, limit } => {
            let surface = khora_mcp::read_std_surface();
            if surface.is_empty() {
                eprintln!(
                    "khora: no standard library to search. `khora std search` reads the `std` \
                     that ships beside this compiler, and none was found."
                );
                return Ok(false);
            }
            print!("{}", khora_mcp::search(&query.join(" "), limit, &surface));
            Ok(true)
        }
    }
}

fn mcp() -> Result<()> {
    if std::io::IsTerminal::is_terminal(&std::io::stdin()) {
        eprintln!(
            "khora mcp speaks the Model Context Protocol on stdin and stdout, so it is \
             waiting for a JSON message rather than for you. Point an agent at it instead."
        );
    }
    let stdin = std::io::stdin();
    let mut input = stdin.lock();
    let stdout = std::io::stdout();
    let mut output = stdout.lock();
    khora_mcp::serve(&mut input, &mut output)
}

/// `khora toolchain ...`.
fn toolchain(command: ToolchainCommand) -> Result<bool> {
    match command {
        ToolchainCommand::List => {
            let installed = khora_toolchain::installed()?;
            let default = khora_toolchain::install::default_version();
            // **The one on the path is a toolchain too**, and it is not under
            // `toolchains/`: `install.sh` unpacks it into `~/.khora` directly,
            // and that is the whole point — it is the bootstrap, and everything
            // installed afterwards sits beside it rather than replacing it.
            // Leaving it out of this list makes "go back to the one I had"
            // look impossible after the first `khora update`.
            if !installed.iter().any(|t| t.version == khora_toolchain::RUNNING) {
                // No default at all also means this one: an unpinned directory
                // runs whatever is on the path, which is this.
                let chosen = match default.as_deref() {
                    None | Some(khora_toolchain::RUNNING) => "running, default",
                    Some(_) => "running",
                };
                println!("{}  ({chosen}, on your path)", khora_toolchain::RUNNING);
            }
            // After the line above and not instead of it: "nothing installed"
            // as the first words, right after the installer succeeded, read
            // as the install having failed.
            if installed.is_empty() {
                println!(
                    "\nNo other version is installed.\n\n    \
                     khora toolchain install <version>       get a published release\n    \
                     khora toolchain link <version> <path>   register one you built"
                );
                return Ok(true);
            }
            for entry in installed {
                let mut notes = Vec::new();
                if entry.version == khora_toolchain::RUNNING {
                    notes.push("running");
                }
                if default.as_deref() == Some(entry.version.as_str()) {
                    notes.push("default");
                }
                let notes =
                    if notes.is_empty() { String::new() } else { format!("  ({})", notes.join(", ")) };
                println!("{}{notes}", entry.version);
            }
            Ok(true)
        }
        ToolchainCommand::Install { version, pre } => {
            let wanted = match version {
                Some(exact) => khora_toolchain::install::Wanted::Exactly(exact),
                None if pre => khora_toolchain::install::Wanted::Newest,
                None => khora_toolchain::install::Wanted::Latest,
            };
            let version = khora_toolchain::install::resolve(&wanted)?;
            if version == khora_toolchain::RUNNING {
                println!("Khora {version} is already what is running.");
            }
            let build = khora_toolchain::install::build_for(&version)?;
            println!("Khora {version} for {}", build.target);
            if let Some(why) = &build.why {
                println!("  {why}");
            }
            println!("  downloading and verifying");
            let at = khora_toolchain::install::install(&version, &build.target)?;
            println!("  installed at {}", at.display());

            // The first toolchain installed becomes the default, because
            // somebody who has installed exactly one of something did not mean
            // to leave it unused -- **unless it is older than what an unpinned
            // directory runs now**, the build on the path. With no version
            // named, `install` takes the newest *stable* release, which for
            // somebody on a candidate or a source build is older; making it
            // the default sent every unpinned directory back a version that
            // nobody asked for. An unreadable version on either side falls
            // through to the default being set.
            let current = khora_toolchain::install::in_use();
            if khora_toolchain::install::default_version().is_some() {
                println!("\nUse it everywhere:  khora toolchain default {version}");
                println!("Or in one project:  [toolchain] version = \"{version}\" in khora.toml");
            } else if khora_toolchain::install::is_newer(&current, &version) == Some(true) {
                println!(
                    "\nNot made the default: it is older than Khora {current}, which is what \
                     runs where no version is pinned."
                );
                println!("Use it everywhere:  khora toolchain default {version}");
                println!("Or in one project:  [toolchain] version = \"{version}\" in khora.toml");
            } else {
                khora_toolchain::install::set_default(&version)?;
                println!("  and is now the default");
            }
            Ok(true)
        }
        ToolchainCommand::Default { version, none } => {
            if none {
                khora_toolchain::install::clear_default()?;
                println!("the default is the Khora on your path again.");
                return Ok(true);
            }
            match version {
                Some(version) => {
                    khora_toolchain::install::set_default(&version)?;
                    println!("Khora {version} is now the default.");
                }
                None => match khora_toolchain::install::default_version() {
                    Some(version) => println!("{version}"),
                    None => println!(
                        "{}, the one on your path. `khora toolchain default <version>` chooses another",
                        khora_toolchain::RUNNING
                    ),
                },
            }
            Ok(true)
        }
        ToolchainCommand::Link { version, path } => {
            khora_toolchain::reported_version(&path)?;
            let at = khora_toolchain::link(&version, &path)?;
            println!("registered Khora {version} at {}", at.display());
            Ok(true)
        }
        ToolchainCommand::Remove { version } => {
            khora_toolchain::unlink(&version)?;
            // A default naming something that is gone would refuse every
            // command in every unpinned directory, which is a hard state to get
            // out of when the command that fixes it is one of them.
            if khora_toolchain::install::default_version().as_deref() == Some(version.as_str()) {
                khora_toolchain::install::clear_default()?;
                println!("removed Khora {version}, which was the default; the default is the Khora on your path now");
            } else {
                println!("removed Khora {version}");
            }
            Ok(true)
        }
        ToolchainCommand::Update { pre } => toolchain_update(pre),
        ToolchainCommand::Which { path } => {
            // Every half, and which one answered: "0.2.0 because this project
            // says so", "because the workspace above says so" and "because you
            // chose it once" are three different facts, and saying which is
            // the whole point of this command.
            //
            // **The third reason is here because the answer used to be
            // wrong.** A member inheriting the root's pin reported "it is your
            // default" -- the right version by luck, from the wrong place --
            // and somebody who wants to change it needs to be told which
            // manifest actually holds it. See `khora_toolchain::pinned_at`.
            let found = khora_toolchain::pinned_at(&path);
            let pinned = found.as_ref().map(|(version, _)| version.clone());
            let from_pin = pinned.is_some();
            let because = match &found {
                Some((_, manifest)) if pins_here(&path, manifest) => "this project pins it",
                Some(_) => "the workspace pins it",
                None => "it is your default",
            };
            // **The same rule `hand_over_if_pinned` uses**, or this reports a
            // handover that will not happen. A command whose whole job is to
            // say what would run has to agree with what runs.
            let default = if managed_binary() {
                khora_toolchain::install::default_version()
            } else {
                None
            };
            if pinned.is_none() && khora_toolchain::install::default_version().is_some() && default.is_none()
            {
                println!(
                    "no pin here. Your default is Khora {}, but this is a build of the \
                     compiler rather than an installed one, so it runs as itself: Khora {}.",
                    khora_toolchain::install::default_version().unwrap_or_default(),
                    khora_toolchain::RUNNING
                );
                return Ok(true);
            }
            match pinned.or(default) {
                // `list` calls this one the default, and saying here that there
                // is none was the same fact told as its opposite.
                None => println!(
                    "{}, because no version is pinned here and the one on your path is \
                     your default — and that is what is running",
                    khora_toolchain::RUNNING
                ),
                Some(wanted) => {
                    let installed = khora_toolchain::installed()?;
                    let decision = khora_toolchain::decide(
                        Some(&wanted),
                        khora_toolchain::RUNNING,
                        &installed,
                    );
                    let decision = if from_pin { khora_toolchain::or_the_one_on_the_path(decision) } else { decision };
                    match decision {
                        khora_toolchain::Decision::Proceed => {
                            println!("{wanted}, because {because} — and that is what is running")
                        }
                        khora_toolchain::Decision::Handover(t) => println!(
                            "{wanted}, because {because}, at {}\nthis is {}, which would hand over",
                            t.binary.display(),
                            khora_toolchain::RUNNING
                        ),
                        // The status says so too, for a script that asks before
                        // it builds: every command that needs the pin fails.
                        khora_toolchain::Decision::Missing { wanted, available } if from_pin => {
                            println!("{}", khora_toolchain::missing_message(&wanted, &available));
                            return Ok(false);
                        }
                        // A default that is gone stops nothing, and is not a pin.
                        khora_toolchain::Decision::Missing { wanted, .. } => println!(
                            "{}, because your default is Khora {wanted}, which is not installed",
                            khora_toolchain::RUNNING
                        ),
                    }
                }
            }
            Ok(true)
        }
    }
}

/// Whether the pin `khora toolchain which` found belongs to `path` itself.
///
/// The manifest beside `path` -- or the one `path` *is* -- rather than one
/// further up. Canonical on both sides, because `.` and the directory it
/// names are the same place spelled two ways and this comparison is the
/// difference between "this project pins it" and "the workspace pins it".
fn pins_here(path: &Path, manifest: &Path) -> bool {
    let real = |p: &Path| p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
    // Directories, not files: `khora toolchain which src/main.kh` asks about
    // the package holding that file, and comparing the file against a
    // `khora.toml` answers no every time.
    let here = if path.is_dir() { path.to_path_buf() } else { path.parent().unwrap_or(Path::new(".")).to_path_buf() };
    manifest.parent().is_some_and(|directory| real(&here) == real(directory))
}

/// `khora toolchain update`, and the old spelling `khora update`.
///
/// The newest release, installed and made the default. The version it replaces
/// is left on disk: an update that deletes the thing you were using is one you
/// cannot undo at the moment you discover you need to.
fn toolchain_update(pre: bool) -> Result<bool> {
    let wanted = if pre {
        khora_toolchain::install::Wanted::Newest
    } else {
        khora_toolchain::install::Wanted::Latest
    };
    let version = khora_toolchain::install::resolve(&wanted)?;
    // **What will run, not what is running.** `update` is never handed over --
    // it is how a broken default gets replaced -- so it always executes the
    // bootstrap binary, whose own version is frozen at whatever the installer
    // unpacked. `install::in_use` carries the whole story.
    let current = khora_toolchain::install::in_use();

    if current == version {
        println!("Khora {version} is the newest release, and is what you have.");
        return Ok(true);
    }
    // **An update never goes backwards.** A toolchain newer than anything
    // published -- built from source, or a candidate when only stable releases
    // are asked about -- would otherwise be "updated" to an older release and
    // that made the default.
    if khora_toolchain::install::is_newer(&current, &version) == Some(true) {
        let which = if pre { "release" } else { "stable release" };
        println!("Khora {current} is newer than the newest {which}, {version}; nothing to update.");
        return Ok(true);
    }

    println!("Khora {current} → {version}");
    let build = khora_toolchain::install::build_for(&version)?;
    if let Some(why) = &build.why {
        println!("  {why}");
    }
    println!("  downloading and verifying");
    khora_toolchain::install::install(&version, &build.target)?;
    khora_toolchain::install::set_default(&version)?;
    println!("  installed, and now the default");
    println!("\nGo back with:  khora toolchain default {current}");
    Ok(true)
}


/// Whether the running executable is one `KHORA_HOME` manages.
///
/// True for the bootstrap `~/.khora/bin/khora` the installer unpacks and for
/// anything under `~/.khora/toolchains/`; false for a `target/debug/khora`
/// somebody built. See [`hand_over_if_pinned`] for what turns on it.
///
/// Both paths are canonicalized, because on Windows one side arrives with a
/// `\\?\` prefix and the other without, and comparing them as written answers
/// `false` for a binary that is plainly inside the directory. A path that
/// cannot be canonicalized — a home that does not exist yet, which is the
/// ordinary case before the first install — answers `false`, which is the safe
/// direction: it declines to redirect rather than redirecting wrongly.
fn managed_binary() -> bool {
    let Ok(home) = khora_toolchain::home() else { return false };
    let Ok(home) = home.canonicalize() else { return false };
    let Ok(exe) = std::env::current_exe() else { return false };
    let Ok(exe) = exe.canonicalize() else { return false };
    exe.starts_with(&home)
}

/// What to tell somebody whose project does not say which Khora it needs.
///
/// **The message has to carry the fix, because the fix is two lines of TOML
/// nobody can guess.** "Missing [toolchain]" names the hole and leaves the
/// reader to work out the key, the quoting, and which of the versions they have
/// installed to write.
///
/// It names the version now running as the one to write. That is the version
/// that just got far enough to produce this message, so it is the one known to
/// work, and writing it down makes the next run identical to this one -- which
/// is the whole point of a pin.
fn unpinned_message(manifest: &Path) -> String {
    format!(
        "{} does not say which Khora builds this project, and that is required.\n\n\
         Add this to it:\n\n    [toolchain]\n    version = \"{}\"\n\n\
         That is the version running now. `latest` takes the newest release \
         installed on this machine instead, and `latest.rc` includes release \
         candidates -- neither is reproducible, so they are for testing rather \
         than for a project you want built the same way twice.",
        manifest.display(),
        khora_toolchain::RUNNING,
    )
}

/// Hands this invocation to the toolchain the project pins, if that is not us.
///
/// **The project is the one the command names**, and the working directory
/// only when it names none. `khora build app` typed beside `app` was built by
/// the machine's default: an `app` pinned to 0.4.0 got a release candidate's
/// compiler, its lockfile went to a format 0.4.0 cannot read, and a pin to a
/// version that was not installed went unnoticed.
///
/// `line` is the command and its name, or `None` where `clap` rejected the
/// arguments. **A rejected line is still handed over**, by the working
/// directory's pin, so that a project pinning a version with subcommands or
/// flags this build has never heard of works from inside it. From outside it
/// does not: which word is the project is a question only that version's
/// parser could answer, so there the reader gets this build's refusal, or the
/// working directory's version.
///
/// **A toolchain that was handed the command looks again, once.** The one that
/// chose it may have looked in the wrong place: up to 0.5.0-rc.3 they read the
/// working directory's pin whatever the command names, and so does this build
/// for a line it rejects. Where the project named pins another version, the
/// command goes there, and that is the last time.
///
/// **It ends because hand-overs are counted, not because versions agree.**
/// [`Handed`] goes from never to once (or misnamed) to twice and nowhere else,
/// and a process at twice returns at the top. A version up to 0.5.0-rc.3 stops sooner, at
/// the first variable. So there are three processes at most, and nothing
/// about them matters to that: which versions are installed, how many, what
/// each is filed under, or whether `latest` means the same to all of them. A
/// pin that is not installed ends it at once, with an error. What agreement
/// between versions buys is only that the usual number is one: the toolchain a
/// pin names finds its own version there and carries on.
///
/// **What this does not reach is an older version that was handed the
/// command by an older one**: 0.4.0 on the `PATH` with 0.3.0 the default, say.
/// Neither looks at the project named.
///
/// Returns only when this process should carry on. On Unix the handover
/// replaces the process; on Windows there is no `exec`, so it runs the child
/// and exits with its status. The difference is visible if you look at a
/// process tree and nowhere else.
fn hand_over_if_pinned(line: Option<(&str, &Command)>, handed: Handed) {
    let more = match (handed, line) {
        (Handed::Never, _) => khora_toolchain::ACTIVE,
        (Handed::Once, Some(_)) | (Handed::Misnamed, _) => khora_toolchain::FINAL,
        // Handed over for the working directory's pin already, if it has one,
        // and there is no project to read out of a rejected line. `--version`
        // is one of those, and the installer asks it of a new binary with the
        // variable set to that binary's version, so that it answers for itself.
        (Handed::Once, None) | (Handed::Twice, _) => return,
    };
    // **A rejected line under another version's name is handed over or
    // answered, and never refused for the pin.** `khora --version` in a task
    // of a project pinned to 0.4.0 named the `khora` on the `PATH`, while
    // `khora check` beside it was run by 0.4.0. But an older `khora toolchain
    // link` asks a new binary for its version this way too, from a project
    // whose pin may be the very version being linked.
    let only_asking = handed == Handed::Misnamed && line.is_none();
    // **`khora toolchain ...` never hands over.** It is about the machine
    // rather than the project, and handing it over makes the situation it
    // exists for unrecoverable: inside a project whose pinned version is
    // missing, the pin would refuse to let the command that installs it run.
    // `which` would also report on the toolchain that answered rather than on
    // the decision being asked about.
    // `khora toolchain update`, and the old spelling `khora update` while it
    // still means it, are the other ones, for the same reason: they are how a
    // broken default gets replaced. `khora update` of a project's
    // dependencies is project work and is handed over like a build: the
    // pinned toolchain is the one that writes that project's lockfile --
    // unless that toolchain is older than 0.5, where it is refused below.
    // `khora new` is the third: it runs *before* there is a project, so there
    // is nothing for it to be dispatched by, and the pin it is about to write
    // should be the version somebody chose to run.
    let raw = || std::env::args_os().skip(1);
    let (name, project) = match line {
        Some((name, command)) => (name.to_string(), command.project()),
        // Only the first word is read, which is the command in every line that
        // starts with one.
        None => {
            let name = raw().next().unwrap_or_default().to_string_lossy().into_owned();
            // Outside a project there is no pin to hand over to, so `--pre` is
            // the only old spelling this has to recognize.
            let exempt = matches!(name.as_str(), "toolchain" | "new") || (name == "update" && raw().any(|a| a == "--pre"));
            (name, (!exempt).then_some(&[][..]))
        }
    };
    let Some(project) = project else { return };
    // **A path that is not there is what is wrong with the command**, whatever
    // the directory above it pins. `khora build ap` typed inside a project was
    // answered with a pin nobody asked about, and nothing said there is no
    // `ap`. Only in place of a refusal: a command that goes ahead, here or in
    // another version, reports the path itself.
    let refuse = |why: String| -> ! {
        match project.iter().find(|path| matches!(path.try_exists(), Ok(false))) {
            Some(path) => eprintln!("khora: there is no `{}`", path.display()),
            None => eprintln!("khora: {why}"),
        }
        std::process::exit(1)
    };

    let installed = khora_toolchain::installed().unwrap_or_default();
    let status = if project.is_empty() {
        khora_toolchain::pin_status(&std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")))
    } else {
        one_pin(project, &installed).unwrap_or_else(|why| refuse(why))
    };
    let pin = match &status {
        khora_toolchain::Pin::Found(version) => Some(version.clone()),
        _ => None,
    };
    // **A missing pin and a missing default are not the same failure.** A pin
    // is what the project requires, so a version that is not installed stops
    // the command. A default is a preference expressed once, possibly on
    // another day about a toolchain since removed — refusing every command in
    // every unpinned directory over that would be a machine somebody has to
    // repair before they can use it.
    let from_pin = pin.is_some();
    if only_asking && !from_pin {
        return;
    }
    // **A project must say which Khora builds it.** `NoProject` is an empty
    // directory, which is entitled to no opinion -- `khora --version` has to
    // work anywhere. The other two failures are both real and read differently,
    // so they are reported differently.
    //
    // Asked of a toolchain that was handed the command too: the `khora` that
    // handed it over may have looked at another directory. It cannot be said
    // twice, since one that refuses hands nothing over.
    //
    // **`khora lsp` is exempt**, and it is the one exemption that is about the
    // reader rather than about recovery. An editor starts the server by running
    // `khora lsp` in the project directory; a server that exits during startup
    // reaches the reader as "the language server crashed", with the reason in a
    // log they have no reason to open. Refusing to start would trade every
    // diagnostic in the file they are looking at for one they cannot see. The
    // pin still selects the server's version when there is a pin -- that is
    // decided below -- and the first `khora check` in a terminal still says
    // what is missing, in a place somebody is reading.
    let editor = name == "lsp";
    if !editor {
        match &status {
            khora_toolchain::Pin::Missing(manifest) => refuse(unpinned_message(manifest)),
            // **Reported here because nowhere else reports it.** The rest of
            // the CLI defers a manifest error that carries a line and a column
            // to "`khora check` on the manifest", which does not exist:
            // `khora check khora.toml` reads it as Khora source. That was
            // survivable while the manifest was optional decoration. It is not
            // now that a project without a readable pin is a project that
            // cannot say which compiler builds it.
            khora_toolchain::Pin::Unreadable(why) => refuse(why.clone()),
            khora_toolchain::Pin::Found(_) | khora_toolchain::Pin::NoProject => {}
        }
    }
    // **A machine default may only redirect a managed binary**, and a compiler
    // you built and ran by path is not one.
    //
    // Without this, anybody who develops Khora *and* has Khora installed loses
    // their own build silently: `khora update` writes a version into
    // `~/.khora/default`, and from then on `./target/debug/khora` hands every
    // command to the installed release. It surfaced as this repository's own
    // baseline failing with "no linker found" against
    // `~/.khora/toolchains/0.1.0-rc.1/std/ai.kh` — a path from a toolchain
    // nobody in that command had mentioned.
    //
    // A **pin** still redirects anything, because that is a project stating a
    // requirement rather than a machine stating a preference, and the one
    // project that would suffer for it is this one, which pins nothing.
    //
    // rustup draws the same line by a different mechanism: its shims are what
    // redirect, and a binary you built yourself is never a shim.
    //
    // **Nor does a default move a command that was handed over.** It was
    // chosen already, by a `khora` that had the same default to go by.
    let wanted = match pin {
        Some(version) => Some(version),
        None if handed == Handed::Never && managed_binary() => khora_toolchain::install::default_version(),
        None => None,
    };

    let decision = khora_toolchain::decide(
        wanted.as_deref(),
        khora_toolchain::RUNNING,
        &installed,
    );
    let decision = if from_pin { khora_toolchain::or_the_one_on_the_path(decision) } else { decision };
    if only_asking && matches!(decision, khora_toolchain::Decision::Missing { .. }) {
        return;
    }

    // **A dependency `update` is never handed to a toolchain where `update`
    // meant the toolchain's own update.** Handed to 0.4, a request for newer
    // dependencies would install the newest Khora and make it this machine's
    // default, with nothing said about why. `--pre` returned above, so
    // `update` here is the dependency spelling. Refused for a pin that is not
    // installed too: installing it would only lead here.
    if name == "update" {
        let older = match &decision {
            khora_toolchain::Decision::Proceed => None,
            khora_toolchain::Decision::Handover(target) => Some(target.version.as_str()),
            // A machine default that is missing runs this binary instead.
            khora_toolchain::Decision::Missing { wanted, .. } => from_pin.then_some(wanted.as_str()),
        };
        if let Some(version) = older.filter(|version| update_meant_the_toolchain(version)) {
            refuse(format!(
                "this project pins khora {version}, where `update` updated the toolchain: \
                 run `khora toolchain update` for that, or move the pin to 0.5 to update \
                 dependencies"
            ));
        }
    }

    // **The commands 0.5 added are not handed to an older toolchain**, which
    // would answer "unrecognized subcommand" and offer the nearest one it has:
    // `parse` for `approve`. That reads as a typo rather than as the pin.
    // Refused with the reason, installed pin or not, like `update` above.
    if let command @ ("approve" | "publish" | "search" | "tree") = name.as_str() {
        let older = match &decision {
            khora_toolchain::Decision::Proceed => None,
            khora_toolchain::Decision::Handover(target) => Some(target.version.as_str()),
            khora_toolchain::Decision::Missing { wanted, .. } => from_pin.then_some(wanted.as_str()),
        };
        if let Some(version) = older.filter(|version| update_meant_the_toolchain(version)) {
            refuse(format!(
                "`khora {command}` needs Khora 0.5; this project pins khora {version}. Move \
                 the pin to 0.5 or later to use it here"
            ));
        }
    }

    match decision {
        khora_toolchain::Decision::Proceed => {}
        khora_toolchain::Decision::Missing { wanted, .. } if !from_pin => {
            eprintln!(
                "khora: your default is Khora {wanted}, which is not installed. \
                 Running {} instead.\n       Fix it with `khora toolchain install {wanted}` \
                 or `khora toolchain default --none`.",
                khora_toolchain::RUNNING
            );
        }
        khora_toolchain::Decision::Missing { wanted, available } => {
            refuse(khora_toolchain::missing_message(&wanted, &available));
        }
        khora_toolchain::Decision::Handover(target) => {
            let mut command = std::process::Command::new(&target.binary);
            command
                .args(raw())
                .env(khora_toolchain::ACTIVE, &target.version)
                .env(more, &target.version);

            #[cfg(unix)]
            {
                use std::os::unix::process::CommandExt;
                // Only returns on failure.
                let failure = command.exec();
                eprintln!("khora: running {}: {failure}", target.binary.display());
                std::process::exit(1);
            }
            #[cfg(not(unix))]
            {
                match command.status() {
                    Ok(status) => std::process::exit(status.code().unwrap_or(1)),
                    Err(e) => {
                        eprintln!("khora: running {}: {e}", target.binary.display());
                        std::process::exit(1);
                    }
                }
            }
        }
    }
}

/// What the projects a command names say about which Khora to run, as one
/// answer, or why there is none.
///
/// **Two that need two compilers are refused**: one process is one compiler,
/// and picking either would build the other project with a version it does not
/// pin. What is compared is the toolchain each pin comes to on this machine,
/// so `latest` beside the version it means is not a disagreement.
///
/// A path in no project has no say. One in a project that pins nothing, or
/// whose manifest cannot be read, is the answer for all of them, because that
/// command would be refused in there.
fn one_pin(
    project: &[PathBuf],
    installed: &[khora_toolchain::Toolchain],
) -> std::result::Result<khora_toolchain::Pin, String> {
    use khora_toolchain::Pin;
    let mut first: Option<(&Path, String)> = None;
    for path in project {
        let wanted = match khora_toolchain::pin_status(path) {
            Pin::NoProject => continue,
            unanswered @ (Pin::Missing(_) | Pin::Unreadable(_)) => return Ok(unanswered),
            Pin::Found(wanted) => wanted,
        };
        let comes_to = |pin: &str| khora_toolchain::decide(Some(pin), khora_toolchain::RUNNING, installed);
        match &first {
            None => first = Some((path, wanted)),
            Some((_, pinned)) if comes_to(pinned) == comes_to(&wanted) => {}
            Some((other, pinned)) => {
                return Err(format!(
                    "`{}` pins Khora {pinned} and `{}` pins Khora {wanted}, and one command is run by \
                     one version. Run it once for each",
                    other.display(),
                    path.display()
                ));
            }
        }
    }
    Ok(first.map_or(Pin::NoProject, |(_, version)| Pin::Found(version)))
}

/// Whether `version` predates the split of `khora update` into the
/// dependencies' update and `khora toolchain update`.
///
/// A 0.5 pre-release counts as having the split: every 0.5 candidate is cut
/// after it. A version that does not parse -- a toolchain linked under a
/// name of somebody's own -- is taken as having it, which hands `update`
/// over as before rather than refusing a toolchain nobody can describe.
fn update_meant_the_toolchain(version: &str) -> bool {
    khora_manifest::Version::parse(version).is_ok_and(|v| (v.major, v.minor) < (0, 5))
}

/// Runs the language server over stdin and stdout.
///
/// Diagnostics go nowhere near stdout, which carries the protocol; anything
/// this needs to say goes to stderr, where an editor shows it in a log.
fn lsp() -> Result<()> {
    if std::io::IsTerminal::is_terminal(&std::io::stdin()) {
        eprintln!(
            "khora lsp speaks the Language Server Protocol on stdin and stdout, so it is \
             waiting for a `Content-Length` header rather than for you. Point an editor \
             at it instead."
        );
    }
    // **`BufReader<Stdin>` rather than `stdin().lock()`.** The server reads on
    // a thread of its own so that it can see what is already queued and check
    // a run of keystrokes once instead of once each; a `StdinLock` holds a
    // mutex guard and cannot cross a thread boundary. `Stdin` itself can, and
    // does its own locking per read, which is the same thing at this
    // granularity because nothing else in this process reads stdin.
    let input = std::io::BufReader::new(std::io::stdin());
    let stdout = std::io::stdout();
    let mut output = stdout.lock();
    khora_lsp::serve(input, &mut output)
}

/// Formats files in place, or reports which would change.
fn fmt(paths: &[PathBuf], check: bool, since: Option<&str>) -> Result<bool> {
    let paths = &here_if_empty(paths);
    if let Some(members) = workspace_members(paths)? {
        let members = narrow(paths, &members, since)?;
        let verb = if check { "check formatting" } else { "format" };
        return over_members(&members, verb, |directory| {
            fmt_one(std::slice::from_ref(directory), check)
        });
    }
    if since.is_some() {
        anyhow::bail!(
            "`--since` selects members of a workspace, and this is not a workspace root. \
             Run it where the `[workspace]` table is"
        );
    }
    fmt_one(paths, check)
}

fn fmt_one(paths: &[PathBuf], check: bool) -> Result<bool> {
    // **Only what was named**, and not `collect_sources`, which is the
    // compiler's question: an entry point's package, its dependencies, and the
    // standard library. Formatting needs none of that -- a file is formatted
    // by itself -- and pulling it in meant `khora fmt examples/ledger_service`
    // reformatted `std`. That was invisible for as long as `[fmt]` was read by
    // nobody and every file used the same two spaces; the moment a member
    // could ask for four, it would have rewritten the standard library in a
    // member's style. Roadmap 14.20a.
    let roots: Vec<PathBuf> =
        if paths.is_empty() { vec![PathBuf::from(".")] } else { paths.to_vec() };
    let mut files = Vec::new();
    for root in &roots {
        gather(root, &mut files)?;
    }

    // **And the programs in `src/bin`, which the walk leaves out.**
    //
    // The same addition `check_one` makes, for the same reason and one step
    // further along. `walk` skips that directory so a *build* gets one entry
    // point; `fmt` inherited the skip and so `khora fmt .` reported "formatted
    // 0 of 5 file(s)" in a package with twenty programs under `src/bin`, and
    // `khora fmt . --check` said "all formatted" about files it had never
    // opened. That last one is the damage: `--check` is what the documented CI
    // recipe runs, so the skip was a green result over code `khora check` and
    // `khora build` do compile -- a check/build split of exactly the shape
    // `check_one`'s comment says this repository has fixed twice and reopened
    // once. It was reopened here.
    //
    // Formatting is per file rather than per compilation, so there is nothing
    // to reason about beyond adding them: each program is formatted by itself
    // under the package's `[fmt]`, which is the style its own package asked
    // for. `same_file` rather than `==` because a program named on the command
    // line and the same program found through its package arrive spelled
    // differently, and reformatting it twice is harmless only until one of the
    // two spellings is what `--check` prints.
    //
    // **Under the root, and not merely in its package.** This is the one place
    // it parts company with `check_one`, and the reason is the paragraph above:
    // a check needs the whole package because a compilation does, while `khora
    // fmt src/models` was asked about `src/models`. `package_of` answers with
    // the enclosing package for any directory inside one, so taking its
    // programs unconditionally would have reformatted `src/bin` from a command
    // that named a sibling directory -- the same overreach as formatting `std`,
    // arrived at from the other side.
    for root in &roots {
        let Some(package) = root.is_dir().then(|| package_of(root)).flatten() else { continue };
        for program in binaries(&package) {
            if under(root, &program) && !files.iter().any(|f| same_file(f, &program)) {
                files.push(program);
            }
        }
    }

    files.sort();
    files.dedup();
    if files.is_empty() {
        anyhow::bail!("no `.kh` files found");
    }
    let options = PerManifest::of(files.iter().map(PathBuf::as_path), |path| fmt_options(Some(path)))?;

    if !check {
        clear_leftovers(files.iter().map(PathBuf::as_path));
    }
    let mut saving = khora_manifest::saving::Saving::unflushed();
    let mut changed = Vec::new();
    let mut failed = 0usize;
    for path in &files {
        let src = read(path)?;
        let options = options.governing(path).context("a file with no settings")?;
        match khora_fmt::format_with(&src, options) {
            // **Compared and written back in the file's own line endings.**
            // The formatter works in `\n`; a file written by an editor that
            // uses `\r\n` is not thereby unformatted, and saying it was made
            // `--check` permanently red on Windows for a correctly formatted
            // tree. Normalizing endings is `.gitattributes`' job, not a
            // formatter's — one that did it would show up as every line
            // changed in a review.
            Ok(out) => {
                let out = khora_fmt::with_line_ending(&out, khora_fmt::line_ending(&src));
                if out == src {
                    continue;
                }
                changed.push(path.clone());
                if !check {
                    saving.save(path, out).with_context(|| format!("writing {}", path.display()))?;
                }
            }
            Err(errors) => {
                // A file that does not parse is left exactly as it is.
                failed += 1;
                eprintln!("{}\n", render_parse_errors(path, &src, &errors));
            }
        }
    }

    if failed > 0 {
        eprintln!("{failed} file(s) could not be parsed and were left unchanged");
    }
    if check {
        for path in &changed {
            println!("would reformat {}", path.display());
        }
        if changed.is_empty() && failed == 0 {
            println!("checked {} file(s): all formatted", files.len());
        }
        return Ok(changed.is_empty() && failed == 0);
    }

    println!("formatted {} of {} file(s)", changed.len(), files.len());
    Ok(failed == 0)
}

/// Runs the tests of everything `path` names.
///
/// **A workspace root fans out over its members**, the way `check` and `fmt`
/// do. It did not, and what it did instead was worse than an error: a root has
/// no `.kh` of its own, so the harness compiled nothing, printed `no tests`
/// and exited 0. `website/content/docs/reference/testing.md` gives the CI
/// baseline as `khora fmt . --check; khora check .; khora test .`, so a
/// workspace following the documented recipe was green having never run a
/// test.
///
/// **Fanned out rather than refused.** `build` refuses a root, because
/// building all of a workspace's programs into one executable is not a reading
/// of anything; "test the workspace" has an obvious reading and it is the one
/// the CI recipe means. And each member's tests are their own compilation for
/// the same reason `check`'s are -- a member's dependencies come from *its*
/// manifest.
fn test(path: &Path, filter: Option<&str>, no_cache: bool, format: TestFormat) -> Result<bool> {
    match format {
        TestFormat::Human => over_workspace(path, "test", |directory| test_one(directory, filter, no_cache)),
        TestFormat::Json | TestFormat::Junit => reported_tests(path, filter, no_cache, format),
    }
}

/// `khora test --format json|junit`: the run, with nothing on stdout but the
/// report.
///
/// **The workspace's own lines go to stderr here.** `== test <member>` and the
/// member count are for a reader, and on stdout they were a line in the
/// middle of a JSON stream that no parser accepts. A member that does not
/// build is reported as an error case in JUnit; in JSON it has no events, and
/// the exit status and stderr say why.
fn reported_tests(path: &Path, filter: Option<&str>, no_cache: bool, format: TestFormat) -> Result<bool> {
    let members = workspace_members(std::slice::from_ref(&path.to_path_buf()))?;
    let packages = members.clone().unwrap_or_else(|| vec![path.to_path_buf()]);
    let mut suites = Vec::new();
    let mut all = true;
    for package in &packages {
        if members.is_some() {
            eprintln!("== test {}", package.display());
        }
        let name = suite_name(package);
        let read_events = format == TestFormat::Junit;
        let suite = test_reported(package, filter, no_cache, read_events, &name).unwrap_or_else(|why| {
            eprintln!("khora: {}: {why:#}", package.display());
            test_report::Suite::not_built(&name, &format!("{why:#}"))
        });
        all &= suite.passed();
        suites.push(suite);
    }
    if format == TestFormat::Junit {
        use std::io::Write as _;
        let mut out = std::io::stdout().lock();
        out.write_all(test_report::junit_document(&suites).as_bytes())?;
        out.flush()?;
    }
    Ok(all)
}

/// What a JUnit `testsuite` is called: the package's directory name, or the
/// file's stem for a file outside a package.
fn suite_name(path: &Path) -> String {
    let real = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    let named = package_of(&real).unwrap_or_else(|| real.with_extension(""));
    named.file_name().map_or_else(|| "tests".to_string(), |n| n.to_string_lossy().into_owned())
}

/// Builds one package's tests and runs them with `--format json`. With
/// `read_events` (for `junit`) the events are read into the suite; without
/// (for `json`) they go straight to stdout, and only the exit status is
/// known here.
#[cfg(feature = "llvm")]
fn test_reported(
    path: &Path,
    filter: Option<&str>,
    no_cache: bool,
    read_events: bool,
    name: &str,
) -> Result<test_report::Suite> {
    use std::process::Stdio;
    has_code(path, "test")?;
    let built = build_harness(path, no_cache, "khora-tests", cache::Kind::Tests, khora_codegen_llvm::compile_tests_of)?;
    let Some(target) = built else {
        return Ok(test_report::Suite::not_built(name, "the tests did not compile; the errors are on stderr"));
    };
    let mut command = harness_command(&target, filter);
    command.args(["--format", "json"]).stderr(Stdio::inherit());
    if !read_events {
        let status = passing::status(&mut command).with_context(|| format!("running {}", target.display()))?;
        stop_if_asked(status);
        say_an_unreported_ending(&target, status);
        return Ok(test_report::Suite::streamed(name, status.success(), &status.to_string()));
    }
    let ran = passing::output(command.stdout(Stdio::piped()))
        .with_context(|| format!("running {}", target.display()))?;
    stop_if_asked(ran.status);
    say_an_unreported_ending(&target, ran.status);
    let status = ran.status.to_string();
    let suite = test_report::Suite::from_events(name, &String::from_utf8_lossy(&ran.stdout), &status);
    // A clean report from a process that failed anyway: the status is the
    // truth, so the suite says it -- or, for a filter that matched nothing,
    // the reason `human` would have printed.
    if !ran.status.success() && suite.passed() {
        let why = suite.nothing_matched(filter).unwrap_or(status);
        return Ok(test_report::Suite::not_built(name, &why));
    }
    Ok(suite)
}

#[cfg(not(feature = "llvm"))]
fn test_reported(
    _path: &Path,
    _filter: Option<&str>,
    _no_cache: bool,
    _read_events: bool,
    _name: &str,
) -> Result<test_report::Suite> {
    Err(no_backend(""))
}

/// Runs the benchmarks of everything `path` names, fanning out for the reason
/// [`test`] does.
fn bench(path: &Path, filter: Option<&str>, no_cache: bool) -> Result<bool> {
    over_workspace(path, "bench", |directory| bench_one(directory, filter, no_cache))
}

/// `each` over the members when `path` is a workspace root, and over `path`
/// itself otherwise.
///
/// The membership question is [`workspace_members`], so only a root named
/// *directly* fans out and `khora test .` inside a member is a request about
/// that member -- the rule `check` and `fmt` already follow.
fn over_workspace(
    path: &Path,
    verb: &str,
    mut each: impl FnMut(&Path) -> Result<bool>,
) -> Result<bool> {
    match workspace_members(std::slice::from_ref(&path.to_path_buf()))? {
        Some(members) => over_members(&members, verb, |member| each(member)),
        None => each(path),
    }
}

/// Builds one package's tests and runs them.
///
/// The executable is written beside the sources rather than into a temporary,
/// so that a failing test can be run again under a debugger without rebuilding
/// — which is the first thing anyone wants and would otherwise need a flag.
#[cfg(feature = "llvm")]
fn test_one(path: &Path, filter: Option<&str>, no_cache: bool) -> Result<bool> {
    has_code(path, "test")?;
    harness(path, filter, no_cache, "khora-tests", cache::Kind::Tests, khora_codegen_llvm::compile_tests_of)
}

/// Compiles one package's `bench` blocks and times them.
#[cfg(feature = "llvm")]
fn bench_one(path: &Path, filter: Option<&str>, no_cache: bool) -> Result<bool> {
    // **Which profile these numbers came from, before any of them.** There is
    // no `--release` here on purpose -- `khora test` and `khora bench` read
    // `KHORA_PROFILE`, and `docs/design/profiles.md` argues that a flag on
    // every subcommand is three ways to say one thing. What was missing is the
    // other half of that bargain: if the profile is not on the command line
    // then it has to be in the output, or a debug number and a release number
    // look identical on the page somebody pastes them into.
    //
    // Measured on a small integer loop, the two differ by about a factor of
    // two, and by much more on anything the optimizer can see through.
    let profile = khora_codegen_llvm::Profile::from_env();
    println!("benchmarks, built {}", profile.name());
    if profile == khora_codegen_llvm::Profile::Debug {
        println!("note: unoptimized. `KHORA_PROFILE=release khora bench` for the other number");
    }
    harness(path, filter, no_cache, "khora-benches", cache::Kind::Benches, khora_codegen_llvm::compile_benches_of)
}

/// The signature `compile_tests_of` and `compile_benches_of` share: the
/// last argument is the package's own files, whose blocks are the ones run.
///
/// Named because `harness` takes one of them and clippy is right that the
/// inline form is unreadable.
#[cfg(feature = "llvm")]
type CompileHarness =
    fn(&dyn khora_db::Db, SourceRoot, &Path, &[SourceFile]) -> Result<(), Vec<khora_codegen_llvm::BuildError>>;

/// Builds a harness executable and runs it.
///
/// **The filter is passed on the command line rather than through the
/// environment**, so the executable left behind behaves the same when somebody
/// runs it directly -- and so that a filter is not an input to the build, and
/// a cached harness serves every filter.
///
/// **Through the build cache, keyed as `build` keys a program**, with `kind`
/// keeping the test runner and the bench runner apart from each other and from
/// the program. `KHORA_FIBERS` is not in the key and must not be: the runtime
/// reads it when the harness starts, so one artifact serves both backends, and
/// its default is in the runtime archive, which is.
#[cfg(feature = "llvm")]
fn harness(
    path: &Path,
    filter: Option<&str>,
    no_cache: bool,
    name: &str,
    kind: cache::Kind,
    compile: CompileHarness,
) -> Result<bool> {
    let Some(target) = build_harness(path, no_cache, name, kind, compile)? else {
        return Ok(false);
    };
    run_harness(&target, filter, None)
}

/// Runs a harness executable, in `cwd` where one is given, and says how it
/// ended.
#[cfg(feature = "llvm")]
fn run_harness(target: &Path, filter: Option<&str>, cwd: Option<&Path>) -> Result<bool> {
    let mut command = harness_command(target, filter);
    if let Some(cwd) = cwd {
        command.current_dir(cwd);
    }
    let status = passing::status(&mut command).with_context(|| format!("running {}", target.display()))?;
    stop_if_asked(status);
    say_an_unreported_ending(target, status);
    Ok(status.success())
}

/// Ends `khora` with a harness that a signal ended: whoever sent it wants no
/// report and none of the other members' tests, and its status is the answer.
///
/// A harness that passed all the same goes on to be reported, and
/// [`build_harness`] starts no other.
#[cfg(feature = "llvm")]
fn stop_if_asked(status: std::process::ExitStatus) {
    if passing::heard() && !status.success() {
        passing::end_like(status);
    }
}

/// The tests of the package at `directory`, run from inside it.
///
/// **For a package that is not where the person is standing**, as `khora
/// publish` tests a copy: a test reading `data/names.txt` would otherwise
/// read the original's, and pass on a file the copy does not have.
#[cfg(feature = "llvm")]
fn test_inside(directory: &Path) -> Result<bool> {
    has_code(directory, "test")?;
    let compile = khora_codegen_llvm::compile_tests_of;
    let Some(target) = build_harness(directory, false, "khora-tests", cache::Kind::Tests, compile)? else {
        return Ok(false);
    };
    let passed = run_harness(&target, None, Some(directory))?;
    // Its last test can have passed first, and a release must not go out.
    if passing::heard() {
        anyhow::bail!("stopped by a signal");
    }
    Ok(passed)
}

#[cfg(not(feature = "llvm"))]
fn test_inside(directory: &Path) -> Result<bool> {
    test_one(directory, None, false)
}

/// Says on stderr how a harness ended, when it ended some way the runtime
/// never ends it and so could not have said anything itself.
///
/// **What it prevents: a red run with both streams empty.** The runtime ends a
/// run by exiting 0, 1, 2 or 134, or by dying of the stack overflow it has
/// just reported; anything else -- a `SIGKILL` from an out-of-memory killer or
/// an operating system that refused the executable, an abort inside a C
/// library -- came from outside, and nothing in the process wrote a word.
///
/// It costs a status check per run. It cannot say *who* killed the process,
/// only how it ended.
#[cfg(feature = "llvm")]
fn say_an_unreported_ending(target: &Path, status: std::process::ExitStatus) {
    /// `STATUS_STACK_OVERFLOW`, which the runtime's handler reports first.
    #[cfg(windows)]
    const OVERFLOW: i32 = 0xC000_00FD_u32 as i32;
    let reported = match status.code() {
        Some(0 | 1 | 2 | 134) => true,
        #[cfg(windows)]
        Some(OVERFLOW) => true,
        Some(_) => false,
        None => {
            #[cfg(unix)]
            {
                use std::os::unix::process::ExitStatusExt;
                // Numbered here rather than through `libc`, which this crate
                // does not otherwise need: `SIGSEGV` is 11 everywhere, and
                // `SIGBUS` 7 on Linux and 10 on macOS and the BSDs. `SIGINT`
                // is a person pressing Ctrl-C, who knows how it ended.
                const SIGINT: i32 = 2;
                const SIGSEGV: i32 = 11;
                #[cfg(any(target_os = "linux", target_os = "android"))]
                const SIGBUS: i32 = 7;
                #[cfg(not(any(target_os = "linux", target_os = "android")))]
                const SIGBUS: i32 = 10;
                matches!(status.signal(), Some(SIGSEGV | SIGBUS | SIGINT))
            }
            #[cfg(not(unix))]
            false
        }
    };
    if !reported {
        eprintln!("khora: {} ended with {status}, which it could not report", target.display());
    }
}

/// The harness executable, started with the filter on its command line.
#[cfg(feature = "llvm")]
fn harness_command(target: &Path, filter: Option<&str>) -> std::process::Command {
    let mut command = std::process::Command::new(target);
    if let Some(want) = filter {
        command.args(["--filter", want]);
    }
    command
}

/// Builds a harness executable, or takes it from the cache: its path, or
/// `None` when it did not compile (the errors are already on stderr).
#[cfg(feature = "llvm")]
fn build_harness(
    path: &Path,
    no_cache: bool,
    name: &str,
    kind: cache::Kind,
    compile: CompileHarness,
) -> Result<Option<PathBuf>> {
    if passing::heard() {
        anyhow::bail!("not run, because a signal stopped the ones before it");
    }
    // `test` and `bench` both arrive here, and both compile a program from the
    // same manifest `build` would have read. See the note in `build`.
    report_manifest_warnings(Some(path))?;
    let Loaded { db, inputs, root, natives } = load(path)?;
    // The *package's* first source, not the program's: `inputs` carries the
    // standard library too, and `inputs.first()` is whichever of everything
    // sorts earliest. Outside a package that put `khora-tests` in the
    // toolchain's own `std` directory, which is errata 56 one path further
    // over. Roadmap 16.9.
    // **The blocks run are this package's, and no dependency's.** A
    // dependency's suite runs under its own manifest, by `khora test` there:
    // run here, it was compiled with this package's `[permissions]`, so
    // whether it passed depended on who tested it. See
    // `khora_codegen_llvm::compile_tests_of`, and [`own_files`] for which
    // files are the package's.
    let mine = own_files(path);
    let real = |p: &Path| p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
    let is_mine = |file: &Path| mine.contains(&real(file));
    // **Never `std`'s directory.** With nothing of its own found, the entry
    // used to be whichever input sorted first -- a `std` file -- and a
    // harness for a named file outside any package was written into the
    // toolchain's `std`. A named file is its own entry.
    let named = path.is_file().then(|| path.to_path_buf());
    let entry = inputs
        .iter()
        .map(|(file, _, _)| file)
        .find(|file| is_mine(file))
        .or(named.as_ref())
        .unwrap_or_else(|| &inputs.first().expect("at least one source").0);
    let own: Vec<SourceFile> =
        inputs.iter().filter(|(file, _, _)| is_mine(file)).map(|(_, _, f)| *f).collect();
    // The profile `compile_tests` and `compile_benches` read for themselves.
    let profile = khora_codegen_llvm::Profile::from_env();
    let target = artifact(&output_dir(path, entry), name, std::env::consts::EXE_EXTENSION);
    let target = clear_of_files(target, profile, inputs.iter().map(|(file, _, _)| file.as_path()))?;
    make_room_for(&target)?;

    let sources = cache_sources(&inputs);
    let wanted = cache::Inputs {
        sources: &sources,
        profile: profile.name(),
        debug_info: profile.debug_info(),
        kind,
        natives,
        own: inputs.iter().filter(|(file, _, _)| is_mine(file)).map(|(_, text, _)| text.clone()).collect(),
    };
    let (slot, reused) = cache_lookup(&wanted, &target, no_cache);
    if !reused {
        if let Err(errors) = compile(&db as &dyn khora_db::Db, root, &target, &own) {
            report_build_errors(&inputs, &errors);
            return Ok(None);
        }
        cache_record(&slot, &target, None);
    }
    Ok(Some(target))
}

/// The files whose `test` and `bench` blocks are the package's own, by
/// canonical path.
///
/// **From the walks, not from the disk.** Own is what this package's source
/// walk reaches, minus what any dependency's source walk reaches, plus the
/// file named on the command line. Where a file sits, or how it is linked,
/// never decides it: a rule that asked which package a file's real location
/// is in got two link shapes wrong. A dependency whose `src` links into the
/// app ran its tests in the app's suite, under the app's `[permissions]`, and
/// printed `no tests` in its own; and a package whose `src` links into some
/// other package's directory lost every test it had, to a green `no tests`.
/// The walks are the ones that build the compilation, so the answer is the
/// compilation's own.
///
/// **A file both walks reach is the dependency's.** Its tests run when the
/// dependency is tested, under the dependency's manifest, and nowhere else.
///
/// **The named file is always own**, whatever walk reaches it or none:
/// `khora test bin/s.kh` asks for that file's tests.
///
/// What it costs: the package is walked a second time and every file
/// canonicalized; no manifest is read per file.
#[cfg(feature = "llvm")]
fn own_files(path: &Path) -> std::collections::HashSet<PathBuf> {
    let real = |p: &Path| p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
    let package = package_of(path);
    let mut walked = Vec::new();
    // A walk that fails leaves the set short, and the harness then runs
    // fewer tests than it might; `load` already walked the same tree and
    // would have failed first, and so would `dependencies_of` below.
    let _ = gather(package.as_deref().unwrap_or(path), &mut walked);
    let theirs: std::collections::HashSet<PathBuf> =
        dependency_files(path).iter().map(|file| real(file)).collect();
    let mut own: std::collections::HashSet<PathBuf> =
        walked.iter().map(|file| real(file)).filter(|file| !theirs.contains(file)).collect();
    if path.is_file() {
        own.insert(real(path));
    }
    own
}

/// Every file a dependency's source walk reaches, for the manifest nearest
/// `root`: the resolver's own list, the one the compilation was built from.
///
/// [`dependencies_of`] has already resolved this graph and reported what is
/// wrong with it, and refused what it had to, by the time a harness asks, so
/// a failure here answers with nothing rather than saying it twice. Nothing
/// is also the answer outside a package.
#[cfg(feature = "llvm")]
fn dependency_files(root: &Path) -> Vec<PathBuf> {
    let Some(manifest_path) = nearest_manifest(root) else { return Vec::new() };
    let Ok(store) = khora_pkg::Store::open() else { return Vec::new() };
    khora_pkg::compilation(
        &manifest_path,
        &store,
        khora_pkg::SourceMode::Build { locked: locked_requested() },
    )
    .map(|compilation| compilation.files)
    .unwrap_or_default()
}

#[cfg(not(feature = "llvm"))]
fn test_one(_path: &Path, _filter: Option<&str>, _no_cache: bool) -> Result<bool> {
    Err(no_backend(""))
}

#[cfg(not(feature = "llvm"))]
fn bench_one(_path: &Path, _filter: Option<&str>, _no_cache: bool) -> Result<bool> {
    Err(no_backend(""))
}

/// Whether a command that compiles a program refuses what `[lints]` denies.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Denied {
    /// `khora build`: what it makes is what ships.
    Refused,
    /// `khora run`: half-finished code has to run, and `check` and `build`
    /// are there to say no.
    #[cfg_attr(not(feature = "llvm"), allow(dead_code))]
    LetThrough,
}

/// Whether the lints that the manifest denies find nothing in the files that
/// `khora check` of `path` would lint; prints what they find.
///
/// **Before the cache is asked, and whatever it holds.** `khora run` puts a
/// program there without asking about lints, so an answer taken from it would
/// ship what `check` refuses.
///
/// `loaded` is the compilation the build has already made, for a package whose
/// program is all of it, so that nothing is checked twice.
///
/// What it costs: nothing for a package that denies nothing. Otherwise the
/// lints of the package's own files, and with nothing to compile, the type
/// check that a cached build would have skipped -- so files that were clean are
/// remembered as [`cache::Cache::lints_were_clean`] and not asked again.
#[cfg(feature = "llvm")]
fn nothing_denied(path: &Path, no_cache: bool, loaded: Option<&Loaded>) -> Result<bool> {
    let paths = [path.to_path_buf()];
    let levels = PerManifest::of(std::iter::once(path), |path| lint_levels(Some(path)))?;
    for (_, levels) in &levels.read {
        // A misspelled `deny` would let the build pass and say nothing.
        warn_about_unknown_lints(levels);
    }
    let denied: Vec<&str> = levels
        .read
        .iter()
        .flat_map(|(_, levels)| khora_lint::LINTS.iter().filter(|lint| khora_lint::level(levels, lint) == LintLevel::Deny))
        .copied()
        .collect();
    if denied.is_empty() {
        return Ok(true);
    }

    let whole;
    let loaded = match loaded {
        Some(loaded) => loaded,
        None => {
            let (files, dependencies) = check_files(&paths)?;
            whole = open(path, files, &dependencies)?;
            &whole
        }
    };
    let store = cache::Cache::open().ok();
    let sources = cache_sources(&loaded.inputs);
    let linted = |file: &Path| owned(&paths, file) && levels.governing(file).is_some();
    let digest = store.as_ref().and_then(|store| store.lint_digest(&sources, linted, &denied));
    if let (false, Some(store), Some(digest)) = (no_cache, &store, &digest) {
        if store.lints_were_clean(path, digest) {
            return Ok(true);
        }
    }

    let inputs: Vec<(&PathBuf, SourceFile)> = loaded.inputs.iter().map(|(path, _, file)| (path, *file)).collect();
    let mine = || inputs.iter().filter(|(file, _)| owned(&paths, file));
    // An error is the compiler's to report, unless a lint is denied as well:
    // then both are said at once, as `check` does.
    let checks = |file: SourceFile| {
        khora_db::parse(&loaded.db, file).errors().is_empty() && khora_types::diagnostics(&loaded.db, file).is_empty()
    };
    let refused = mine().any(|(file, input)| {
        checks(*input)
            && levels.governing(file).is_some_and(|levels| {
                khora_lint::reported(&loaded.db, *input, levels).iter().any(|(_, level)| *level == LintLevel::Deny)
            })
    });
    if refused {
        report_findings(&loaded.db, &paths, &inputs, &levels, Findings::Denied);
        return Ok(false);
    }
    if let (Some(store), Some(digest)) = (&store, &digest) {
        if mine().all(|(_, input)| checks(*input)) {
            store.remember_clean_lints(path, digest);
        }
    }
    Ok(true)
}

/// Compiles a single file to a native executable.
///
/// Semantic errors are reported through the same renderer `check` uses, so a
/// diagnostic reads identically whichever command surfaced it.
#[cfg(feature = "llvm")]
fn build(
    path: &Path,
    out: Option<&Path>,
    lib: bool,
    release: bool,
    no_cache: bool,
    denied: Denied,
) -> Result<bool> {
    one_program(path, "build")?;
    // **`check` is not the only command that has to say this.** These warnings
    // were reported from `check_one` and nowhere else, so a key nothing reads
    // was invisible to every command that produces an artifact -- and the most
    // important of them says, in as many words, that a misspelled
    // `[permissions]` table leaves the program running unsandboxed. That is a
    // sentence with exactly one useful moment to arrive, and `build` was the
    // one command that never printed it. `run` reaches this through `build`.
    // Roadmap 16.5.
    report_manifest_warnings(Some(path))?;

    // `check` of a package reads its `src/bin` programs too, and no one
    // program here holds them all, so that package is asked about as a whole
    // and before anything is built. Every other one is asked in `build_one`,
    // which has it loaded.
    let several = path.is_dir() && package_of(path).is_some_and(|root| !binaries(&root).is_empty());
    if several && denied == Denied::Refused && !nothing_denied(path, no_cache, None)? {
        return Ok(false);
    }
    let denied = if several { Denied::LetThrough } else { denied };

    // **A package with a `src/bin` builds every program in it.**
    //
    // Cargo's rule, and the one that makes the directory worth having: a
    // maintenance program that is only built when somebody remembers to name
    // it is a maintenance program that has not compiled in six months. `--out`
    // names one file and so cannot mean all of them; `--lib` is about the
    // package's own interface and has nothing to do with its programs.
    //
    // Each is its own compilation. They share the package's modules and not
    // each other's, which is what stops two `main`s from meeting.
    if out.is_none() && !lib && path.is_dir() {
        if let Some(root) = package_of(path) {
            let others = binaries(&root);
            if !others.is_empty() {
                let own = root.join("src").join("main.kh").is_file().then(|| path.to_path_buf());
                let programs: Vec<PathBuf> = own.into_iter().chain(others).collect();
                // Every one is asked about before the first is built, or the
                // refusal of the last would come after the others were written.
                for program in &programs {
                    let sources = std::iter::once(program.as_path());
                    refuse_to_overwrite(&executable_for(program)?, lib, profile_for(release), sources)?;
                }
                let mut every = true;
                for program in &programs {
                    every &= build_one(program, None, lib, release, no_cache, denied)?;
                }
                return Ok(every);
            }
        }
    }
    build_one(path, out, lib, release, no_cache, denied)
}

/// Makes `--target` the triple this whole process builds for.
///
/// **By setting `KHORA_TARGET`, which is the one place the answer lives.**
/// Which `std` files are read, which machine code is emitted for, which
/// runtime archive is linked and what the cache key says are all read from
/// that variable, deep inside the build; a flag threaded through to each of
/// them would be a second source that could disagree with the first, and the
/// failure is a program compiled against one platform's bindings and linked
/// for another. Set before anything else runs, from the main thread, and never
/// changed afterward.
///
/// A name without a hyphen is refused here rather than accepted: the variable
/// also takes `linux`, `macos` and `windows`, which select `std` files for the
/// host's own architecture, and `--target linux` meaning "this machine" would
/// be a flag that does not do what it says.
fn select_target(triple: &str) -> Result<()> {
    if !triple.contains('-') {
        anyhow::bail!(
            "`--target {triple}` is not a target triple. Name one in full, such as \
             `x86_64-unknown-linux-musl` or `aarch64-unknown-linux-gnu`"
        );
    }
    std::env::set_var("KHORA_TARGET", triple);
    Ok(())
}

/// Says what `--out` left out.
///
/// **`--out` names one file, so it can only mean the package's own program**
/// -- but the silence made `khora build apps/cli --out dist/cli` look like
/// `khora build apps/cli` with a nicer path, when it had quietly stopped
/// building `report`. Somebody who wants both has to know there is a second
/// command to run, and this is the only moment they can learn it.
///
/// Called from the `build` arm of `dispatch` rather than from [`build`]
/// itself, because `run` passes an `--out` of its own to put the executable
/// where it is about to start it, and a note about a flag nobody typed is
/// noise.
#[cfg(feature = "llvm")]
fn report_programs_out_leaves_out(path: &Path, lib: bool) {
    if lib || !path.is_dir() {
        return;
    }
    let Some(root) = package_of(path) else { return };
    let others = binaries(&root);
    if others.is_empty() {
        return;
    }
    let named: Vec<String> = others.iter().map(|p| p.display().to_string()).collect();
    eprintln!(
        "khora: --out names one file, so this builds only {}'s own program. Its `src/bin` \
         {} not built: {}. Name {} with `khora build <path> --out <file>`, or drop --out \
         to build all of them.",
        root.display(),
        if others.len() == 1 { "program is" } else { "programs are" },
        named.join(", "),
        if others.len() == 1 { "it" } else { "them" },
    );
}

/// [`report_programs_out_leaves_out`] in a build with no backend. The `--out`
/// arm reaches it either way.
#[cfg(not(feature = "llvm"))]
fn report_programs_out_leaves_out(_path: &Path, _lib: bool) {}

/// One program, which is what `build` was before `src/bin`.
#[cfg(feature = "llvm")]
fn build_one(
    path: &Path,
    out: Option<&Path>,
    lib: bool,
    release: bool,
    no_cache: bool,
    denied: Denied,
) -> Result<bool> {
    let loaded = load(path)?;
    if denied == Denied::Refused && !nothing_denied(path, no_cache, Some(&loaded))? {
        return Ok(false);
    }
    let Loaded { db, inputs, root, natives } = loaded;

    // `--release` wins over the variable, and the variable is how everything
    // without a flag says it. Passed rather than set, because the linker asks
    // the same question later and has to be given the same answer.
    let profile = profile_for(release);

    // The artifact is named after the module holding `main`, and for a
    // library -- which has none -- after the package's own first source.
    //
    // **"The package's own" is the whole of this.** `inputs` carries the
    // standard library and every dependency as well as the package, sorted by
    // canonical path, so the old fallback of `inputs.first()` took whichever
    // of *those* sorted earliest. Which file that is depends on where the
    // package happens to live:
    //
    //   Linux    project in `/tmp/..`, std in `/mnt/c/..`  -> std wins
    //   Windows  project in `..\AppData\..`, std in `..\dev\..` -> project wins
    //
    // So `khora build . --lib` wrote `ai.so` and `ai.h` into the standard
    // library's own directory on Linux, and passed on Windows by the alphabet.
    // Errata 56.
    // Which files are the package's is [`belonging_to`]'s, shared with `run`.
    let mine = belonging_to(path);
    let entry = inputs
        .iter()
        .find(|(file, text, _)| mine(file) && text.contains("fn main("))
        .or_else(|| inputs.iter().find(|(file, _, _)| mine(file)))
        .or_else(|| inputs.first())
        .expect("at least one source");
    let target = out
        .map(|given| named_as_asked(given, lib))
        .unwrap_or_else(|| default_output(path, &entry.0, lib));
    // Before anything is compiled: the linker's own words for this are "cannot
    // open output file", after it has left an object file beside the directory.
    if target.is_dir() {
        let inside = default_output(path, &entry.0, lib);
        anyhow::bail!(
            "{} is a directory, and the output is one file. Name it: `--out {}`",
            target.display(),
            target.join(inside.file_name().unwrap_or_default()).display()
        );
    }
    refuse_to_overwrite(&target, lib, profile, inputs.iter().map(|(file, _, _)| file.as_path()))?;
    make_room_for(&target)?;

    // **Everything the output depends on**, which is the source plus the
    // toolchain that turns it into bytes. `cache::Cache` is where the argument
    // for each field is; the short version is that a cache whose key is only
    // the source is a cache that hands you last week's compiler's answer.
    let sources = cache_sources(&inputs);
    let wanted = cache::Inputs {
        sources: &sources,
        profile: profile.name(),
        debug_info: profile.debug_info(),
        kind: if lib { cache::Kind::Library } else { cache::Kind::Executable },
        natives,
        own: Vec::new(),
    };
    let (slot, reused) = cache_lookup(&wanted, &target, no_cache);
    if reused {
        return Ok(true);
    }

    let outcome = if lib {
        khora_codegen_llvm::compile_library_with(&db, root, &target, profile)
    } else {
        khora_codegen_llvm::compile_with(&db, root, &target, profile)
    };
    match outcome {
        Ok(()) => {
            let what = if lib { "library" } else { "built" };
            // Stderr, for the reason on the cache-hit line above.
            eprintln!(
                "{what} {} from {} module(s) [{}]",
                target.display(),
                inputs.len(),
                profile.name()
            );
            if lib {
                eprintln!("header {}", target.with_extension("h").display());
            }
            let header = lib.then(|| target.with_extension("h"));
            cache_record(&slot, &target, header.as_deref());
            Ok(true)
        }
        Err(errors) => {
            report_build_errors(&inputs, &errors);
            Ok(false)
        }
    }
}

/// The profile a build with or without `--release` is made in.
#[cfg(feature = "llvm")]
fn profile_for(release: bool) -> khora_codegen_llvm::Profile {
    if release {
        khora_codegen_llvm::Profile::Release
    } else {
        khora_codegen_llvm::Profile::from_env()
    }
}

/// Stops a build to `target` that would write over a file somebody wrote.
///
/// **Refused rather than put somewhere else**, unlike `run`: whoever builds
/// wants the file, and one that is not where it was asked for, or where it
/// always goes, is one they have to go looking for.
#[cfg(feature = "llvm")]
fn refuse_to_overwrite<'a>(
    target: &Path,
    library: bool,
    profile: khora_codegen_llvm::Profile,
    sources: impl Iterator<Item = &'a Path>,
) -> Result<()> {
    match overwrite::of_a_build(target, library, profile.debug_info(), sources) {
        None => Ok(()),
        Some(blocked) => anyhow::bail!(
            "cannot build to {}: {blocked}. Nothing was built. Name another output with `--out`, \
             or move what is there",
            target.display()
        ),
    }
}

/// Where to build a program that is about to be started: `target`, or a place
/// in the cache when a file somebody wrote is in the way there.
///
/// **What this prevents: `khora run prog` replacing `prog`, its own source,
/// with the program.** Nobody named the output, so it can go anywhere, and
/// running the program is what was asked for. It says where, because the
/// executable is not where the documentation puts it.
#[cfg(feature = "llvm")]
fn clear_of_files<'a>(
    target: PathBuf,
    profile: khora_codegen_llvm::Profile,
    sources: impl Iterator<Item = &'a Path>,
) -> Result<PathBuf> {
    let Some(blocked) = overwrite::of_a_build(&target, false, profile.debug_info(), sources) else {
        return Ok(target);
    };
    let aside = cache::Cache::open()
        .and_then(|cache| cache.aside(&target))
        .with_context(|| format!("{blocked}, and there is nowhere else to build the program"))?;
    eprintln!("note: {blocked}, so the program is built to {}", aside.display());
    Ok(aside)
}

/// The cache entry a build is filed under once it has built: empty when the
/// cache could not be opened or the toolchain identified, and after a hit,
/// which has nothing left to file.
#[cfg(feature = "llvm")]
struct CacheSlot {
    store: Option<cache::Cache>,
    key: Option<String>,
}

/// The inputs `cache::Cache::key` reads, for one loaded program.
#[cfg(feature = "llvm")]
fn cache_sources(inputs: &[(PathBuf, String, SourceFile)]) -> Vec<(PathBuf, String)> {
    inputs.iter().map(|(path, text, _)| (path.clone(), text.clone())).collect()
}

/// Whether to say that a build with no cache key is not cached: always, but for
/// one about to stop for want of a linker. That error names the command to run,
/// and a line about the cache in front of it was the first thing somebody read
/// after installing.
///
/// A WebAssembly build does not stop there. `wasm-ld` links it, so with no C
/// driver on the machine it succeeds, uncached, and nothing else says so.
#[cfg(feature = "llvm")]
fn uncached_is_news(triple: Option<&str>, has_c_driver: bool) -> bool {
    has_c_driver || triple.is_some_and(|triple| triple.contains("wasm"))
}

/// Puts the cached artifact for `wanted` at `target`, if there is one.
///
/// True when it did, and the build has nothing left to do. Shared by `build`,
/// `test` and `bench`, which is what makes their keying rules one set: the
/// caller says which artifact it is through `wanted.kind`, and nothing else
/// about the lookup differs.
#[cfg(feature = "llvm")]
fn cache_lookup(wanted: &cache::Inputs<'_>, target: &Path, no_cache: bool) -> (CacheSlot, bool) {
    // A cache that cannot be opened is a cache that is not used. Never fatal:
    // see the module comment.
    let store = cache::Cache::open().ok();
    let key = store.as_ref().and_then(|store| store.key(wanted));
    // **A build that is not cached says so.** The key needs the compiler, the
    // linker and the runtime archive to be identifiable, and if one of them is
    // not this build silently becomes uncacheable -- and so does the next one,
    // and nobody ever finds out why the cache is not working.
    if store.is_some()
        && key.is_none()
        && uncached_is_news(khora_db::code_triple().as_deref(), khora_codegen_llvm::toolchain::linker().is_some())
    {
        eprintln!(
            "khora: the toolchain could not be identified, so this build is not cached"
        );
    }
    // **And the other way to be uncached silently.** `Cache::open` failing left
    // no store, and the message above is guarded on there being one -- so a
    // cache that could not be created said nothing whatever, and the build
    // simply repeated itself for ever with no clue anywhere. Every other way to
    // miss says so; this was the hole.
    if store.is_none() {
        eprintln!("khora: the cache could not be opened, so this build is not cached");
    }

    if let (true, Some(store), Some(key)) = (cache::Cache::explaining(), &store, &key) {
        let _ = store;
        eprintln!("khora: cache key {key}");
    }
    // **A build asked for its IR compiles.** The `.ll` is written while
    // compiling, so a build served from the cache wrote none, said `reused`,
    // and left whatever `.ll` an earlier build had written to be read as this
    // one's. Not in the key: the artifact is the same, and the build still
    // files it, so the next ordinary build is a hit.
    let emitting = khora_codegen_llvm::emit_llvm_wanted();
    if emitting && !no_cache {
        eprintln!(
            "khora: KHORA_EMIT_LLVM is set, so this build compiles rather than using the cache"
        );
    }
    if !no_cache && !emitting {
        if let (Some(store), Some(key)) = (&store, &key) {
            match store.lookup(key, target) {
                Ok(hit) => match cache::Cache::place(&hit, target) {
                    Ok(()) => {
                        // **Stderr, like every other line this command
                        // prints.** `khora run` claims to be usable in a
                        // script the way the executable is, and it was
                        // prepending two lines of build chatter to the
                        // program's own stdout -- so `khora run . | head -1`
                        // read the toolchain's progress rather than the
                        // program's first line, and `2>/dev/null` did not
                        // help because none of it was on stderr. Progress is
                        // not output; the program's output is.
                        eprintln!(
                            "reused {} from the cache [{}, {}]",
                            target.display(),
                            &hit.key[..12],
                            wanted.profile
                        );
                        if wanted.kind == cache::Kind::Library {
                            eprintln!("header {}", target.with_extension("h").display());
                        }
                        return (CacheSlot { store: None, key: None }, true);
                    }
                    // The entry was there and could not be put where it was
                    // wanted. Falling through to a real build is the answer a
                    // person would give.
                    Err(why) => eprintln!("khora: the cache had this build but {why:#}"),
                },
                Err(miss) => {
                    // **An ordinary miss is silent; an anomalous one is not.**
                    // `NoEntry` is this target's first build and is what the
                    // cache is supposed to say most of the time, so printing it
                    // would be noise on every clean checkout. The others all
                    // mean something happened worth knowing -- the key moved on
                    // a target that had one, the entry was evicted, an entry
                    // that does not say what it holds, one whose artifact is
                    // missing or unreadable, one whose artifact is not what was
                    // recorded -- and each is rare enough that saying so costs
                    // nothing.
                    //
                    // `NoEntry` used to mean *the cache is empty*, which made
                    // every new project on a used machine open with an alarm
                    // about a key that had moved. See `cache::Miss::NoEntry`.
                    //
                    // This is the line that was missing. A flaky test said
                    // `built` where it expected `reused`, and the reason was
                    // reachable only with `KHORA_CACHE_EXPLAIN=1` -- which
                    // changes the timing of the thing being measured, and under
                    // which it passed. A diagnosis you cannot switch on without
                    // destroying the evidence is not a diagnosis.
                    //
                    // **And an edit is an ordinary miss too.** `KeyMoved` was
                    // written for the tree nobody changed whose key moved
                    // anyway, and it cannot tell that case from the one that
                    // reaches it constantly: edit a file, build, and the key
                    // has moved because you moved it. So the alarming branch
                    // fired on every rebuild in the edit loop -- errata 66's
                    // shape exactly, one variant along: a question about
                    // whether anything was *unexpectedly* different, answered
                    // by a check that only ever asked whether anything was
                    // different. The cache does not know what you meant to
                    // change, so it stops guessing and leaves the loud version
                    // to `KHORA_CACHE_EXPLAIN`, which is what somebody
                    // investigating a key that should not have moved sets --
                    // and where the previous key, which is the whole value of
                    // the variant, is printed alongside the ingredients that
                    // explain it.
                    let explaining = cache::Cache::explaining();
                    let ordinary =
                        matches!(miss, cache::Miss::NoEntry | cache::Miss::KeyMoved { .. });
                    if explaining || !ordinary {
                        // **`note:` on stdout, not `khora:` on stderr.** A miss
                        // is information about a build that is about to succeed
                        // normally; `khora:` is the prefix on the lines that
                        // report the toolchain failing -- an unrunnable
                        // binary, a manifest that cannot be read, the trap that
                        // ends the process -- and wearing it made a routine
                        // event read as a fault report. Every other non-failure
                        // aside here says `note:` and says it on stdout, beside
                        // the `built` or `reused` line it belongs to, so that a
                        // CI log that redirects stderr for errors is not
                        // sprayed with cache trivia.
                        eprintln!("note: cache miss, {miss}");
                    }
                    if explaining {
                        let held = store.keys();
                        eprintln!(
                            "khora: the cache holds {} entr(y/ies): {}",
                            held.len(),
                            held.join(", ")
                        );
                    }
                }
            }
        }
    }
    (CacheSlot { store, key }, false)
}

/// Files a freshly built `target` under the key [`cache_lookup`] computed.
#[cfg(feature = "llvm")]
fn cache_record(slot: &CacheSlot, target: &Path, header: Option<&Path>) {
    if let (Some(store), Some(key)) = (&slot.store, &slot.key) {
        // Before the store, and unconditionally: a target that built is a
        // target that has a key, whether or not the artifact could be copied
        // into the cache afterwards.
        store.remember(target, key);
        if let Err(why) = store.store(key, target, header) {
            eprintln!("khora: the build worked and did not go into the cache: {why:#}");
        }
    }
}

/// Where an artifact goes when `--out` did not say, and what it is called.
///
/// **A build's output belongs in a directory of its own, not beside the source
/// it came from.** `khora build .` wrote `src/main.exe`, `src/main.exe.o` and
/// `src/main.pdb` into the same directory as `src/main.kh`, so the first
/// `git status` after a first build listed three files nobody recognized
/// sitting among the sources. The proof that this was wrong is that this
/// repository's own `.gitignore` had grown thirty lines of patterns to hide
/// them -- `examples/**/src/*.exe`, `bench/**/src/*.pdb`, `**/khora-tests.exe`
/// -- and `khora new` scaffolded four more into every package it made. A tool
/// that needs an ignore file to be usable has put its output in the wrong
/// place; the ignore file is the bug report.
///
/// So: `<package>/build/<package name>` plus the platform's extension, and one
/// directory to ignore or delete.
///
/// **Named after the package rather than after the file holding `main`.**
/// `build/main.exe` names the entry point where the old path had to, because
/// the file was the only thing there; a directory of its own can say what the
/// program *is*. The stem is still the fallback for a source with no manifest
/// above it.
///
/// **A loose file keeps its neighbor.** `khora build scratch.kh` outside any
/// package writes `scratch.exe` beside it, the way every other compiler
/// answers that, rather than inventing a `build/` next to somebody's scratch
/// file. A directory named on the command line counts as a home even without a
/// manifest, which is what keeps `khora test std` -- the standard library has
/// no `khora.toml` -- out of the standard library's own source directory.
#[cfg(feature = "llvm")]
fn default_output(path: &Path, entry: &Path, lib: bool) -> PathBuf {
    let dir = output_dir(path, entry);
    let stem = || entry.file_stem().unwrap_or_default().to_string_lossy().into_owned();
    // **A program in `src/bin` is named after its file, not its package.**
    // That is the whole of what the directory is for: `src/bin/backfill.kh`
    // is `build/backfill.exe`, beside the package's own `build/<package>.exe`,
    // and two of them do not collide.
    //
    // Asked of `path` -- what the caller named -- rather than of `entry`,
    // which is *found* by looking for `fn main(` among files whose paths are
    // compared against the package root by prefix. That comparison is between
    // two spellings of the same place and answers no when they differ, which
    // is a fallback the old naming survived and this one would not.
    let named = if in_bin_dir(path) {
        path.file_stem().unwrap_or_default().to_string_lossy().into_owned()
    } else if in_bin_dir(entry) {
        stem()
    } else {
        package_of(path).and_then(|root| package_name(&root)).unwrap_or_else(stem)
    };
    artifact(&dir, &named, library_extension(lib))
}

/// Whether `file` is one of a package's `src/bin` programs.
#[cfg(feature = "llvm")]
fn in_bin_dir(file: &Path) -> bool {
    // `.` typed in `src/bin` has that directory for its parent as well, and is
    // not a program: the output for it had no name.
    file.is_file() && file.parent().is_some_and(is_bin_dir)
}

/// The directory [`default_output`] and the test harness write into.
#[cfg(feature = "llvm")]
fn output_dir(path: &Path, entry: &Path) -> PathBuf {
    package_of(path)
        .or_else(|| path.is_dir().then(|| path.to_path_buf()))
        .map(|root| root.join("build"))
        .unwrap_or_else(|| match entry.parent() {
            // **`.` rather than the empty path.** `khora run scratch.kh`
            // names a file with no directory component, so the parent is `""`
            // and the artifact came out as the bare name `scratch` -- which
            // `Command::new` looks up on `PATH` rather than in the directory
            // it was just written to, and the run failed with "No such file
            // or directory" on a file that was right there.
            Some(dir) if dir.as_os_str().is_empty() => PathBuf::from("."),
            Some(dir) => dir.to_path_buf(),
            None => PathBuf::from("."),
        })
}

/// `name` in `dir`, with `extension` if the platform has one.
///
/// Not `Path::with_extension`, which would eat everything after the last dot
/// in a package called `acme.tools`.
#[cfg(feature = "llvm")]
fn artifact(dir: &Path, name: &str, extension: &str) -> PathBuf {
    if extension.is_empty() {
        dir.join(name)
    } else {
        dir.join(format!("{name}.{extension}"))
    }
}

/// The name in `root`'s `[package]`, if it has one.
#[cfg(feature = "llvm")]
fn package_name(root: &Path) -> Option<String> {
    let parsed = khora_manifest::Manifest::load(&root.join("khora.toml")).ok()?;
    parsed.manifest.package.map(|package| package.name)
}

/// Creates the directory an artifact is about to be written into.
///
/// The linker will not make one, and neither will the cache when it places a
/// hit -- so a first build into a fresh `build/` failed at the last step, with
/// an error from `link.exe` about a path rather than anything a person could
/// act on. `--out dist/hello` gets the same courtesy for the same reason.
#[cfg(feature = "llvm")]
fn make_room_for(target: &Path) -> Result<()> {
    let Some(dir) = target.parent() else { return Ok(()) };
    if dir.as_os_str().is_empty() || dir.is_dir() {
        return Ok(());
    }
    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))
}

/// What a shared library is called here, or an executable's extension.
///
/// Not `std::env::consts::DLL_EXTENSION` alone: a Unix shared object also wants
/// the `lib` prefix, which is what `-lname` looks for.
///
/// Only `build` asks, and `build` needs the backend.
#[cfg(feature = "llvm")]
fn library_extension(lib: bool) -> &'static str {
    // **A plugin is a `.wasm` on every host**, which is what a plugin host
    // loads; the host's own `.so` or `.dll` would name a file that is not
    // one. A Worker library keeps the name it has always had.
    if khora_db::is_plugin_target() {
        return "wasm";
    }
    if lib { std::env::consts::DLL_EXTENSION } else { std::env::consts::EXE_EXTENSION }
}

/// The path `--out` asked for, with the platform's extension if it named none.
///
/// **`khora build . --out hello` wrote a file called `hello` on Windows**,
/// which Explorer will not start and `hello` at a prompt will not find. The
/// flag was taken verbatim while the default name went through
/// [`library_extension`], so the two disagreed on exactly the platform where
/// it matters.
///
/// An extension the caller wrote is kept, whatever it is: `--out hello.bin` on
/// Windows stays `hello.bin`, because somebody who typed a suffix meant it and
/// a build system that renames its own output is worse than one that does not.
/// On Unix, where the extension is empty, this adds nothing and `--out hello`
/// is `hello` as it always was.
///
/// Only `build` asks, and `build` needs the backend.
#[cfg(feature = "llvm")]
fn named_as_asked(given: &Path, lib: bool) -> PathBuf {
    let wanted = library_extension(lib);
    if wanted.is_empty() || given.extension().is_some() {
        return given.to_path_buf();
    }
    given.with_extension(wanted)
}

/// `khora run`: compile the program and start it.
///
/// **The build goes through `build`, cache and all**, rather than having a
/// compile path of its own. A `run` that could disagree with `build` about
/// what the program is would be the worst kind of convenience, and the cache
/// is what makes the second run fast enough for this to be the command
/// somebody reaches for.
///
/// The program's exit status becomes ours. That is the whole point of a
/// runner: `khora run` in a script has to behave the way running the
/// executable would, including when the program fails and when somebody stops
/// it ([`passing`]).
#[cfg(feature = "llvm")]
fn run_program(
    path: &Path,
    release: bool,
    no_cache: bool,
    cwd: Option<&Path>,
    args: &[String],
) -> Result<ExitCode> {
    one_program(path, "run")?;
    which_program(path)?;
    let target = clear_of_files(executable_for(path)?, profile_for(release), std::iter::once(path))?;
    if !build(path, Some(&target), false, release, no_cache, Denied::LetThrough)? {
        // `build` has already said what was wrong, at the offending line.
        return Ok(ExitCode::FAILURE);
    }
    // Now, because the status from here on is the program's and says nothing
    // about whether it built.
    upgrade_lockfiles()?;

    // Separated from the program's own output, and on stderr, because the
    // whole of this command's stdout belongs to the program: `khora run` is
    // meant to behave in a script the way running the executable would, and a
    // toolchain line on stdout makes `khora run . | head -1` read the wrong
    // thing.
    eprintln!("running {}\n", target.display());
    // Both flushed before handing the terminal over: the child writes to the
    // same two streams, and a buffered line of ours arriving after its first
    // line is the kind of interleaving nobody can debug.
    use std::io::Write;
    let _ = std::io::stdout().flush();
    let _ = std::io::stderr().flush();

    // **Absolute when the program starts somewhere else.** A relative path to
    // it is looked for from there, so `khora run some/package --cwd
    // some/package`, the use the help describes, found no program.
    let program = match cwd {
        Some(_) => std::path::absolute(&target).with_context(|| format!("finding {}", target.display()))?,
        None => target.clone(),
    };
    let mut command = std::process::Command::new(&program);
    command.args(args);
    if let Some(directory) = cwd {
        // Checked here rather than left to the spawn, because "the program
        // could not be started" is a much worse sentence than the one naming
        // the directory that is not there.
        if !directory.is_dir() {
            anyhow::bail!("--cwd {} is not a directory", directory.display());
        }
        command.current_dir(directory);
    }
    let status = passing::status(&mut command).with_context(|| format!("running {}", target.display()))?;

    match status.code() {
        Some(code) => Ok(ExitCode::from(u8::try_from(code.rem_euclid(256)).unwrap_or(1))),
        // Killed by a signal, which has no exit code to forward. When it is
        // one that asks a program to stop, this ends by it too. Otherwise 1
        // rather than 0, because the program did not finish.
        None => {
            passing::end_like_a_stop(status);
            eprintln!("khora: {} did not exit normally", target.display());
            Ok(ExitCode::FAILURE)
        }
    }
}

/// Refuses a workspace root where exactly one program is meant.
///
/// **Picking a member for somebody is how they end up running the wrong one
/// for ten minutes.** `khora build` at this repository's root used to choose
/// whichever member's source happened to contain `fn main(` first, which was
/// `bench/floor`, silently -- and then print a path deep inside a directory
/// nobody had named. `khora check` and `khora fmt` fan out because doing all
/// of them is a sensible reading of "check the workspace"; building all of
/// them into one executable is not a reading of anything.
#[cfg(feature = "llvm")]
fn one_program(path: &Path, verb: &str) -> Result<()> {
    let Some(members) = workspace_members(std::slice::from_ref(&path.to_path_buf()))? else {
        return Ok(());
    };
    let names: Vec<String> = members.iter().map(|m| m.display().to_string()).collect();
    anyhow::bail!(
        "this is a workspace root, so there is no one program to {verb}. Name a member: {}",
        names.join(", ")
    )
}

/// Refuses a package that has programs but not a default one.
///
/// **`run` takes one program and a package may hold several.** With a
/// `src/main.kh` that is the one; without it, running "the package" is a
/// question with two answers and the failure otherwise arrives from the
/// backend as ``this program has no `main` function``, pointing at whichever
/// module sorted first — which is true and is about the wrong thing, since the
/// package plainly has two programs in `src/bin`.
#[cfg(feature = "llvm")]
fn which_program(path: &Path) -> Result<()> {
    if !path.is_dir() {
        return Ok(());
    }
    let Some(root) = package_of(path) else { return Ok(()) };
    if root.join("src").join("main.kh").is_file() {
        return Ok(());
    }
    let others = binaries(&root);
    if others.is_empty() {
        return Ok(());
    }
    let named: Vec<String> = others
        .iter()
        .map(|p| format!("khora run {}", p.display()))
        .collect();
    anyhow::bail!(
        "this package has no `src/main.kh`, so there is no one program to run. \
         It has {}: {}",
        if others.len() == 1 { "one other".to_string() } else { format!("{} others", others.len()) },
        named.join(", ")
    )
}

/// Whether a file is part of what `path` names, rather than the standard
/// library's or a dependency's: under its package, or outside one, `path`
/// itself or what is under it.
///
/// **What this prevents: a program written into the toolchain.** A
/// compilation's files include `std`, and the output goes beside the first
/// one found here. With no file recognized, that was whichever sorted first,
/// and `khora build scratch.kh` wrote `/…/std/clock_native`. Errata 56 and
/// roadmap 16.9 are the same mistake.
///
/// **Both sides canonical, and one rule for `build` and `run`.** The files are
/// spelled however the caller spelled the root, and `scratch.kh` and
/// `/home/me/scratch.kh` are one file that compares unequal. `run` had that
/// right and `build` compared the one with the other, so a relative path was
/// never found.
#[cfg(feature = "llvm")]
fn belonging_to(path: &Path) -> impl Fn(&Path) -> bool {
    let real = |p: &Path| p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
    let owned = package_of(path).map(|root| real(&root));
    let asked = real(path);
    move |file| match &owned {
        Some(root) => real(file).starts_with(root),
        None if asked.is_dir() => real(file).starts_with(&asked),
        None => real(file) == asked,
    }
}

/// Where `khora run` puts the executable it is about to start.
///
/// The same place `khora build` would, so the two share a cache entry and an
/// output rather than each having their own idea of where a program lives.
#[cfg(feature = "llvm")]
fn executable_for(path: &Path) -> Result<PathBuf> {
    let files = collect_sources(std::slice::from_ref(&path.to_path_buf()))?;
    let mine = belonging_to(path);
    let entry = files
        .iter()
        .find(|file| mine(file) && read(file).is_ok_and(|text| text.contains("fn main(")))
        .or_else(|| files.iter().find(|file| mine(file)))
        .or_else(|| files.first())
        .with_context(|| format!("no `.kh` files under {}", path.display()))?;
    Ok(default_output(path, entry, false))
}

/// `khora run`, in a build that cannot compile anything.
///
/// **The parameters have to match the real one even though none is read.** A
/// stub that drifts is a build that only fails without the feature, which is
/// the configuration nothing was checking: `--cwd` was added to the backend's
/// `run_program` and not to this one, and `cargo build -p khora-cli` stopped
/// compiling for as long as it took somebody to try it. `scripts/baseline.sh`
/// now checks the workspace without the feature for exactly this.
#[cfg(not(feature = "llvm"))]
fn run_program(
    _path: &Path,
    _release: bool,
    _no_cache: bool,
    _cwd: Option<&Path>,
    _args: &[String],
) -> Result<ExitCode> {
    Err(no_backend(", so there is nothing to run"))
}

/// Every source under `path`, parsed, in one compilation.
///
/// One compilation because monomorphization substitutes into a generic
/// function's *body*, so every module's source has to be present at once — the
/// same reason a C++ template lives in a header.
///
/// Returns `Ok(None)`-shaped failure by way of a parse-error report: a program
/// that does not parse has nothing worth compiling, and the errors are already
/// on stderr by then.
#[cfg(feature = "llvm")]
struct Loaded {
    db: KhoraDatabase,
    inputs: Vec<(PathBuf, String, SourceFile)>,
    root: SourceRoot,
    /// What `[build]` links, for the cache key.
    natives: cache::Natives,
}

/// Tells the backend which native libraries the root package asked to link.
///
/// **Only the root manifest is read, and that is the security boundary.** A
/// dependency may ship an archive and declare `extern fn` against it -- that is
/// how a driver package is meant to work -- but it cannot put `-l` on the link
/// line of a program that merely depends on it. A transitive package adding a
/// native library to your build is a supply-chain change with no signal at the
/// place that would have to consent, so the consent is one line in the manifest
/// you own, and every native library a build links can be read off that file.
///
/// Returns what the build cache keys on: the archives it resolved, hashed by
/// content, and the names and search directories it passed on, which are all
/// that is known of a system library. `cache::Natives` has why both.
#[cfg(feature = "llvm")]
fn record_natives(target: &Path) -> Result<cache::Natives> {
    let Some(manifest_path) = nearest_manifest(target) else {
        return Ok(cache::Natives::default());
    };
    let Ok(parsed) = khora_manifest::Manifest::load(&manifest_path) else {
        // Not ours to report: `load` is called again with a real error channel.
        return Ok(cache::Natives::default());
    };
    let Some(build) = parsed.manifest.build.as_ref() else {
        return Ok(cache::Natives::default());
    };
    if build.link.is_empty() && build.link_search.is_empty() {
        return Ok(cache::Natives::default());
    }

    let root = manifest_path.parent().unwrap_or(Path::new("."));
    let mut search = Vec::new();
    for dir in &build.link_search {
        let resolved = root.join(dir);
        if !resolved.is_dir() {
            anyhow::bail!(
                "{}: `build.link-search` names {}, which is not a directory",
                manifest_path.display(),
                resolved.display()
            );
        }
        search.push(std::fs::canonicalize(&resolved).unwrap_or(resolved));
    }

    // Resolved here rather than in the backend, because the cache key needs the
    // file the linker will pick before the linker runs. A name that matches
    // nothing here is not an error: it may be satisfied from a system directory
    // nobody listed, and the linker reports that failure in better words than a
    // guess at this point could.
    let mut archives = Vec::new();
    for name in &build.link {
        for dir in &search {
            for shape in [format!("lib{name}.a"), format!("{name}.lib")] {
                let candidate = dir.join(shape);
                if candidate.is_file() {
                    archives.push(candidate);
                }
            }
        }
    }

    khora_codegen_llvm::set_natives(khora_codegen_llvm::Natives {
        link: build.link.clone(),
        search,
    });
    Ok(cache::Natives {
        archives,
        link: build.link.clone(),
        search: build.link_search.clone(),
    })
}

/// Whether this is the file holding the compiled-in permission grants.
#[cfg(feature = "llvm")]
fn is_grants_module(path: &Path) -> bool {
    path.file_name().is_some_and(|name| name == "grants.kh")
}

/// `std::permissions::grants`, written from `[permissions]`.
///
/// `None` when the manifest narrows nothing, which leaves the file on disk in
/// place -- and that file grants everything. **A missing `[permissions]` table
/// grants everything** is a rule this keeps by doing nothing rather than by
/// generating a permissive answer, so there is one place the default lives and
/// it is a file somebody can read.
///
/// **A category the manifest does not mention takes `default`**, rather than
/// being narrowed because a *different* category was. Mentioning `fs` says
/// nothing about `network` beyond what `default` already said, which is the
/// rule the table follows and the one that makes tightening one thing at a
/// time possible.
///
/// **`default = "deny"` is the whole reason this reads `default` at all.** It
/// did not, for as long as the key has existed: this function asked for `fs`,
/// `env` and `network`, returned `None` when all three were absent, and left
/// the permissive file in place -- so the one line the manifest reference
/// calls "the strict posture" granted everything, and a category left out
/// beside a category written down fell back to `**` rather than to what the
/// program had asked for. `Permissions::grants` had the rule right the whole
/// time and nothing outside a test called it. Roadmap 16.1.
///
/// The patterns are written as Khora string literals by [`khora_string_body`],
/// because a Windows path in a manifest is full of quotes and backslashes and
/// a generated source file that does not parse is the worst of the failures
/// available here -- it would blame `std`.
#[cfg(feature = "llvm")]
fn granted_source(target: &Path) -> Option<String> {
    let manifest_path = nearest_manifest(target)?;
    let parsed = khora_manifest::Manifest::load(&manifest_path).ok()?;
    let permissions = &parsed.manifest.permissions;
    let fs = permissions.fs.clone();
    let env = permissions.env.clone();
    let network = permissions.network.clone();
    let listen = permissions.listen.clone();
    let process = permissions.process.clone();
    let denies_by_default = !permissions.grants_unmentioned();
    if fs.is_none()
        && env.is_none()
        && network.is_none()
        && listen.is_none()
        && process.is_none()
        && !denies_by_default
    {
        return None;
    }
    // `**` and `*` are what the checked-in file says, so a category nobody
    // narrowed comes out of here identical to the default it replaces --
    // unless `default = "deny"` says the absent category grants nothing, in
    // which case the empty list is the whole point.
    let unmentioned_path: Vec<String> =
        if denies_by_default { Vec::new() } else { vec!["**".to_string()] };
    let unmentioned: Vec<String> =
        if denies_by_default { Vec::new() } else { vec!["*".to_string()] };
    let fs = fs.unwrap_or(khora_manifest::FsGrants {
        read: unmentioned_path.clone(),
        write: unmentioned_path,
    });
    Some(render_grants(
        &fs.read,
        &fs.write,
        &env.unwrap_or_else(|| unmentioned.clone()),
        &network.unwrap_or_else(|| unmentioned.clone()),
        &listen.unwrap_or_else(|| unmentioned.clone()),
        &process.unwrap_or(unmentioned),
    ))
}

/// The generated module's text.
///
/// **Built line by line rather than as one literal.** The first version used
/// `\` continuations inside a string, which keep the *source's* indentation in
/// the string -- so every line of the generated module arrived with nine
/// spaces in front of it. Khora does not care, so it parsed and every test
/// passed, and the file somebody opened to check their permissions was
/// crooked. A list of lines cannot do that.
///
/// **Each list is built by one statement per entry, not by a nested
/// expression.** It was one `List::Cons(.., List::Cons(..))` per category,
/// nested once per entry, and the parser refuses anything nested more than
/// 256 deep: a `network` list of 260 hosts made std's own file fail to parse.
/// `out = List::Cons(.., out);` repeated is as deep at a thousand entries as
/// at one, and builds the same list with the same allocations.
#[cfg(feature = "llvm")]
fn render_grants(
    read: &[String],
    write: &[String],
    env: &[String],
    network: &[String],
    listen: &[String],
    process: &[String],
) -> String {
    let mut out = vec![
        "module std::permissions::grants;".to_string(),
        String::new(),
        "import std::core::{List};".to_string(),
        String::new(),
        "//! Written by `khora build` from `[permissions]`. What is checked into".to_string(),
        "//! `std/grants.kh` is the default, which grants everything; this is what".to_string(),
        "//! the manifest asked for instead.".to_string(),
    ];
    for (doc, name, patterns) in [
        ("Paths this program may read.", "fs_read", read),
        ("Paths this program may write.", "fs_write", write),
        ("Environment variables this program may read.", "env", env),
        ("Hosts this program may reach, as `name` or `name:port`.", "network", network),
        ("Addresses this program may bind and listen on.", "listen", listen),
        ("Programs this program may run, by name.", "process", process),
    ] {
        out.push(String::new());
        out.push(format!("/// {doc}"));
        out.push(format!("pub fn {name}() -> List<String> {{"));
        out.push("  let mut out: List<String> = List::Nil;".to_string());
        for pattern in patterns.iter().rev() {
            out.push(format!("  out = List::Cons(\"{}\", out);", khora_string_body(pattern)));
        }
        out.push("  out".to_string());
        out.push("}".to_string());
    }
    out.push(String::new());
    out.join("\n")
}

/// `text` as the inside of a Khora `"..."` literal that reads back as `text`.
///
/// **What this prevents: a manifest writing code into `std`.** The generated
/// module is one of std's own files, so a grant pattern pasted in unescaped
/// was source the std gate trusted: `${..}` was interpolated, a `"` ended the
/// literal, and a `\` started an escape. Every character a string literal
/// treats specially is escaped -- `\`, `"`, `$`, and the control characters,
/// which a quoted literal cannot hold raw.
#[cfg(feature = "llvm")]
fn khora_string_body(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '$' => out.push_str("\\$"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => out.push_str(&format!("\\u{{{:X}}}", u32::from(c))),
            c => out.push(c),
        }
    }
    out
}

/// The package directory a build argument refers to.
///
/// `khora build .` names a directory and `khora build src/main.kh` names a
/// file inside one; both have to answer with the directory, because that is
/// what decides which sources belong to the thing being built rather than to
/// the standard library or a dependency.
///
/// **Not gated on the backend**, because `check` asks it too: a package's
/// `src/bin` programs are left out of the walk so that a *build* gets one
/// entry point, and `check` has to put them back or it passes on a program
/// that does not compile. Gating it made `cargo check` without `--features
/// llvm` fail, which is the configuration the gate has a step for and the
/// reason that step exists.
fn package_of(path: &Path) -> Option<PathBuf> {
    if path.is_dir() {
        let manifest = path.join("khora.toml");
        if manifest.is_file() {
            return Some(path.to_path_buf());
        }
    }
    enclosing_package(path)
}

#[cfg(feature = "llvm")]
fn load(path: &Path) -> Result<Loaded> {
    let (files, dependencies) = collect_program(std::slice::from_ref(&path.to_path_buf()))?;
    if files.is_empty() {
        anyhow::bail!("no `.kh` files found");
    }
    let loaded = open(path, files, &dependencies)?;
    refuse_unparsed(path, &loaded)?;
    Ok(loaded)
}

/// Reads `files` into a compilation for what `path` names, whether or not
/// they parse.
#[cfg(feature = "llvm")]
fn open(path: &Path, files: Vec<PathBuf>, dependencies: &Dependencies) -> Result<Loaded> {
    let db = KhoraDatabase::new();
    let granted = granted_source(path);
    let natives = record_natives(path)?;
    let mut inputs = Vec::with_capacity(files.len());
    for path in &files {
        // `std::permissions::grants` is the one file whose *contents* come
        // from the manifest rather than from disk. Everything else is read as
        // written.
        let text = match (&granted, is_grants_module(path)) {
            (Some(generated), true) => generated.clone(),
            _ => read(path)?,
        };
        inputs.push((path.clone(), text.clone(), SourceFile::new(&db, path.clone(), text)));
    }
    let root = dependencies.root(&db, inputs.iter().map(|(_, _, f)| *f).collect());
    Ok(Loaded { db, inputs, root, natives })
}

/// Stops a build of a program that does not parse, and says where.
#[cfg(feature = "llvm")]
fn refuse_unparsed(path: &Path, loaded: &Loaded) -> Result<()> {
    let mut clean = true;
    let mut wrong: Vec<&Path> = Vec::new();
    for (path, text, input) in &loaded.inputs {
        let parse = khora_db::parse(&loaded.db, *input);
        if !parse.errors().is_empty() {
            clean = false;
            wrong.extend(parse.errors().iter().map(|_| path.as_path()));
            eprintln!("{}", render_parse_errors(path, text, parse.errors()));
            eprintln!();
        }
    }
    if !clean {
        for said in dependencies::misfits(&wrong) {
            eprintln!("{said}\n");
        }
        anyhow::bail!("{} did not parse", path.display());
    }
    Ok(())
}

/// Prints what stopped a build, each error in the file it is in.
///
/// **What this prevents: a caret under a line that has nothing to do with
/// the error.** Every error was once drawn in `inputs[0]`, which for a
/// package is a `std` file: `khora test` pointed at line 155 of a 154-line
/// file. An error the front end found was then given its own file by asking
/// each file for its diagnostics again, and one only code generation finds
/// still was not. Both kinds now say which file they are in.
///
/// An error with no file -- "this package has no `main` function", the
/// linker -- is printed with no place at all, because a wrong one is worse.
#[cfg(feature = "llvm")]
fn report_build_errors(
    inputs: &[(PathBuf, String, SourceFile)],
    errors: &[khora_codegen_llvm::BuildError],
) {
    for (path, text, file) in inputs {
        let mine: Vec<khora_hir::HirError> = errors
            .iter()
            .filter(|e| e.file == Some(*file))
            .map(|e| khora_hir::HirError { message: e.message.clone(), range: e.range })
            .collect();
        if !mine.is_empty() {
            eprintln!("{}\n", render_hir_errors(path, text, &mine));
        }
    }
    let known = |file: &SourceFile| inputs.iter().any(|(_, _, input)| input == file);
    for error in errors.iter().filter(|e| !e.file.as_ref().is_some_and(known)) {
        eprintln!("error: {}\n", error.message);
    }
    eprintln!("{} error(s)", errors.len());
    let place = |error: &khora_codegen_llvm::BuildError| {
        inputs.iter().find(|(_, _, input)| error.file == Some(*input)).map(|(path, _, _)| path.as_path())
    };
    for said in dependencies::misfits(&errors.iter().filter_map(place).collect::<Vec<_>>()) {
        eprintln!("\n{said}");
    }
}

#[cfg(not(feature = "llvm"))]
fn build(
    _path: &Path,
    _out: Option<&Path>,
    _lib: bool,
    _release: bool,
    _no_cache: bool,
    _denied: Denied,
) -> Result<bool> {
    Err(no_backend(""))
}

/// `khora cache`, in a build that has never produced an artifact to cache.
#[cfg(not(feature = "llvm"))]
fn cache_command(_clear: bool) -> Result<()> {
    Err(no_backend(", so it has never built anything to cache"))
}

/// `khora cache`: what is in it, or nothing in it.
///
/// **No eviction policy, deliberately.** A cache that decides for itself what
/// to throw away needs a rule -- least recently used, a size budget -- and a
/// wrong rule is a cache that evicts the entry somebody was about to hit.
/// `--clear` is the whole of the management story until somebody's disk says
/// otherwise, and the numbers this prints are how they will know.
#[cfg(feature = "llvm")]
fn cache_command(clear: bool) -> Result<()> {
    let store = cache::Cache::open()?;
    if clear {
        let (entries, bytes) = store.size();
        store.clear()?;
        println!("cleared {entries} entr(y/ies), {} back", human(bytes));
        return Ok(());
    }
    let (entries, bytes) = store.size();
    println!("{}", store.root().display());
    println!("{entries} entr(y/ies), {}", human(bytes));
    if entries > 0 {
        println!("\n`khora cache --clear` empties it.");
    }
    Ok(())
}

/// A byte count somebody can read at a glance.
#[cfg(feature = "llvm")]
fn human(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["B", "KB", "MB", "GB"];
    let mut size = bytes as f64;
    let mut unit = 0;
    while size >= 1024.0 && unit + 1 < UNITS.len() {
        size /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{size:.1} {}", UNITS[unit])
    }
}

fn lex(path: &Path) -> Result<()> {
    let text = read(path)?;
    let lexed = khora_syntax::LexedStr::new(&text);
    for (kind, tok) in lexed.iter() {
        println!("{kind:?} {tok:?}");
    }
    Ok(())
}

/// Answers whether the file parsed, so a script can act on it.
///
/// **It used to always succeed.** The tree it prints has the errors in it, so
/// a person reading the output saw them — and `khora parse broken.kh` exited 0,
/// which meant nothing driving it could tell. `scripts/check-docs.sh` runs this
/// over every example on the website and was silently passing them all.
///
/// `check` and `build` both fail on a file that does not parse. A third command
/// that reads the same file and disagrees about whether it is a program is a
/// third answer to keep in step.
fn parse_cmd(path: &Path, no_trivia: bool) -> Result<bool> {
    let text = read(path)?;
    let parse = khora_syntax::parse(&text);
    let tree = parse.debug_tree();
    let clean = parse.errors().is_empty();
    if no_trivia {
        for line in tree.lines() {
            let trimmed = line.trim_start();
            if trimmed.starts_with("WHITESPACE@")
                || trimmed.starts_with("LINE_COMMENT@")
                || trimmed.starts_with("BLOCK_COMMENT@")
            {
                continue;
            }
            println!("{line}");
        }
    } else {
        print!("{tree}");
    }
    Ok(clean)
}

fn read(path: &Path) -> Result<String> {
    std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))
}

/// Every source file that makes up the program rooted at `paths`.
///
/// **The command line names an entry point; the manifest names everything
/// else.** `khora build ./app` is the whole of what a developer should have to
/// say — which packages it is built against is a property of the package, not
/// of the invocation, and repeating it at every call is how the two come to
/// disagree.
///
/// Three sources, in this order:
///
/// 1. What was named. A directory is walked; a file is taken as written.
/// 2. Each `path` entry in the nearest `khora.toml`'s `[dependencies]`,
///    resolved relative to that manifest. A `version` entry would need a
///    registry, which 13.13 decided against for now.
/// 3. The standard library, always and without being asked — see
///    [`khora_db::standard_library`].
///
/// Deduplicated by canonical path, so naming something the manifest already
/// pulls in is harmless rather than a duplicate-module error.
#[cfg(feature = "llvm")]
fn collect_sources(paths: &[PathBuf]) -> Result<Vec<PathBuf>> {
    collect_program(paths).map(|(files, _)| files)
}

/// The files a dependency contributed to a compilation, by canonical path.
///
/// What [`khora_db::DependencyFiles`] is made from: the resolver's own list,
/// so that "is this file a dependency's" is answered by where the file came
/// from rather than by the `module` line it chose for itself.
#[derive(Debug, Default)]
struct Dependencies {
    /// The dependency files, by canonical path.
    files: std::collections::HashSet<PathBuf>,
    /// The grants the root manifest refuses outright; see
    /// [`khora_db::ManifestDenials`].
    denials: Vec<khora_db::PackageDenials>,
}

impl Dependencies {
    /// The compilation's file set, with which of it is a dependency's.
    ///
    /// **One call for both, so no driver makes the one without the other.**
    /// A database with a `SourceRoot` and no declaration falls back on the
    /// imports to find the package being built, and the imports count a
    /// dependency named after the root, or `std`, as the root: it would be
    /// let make capabilities. `check`, `check --fix` and every command that
    /// builds go through here. For `--fix` nothing else could have caught a
    /// missing declaration: the fix pass compares error counts per file and
    /// never writes a dependency's, so the same count either way is all it
    /// would see.
    fn root(&self, db: &KhoraDatabase, inputs: Vec<SourceFile>) -> SourceRoot {
        let root = SourceRoot::new(db, inputs.clone());
        self.declare(db, inputs.into_iter());
        root
    }

    /// Tells the database which of `inputs` are a dependency's, and which
    /// grants the manifest refuses outright.
    ///
    /// **Declared even when there are none**, because an absent declaration
    /// means "nobody resolved anything" and the checker then guesses from the
    /// imports. A program with no dependencies has an answer, and it is
    /// "none of these".
    fn declare(&self, db: &KhoraDatabase, inputs: impl Iterator<Item = SourceFile>) {
        let real = |p: &Path| p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
        let theirs = inputs.filter(|file| self.files.contains(&real(file.path(db)))).collect();
        khora_db::DependencyFiles::new(db, theirs);
        khora_db::ManifestDenials::new(db, self.denials.clone());
    }
}

/// Every source file of the program rooted at `paths` (see `collect_sources`),
/// and which of them are a dependency's.
fn collect_program(paths: &[PathBuf]) -> Result<(Vec<PathBuf>, Dependencies)> {
    let roots: Vec<PathBuf> =
        if paths.is_empty() { vec![PathBuf::from(".")] } else { paths.to_vec() };

    let mut out = Vec::new();
    for root in &roots {
        gather(root, &mut out)?;
        // **An entry point names where the program starts, not everything it
        // is made of.** `khora build src/main.kh` has to compile the package
        // that file belongs to, or a program stops being buildable the moment
        // it grows a second module — which is every real program, and it
        // failed with `cannot find module` rather than with anything a reader
        // could act on.
        //
        // The package is the manifest's directory, and `walk` already declines
        // to look in `target`. Deduplication below handles the entry file
        // arriving twice.
        if root.is_file() {
            if let Some(package) = enclosing_package(root) {
                gather(&package, &mut out)?;
            }
        }
    }

    let mut dependencies = Dependencies::default();
    for root in &roots {
        let theirs = dependencies_of(root)?;
        dependencies
            .files
            .extend(theirs.iter().map(|p| std::fs::canonicalize(p).unwrap_or_else(|_| p.clone())));
        out.extend(theirs);
    }
    dependencies.denials = outright_denials(&roots);

    if let Some(std_dir) = khora_db::standard_library() {
        gather(&std_dir, &mut out)?;
    }

    // **A program in `src/bin` leaves the package's own `main` behind.**
    //
    // The gather above pulled in the whole package, because a program is more
    // than its entry file -- and `src/main.kh` is not part of *this* program,
    // it is a different one. Leaving it in put two `main`s in one compilation,
    // which is the error this directory exists to avoid and which the backend
    // duly reported against the file the user had just named.
    //
    // **And the tests that go with it**, which is the other half and was
    // missing. A test module imports the thing it tests, so dropping
    // `src/main.kh` and keeping `src/main_test.kh` left a module importing a
    // module that was no longer in the compilation -- `cannot find module`,
    // reported against a test file, in a build the user never asked to include
    // tests in. `check` and `test` compile the package as a whole and so both
    // passed, which made a `src/bin` directory the difference between three
    // commands agreeing and one of them failing alone.
    //
    // A test module is never part of a program: `build` does not run tests,
    // and a `src/bin` program has no business compiling the package's test
    // files even where they would resolve.
    //
    // Recognized by holding a `test` block rather than by its filename.
    // `_test.kh` is a convention four files in this repository happen to
    // follow and nothing enforces, so reading the declaration is the rule that
    // does not quietly mean something else for somebody who named the file
    // differently.
    //
    // Only for a `src/bin` entry: the package's own build excludes the bin
    // directory in `walk`, so the exclusion runs one way each.
    if roots
        .iter()
        .any(|r| r.is_file() && r.parent().is_some_and(is_bin_dir))
    {
        let packages: Vec<PathBuf> = roots
            .iter()
            .filter(|r| r.is_file())
            // Past `bin` and `src`.
            .filter_map(|r| upward(r).into_iter().nth(2))
            .collect();
        out.retain(|file| {
            !packages.iter().any(|root| {
                let src = root.join("src");
                same_file(file, &src.join("main.kh"))
                    || (file.starts_with(&src) && holds_a_test(file))
            })
        });
    }

    // Sorted *and* deduplicated by canonical path, because the same file
    // reached two ways has two spellings — `std/core.kh` from the command line
    // and an absolute path from `standard_library()` — and two spellings of one
    // file is a duplicate-module error rather than a harmless repetition.
    let mut keyed: Vec<(PathBuf, PathBuf)> = out
        .into_iter()
        .map(|p| (std::fs::canonicalize(&p).unwrap_or_else(|_| p.clone()), p))
        .collect();
    keyed.sort();
    keyed.dedup_by(|a, b| a.0 == b.0);
    Ok((keyed.into_iter().map(|(_, path)| path).collect(), dependencies))
}

/// The grants the manifests governing `roots` refuse outright, for the
/// checker to refuse a real capability that can do nothing under them.
///
/// **Each root's own manifest, declared by package.** A build has one root
/// and so one manifest -- the one `granted_source` reads for it. `khora check
/// a b` over two packages has two, and each package's files answer to the
/// nearest declared one above them, as in the editor: declaring nothing there
/// let a package's denied capability through whenever it was checked beside
/// another. A workspace root fans out over its members first, so each member
/// arrives here alone, with its own manifest.
fn outright_denials(roots: &[PathBuf]) -> Vec<khora_db::PackageDenials> {
    let mut manifests: Vec<PathBuf> =
        roots.iter().filter_map(|root| nearest_manifest(root).and_then(|m| m.canonicalize().ok())).collect();
    manifests.sort();
    manifests.dedup();
    manifests
        .iter()
        .filter_map(|manifest| Some(package_denials(manifest.parent()?, manifest)))
        .collect()
}

/// The grants the manifest at `manifest` refuses outright, for the package
/// in `directory`, which is canonical.
fn package_denials(directory: &Path, manifest: &Path) -> khora_db::PackageDenials {
    // The manifest's path as a reader can open it: without Windows' `\\?\`.
    let shown = khora_manifest::readable(manifest.to_path_buf());
    khora_db::PackageDenials {
        directory: directory.to_path_buf(),
        denied: khora_manifest::Manifest::outright_denials(&shown)
            .into_iter()
            .map(|denial| khora_db::Denied { grant: denial.grant.key().to_string(), why: denial.explanation() })
            .collect(),
    }
}

/// Adds a file, or everything under a directory.
fn gather(root: &Path, out: &mut Vec<PathBuf>) -> Result<()> {
    if root.is_dir() {
        walk(root, out, Files::OfThisTarget)
    } else {
        out.push(root.to_path_buf());
        Ok(())
    }
}

/// The directories every dependency of the manifest nearest `root` resolves to.
///
/// Transitive, through `khora-pkg`: a dependency's own manifest says what *it*
/// needs, and a git dependency is fetched into the content-addressed store and
/// pinned in `khora.lock`. Roadmap 10.2.
///
/// **A manifest that cannot be parsed contributes nothing rather than failing
/// the build.** `khora check` on the manifest is the command whose job that is,
/// and two commands reporting the same error differently is worse than one
/// reporting it. A manifest that parses and then *cannot be resolved* is
/// different: nothing else will say so, so that error is returned.
fn dependencies_of(root: &Path) -> Result<Vec<PathBuf>> {
    let Some(manifest_path) = nearest_manifest(root) else { return Ok(Vec::new()) };
    let parsed = match khora_manifest::Manifest::load(&manifest_path) {
        Ok(parsed) => parsed,
        // A manifest that is wrong *at a place* -- syntax, or a key holding
        // the wrong kind of value -- carries a line and a column, and is
        // `khora check` on the manifest's to report. Two commands reporting
        // the same error differently is worse than one reporting it.
        Err(why) if why.location().is_some() => return Ok(Vec::new()),
        // Everything else has no line to point at because it is not about a
        // line: a `workspace = true` with no root, a member the root does not
        // list. **Nothing else will say so**, and the alternative is what this
        // used to do -- return no dependencies and let the compiler report
        // fifteen type errors in a program that was fine.
        Err(why) => anyhow::bail!("{why}"),
    };

    let store = khora_pkg::Store::open()?;
    let compilation = khora_pkg::compilation(
        &manifest_path,
        &store,
        khora_pkg::SourceMode::Build { locked: locked_requested() },
    )?;
    let resolution = &compilation.resolution;
    dependencies::remember(resolution, parsed.manifest.package().map(|p| p.name.as_str()), &manifest_path);

    check_extern_allowlist(
        &parsed.manifest.permissions,
        resolution,
        parsed.manifest.package().map(|p| (p.name.as_str(), manifest_path.parent())),
        root.is_file().then_some(root),
    )?;

    // A workspace has one lockfile, at the root. One left behind in a member
    // is not read any more, and a lockfile that silently stopped being read is
    // the kind of thing somebody finds out about during an incident. Said
    // rather than deleted: removing a committed file is the reader's call.
    for stray in &resolution.stray_locks {
        eprintln!(
            "khora: {} is no longer read -- the workspace root holds the only lockfile \
             now. Delete it.",
            stray.display()
        );
    }

    for note in &resolution.notes {
        note_once(publish::of_the_project(note));
    }

    // After the extern check, which refuses a declaration the manifest does
    // not allow; this one refuses a dependency reaching further than the
    // lockfile approved, whatever the manifest allows.
    let settled = khora_pkg::reach::settle(
        resolution,
        khora_pkg::reach::Approval::Build { locked: locked_requested() },
    )?;
    report_reach(&settled, &resolution.lock_path);

    Ok(compilation.files)
}

/// A lockfile in an older format, waiting for the command to succeed: what to
/// write, and what to say then. By the lockfile's path.
type Upgrades = BTreeMap<PathBuf, (khora_pkg::Lockfile, Vec<String>)>;

static UPGRADES: std::sync::Mutex<Upgrades> = std::sync::Mutex::new(BTreeMap::new());

/// Keeps an upgrade [`khora_pkg::reach::settle`] offered until
/// [`upgrade_lockfiles`].
///
/// **Merged, not replaced.** The members of a workspace share a lockfile, and
/// each compiles, and so records, only its own dependencies.
fn hold_upgrade(lock: &Path, upgraded: &khora_pkg::Lockfile, notes: Vec<String>) {
    let lock = std::fs::canonicalize(lock).unwrap_or_else(|_| lock.to_path_buf());
    let mut held = UPGRADES.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let (lockfile, said) = held.entry(lock).or_insert_with(|| (upgraded.clone(), Vec::new()));
    for package in &mut lockfile.packages {
        if package.reach.is_none() {
            package.reach = upgraded.get(&package.name).and_then(|p| p.reach.clone());
        }
    }
    for note in notes {
        if !said.contains(&note) {
            said.push(note);
        }
    }
}

/// Writes the upgrades this run held, for a command that has succeeded.
///
/// A lockfile that is no longer in an older format is left alone: something
/// else has written it since, and this would undo that. So is one that is
/// gone: `khora publish` checks a copy of the commit and deletes it, and it
/// said a release had failed after pushing the tag. The project's own lockfile
/// was not read there, and keeps its format.
fn upgrade_lockfiles() -> Result<()> {
    let held = std::mem::take(&mut *UPGRADES.lock().unwrap_or_else(std::sync::PoisonError::into_inner));
    for (path, (lockfile, notes)) in held {
        if !path.exists() || khora_pkg::Lockfile::read(&path)?.version >= khora_pkg::FORMAT_VERSION {
            continue;
        }
        lockfile.write(&path)?;
        for note in notes {
            note_once(note);
        }
    }
    Ok(())
}

/// Prints `note: {text}` on stderr, once per process.
///
/// **Once**, because `khora run` and `khora build` read the program twice --
/// to check it, then to compile it -- and each read resolves the
/// dependencies: a note said on both would be said twice, and a reader
/// counts it as two things.
fn note_once(text: String) {
    static SAID: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());
    let mut said = SAID.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if !said.contains(&text) {
        eprintln!("note: {text}");
        said.push(text);
    }
}

/// Says what a build wrote down about its dependencies' reach.
///
/// **On stderr, as `note:`**: the build is going ahead, and a script reading
/// the program's own output should not have to skip past it. A package whose
/// reach only shrank is not mentioned; one whose record merely agreed is not
/// in `settled` at all.
fn report_reach(settled: &khora_pkg::reach::Settled, lock: &Path) {
    use khora_pkg::reach::Why;
    let file = lock.file_name().map_or_else(|| lock.display().to_string(), |n| n.to_string_lossy().into_owned());
    let mut filled_in = Vec::new();
    for recorded in &settled.recorded {
        let items: Vec<&str> = recorded.added.iter().map(|(item, _)| item.as_str()).collect();
        match recorded.why {
            // One line, because it is said once per package and then never
            // again, and a 0.4 lockfile with ten packages would otherwise
            // open every first build with a screenful.
            Why::NotRecorded => filled_in.push(format!(
                "{file} had no record of what `{}` reaches, and now has one: {}",
                recorded.name,
                if items.is_empty() { "nothing".to_string() } else { items.join(", ") }
            )),
            Why::New | Why::Approved => {
                if recorded.added.is_empty() {
                    continue;
                }
                eprintln!(
                    "note: `{}` is new to {file}, which records what it reaches:",
                    recorded.name
                );
                for (item, place) in &recorded.added {
                    eprintln!("  {item}  {place}");
                }
            }
        }
    }
    // True once it is written, which for an upgrade is when the command has
    // succeeded.
    match &settled.upgrade {
        Some(upgraded) => hold_upgrade(lock, upgraded, filled_in),
        None => filled_in.into_iter().for_each(note_once),
    }
    for name in &settled.unrecorded {
        note_once(format!(
            "{file} has no record of what `{name}` reaches, and `--locked` keeps this build \
             from writing one"
        ));
    }
}

/// Refuses a dependency that declares `extern fn` without being allowed to.
///
/// **This is what turns the permission table from a convention into a
/// guarantee.** Every other grant is a rule about Khora code, and every
/// capability in `std` carries its requirement in its signature — so a
/// program's rows say what it can reach. `extern fn` is the door out of that:
/// a foreign declaration's effect row is a promise the compiler takes on trust,
/// and a dependency that declines to make the promise reaches the operating
/// system with nothing in its signature and nothing in yours.
///
/// `docs/design/permissions.md` has carried this as "the hole this does not
/// close yet" since D4, for a good reason — it is a rule about *which package*
/// a declaration is in, and there were no packages. There are now.
///
/// Checked here rather than in the type checker because the checker sees a flat
/// set of files: package identity exists in the resolver and nowhere else.
fn check_extern_allowlist(
    permissions: &khora_manifest::Permissions,
    resolution: &khora_pkg::Resolution,
    building: Option<(&str, Option<&Path>)>,
    named: Option<&Path>,
) -> Result<()> {
    let mut refused: Vec<String> = Vec::new();

    // **The package being built, which this did not look at.** `resolution`
    // holds the dependencies, so every package was checked except the one
    // whose source somebody is writing -- and that is the one most likely to
    // reach for `extern fn`, because it is the one being changed. A package
    // could write `[permissions] extern = []` in its own manifest, declare an
    // `extern fn` on the next screen, and build.
    //
    // The rule was never about dependencies. `may_declare_extern` is
    // documented as "packages that may declare `extern fn`", and a package is
    // no less itself for being the one at the root of the build.
    if let Some((name, Some(directory))) = building {
        if !permissions.may_declare_extern(name) {
            for found in own_declarations(directory, named)? {
                refused.push(format!("  `{}` at {}", found.function, found.place()));
            }
        }
    }

    for package in &resolution.packages {
        if permissions.may_declare_extern(&package.name) {
            continue;
        }
        for found in extern_declarations(&package.directory)? {
            // A definition says what it does, since "declare" reads as an
            // import and the reader would look for one.
            let defines = if found.defines {
                format!(
                    "; it defines `{}` with a body, which takes the place of any C library \
                     function of that name for the whole program",
                    found.function
                )
            } else {
                String::new()
            };
            refused.push(format!(
                "  `{}` at {}, from the package `{}`{defines}",
                found.function,
                found.place(),
                package.name
            ));
        }
    }

    if refused.is_empty() {
        return Ok(());
    }
    // **Which rule refused it**, because the two read alike and are fixed in
    // the same place for different reasons. A written `extern` list that
    // leaves a package out is the reader's own line; `default = "deny"` with
    // no `extern` key refuses every package but `std` without the word
    // `extern` appearing in the manifest at all, and a message that only said
    // "the list does not name it" would send the reader looking for a list.
    let why = if permissions.extern_.is_some() {
        "this project's `[permissions] extern` does not list the packages they are in"
    } else {
        "this project's `[permissions]` says `default = \"deny\"` and has no `extern` \
         key, so only `std` may declare one"
    };
    anyhow::bail!(
        "these declare `extern fn`, and {why}:\n{}\n\n\
         An `extern fn` can do anything this process can, and `foreign: \
         Foreign` in a caller's row says only that C is called, so allowing \
         one is a decision about trust rather than about types. Add the \
         package to the list if that is what you mean:\n\n    [permissions]\n    extern = [{}]",
        refused.join("\n"),
        allow_list_suggestion(permissions, resolution, building, named)
    )
}

/// What the `extern` list would have to say for this build to go through.
fn allow_list_suggestion(
    permissions: &khora_manifest::Permissions,
    resolution: &khora_pkg::Resolution,
    building: Option<(&str, Option<&Path>)>,
    named: Option<&Path>,
) -> String {
    let mut names: Vec<String> =
        permissions.extern_.clone().unwrap_or_default().into_iter().collect();
    // The package being built belongs in the suggestion for the same reason it
    // belongs in the check: without it the message ends `extern = []`, which is
    // what the manifest already says and so is no advice at all.
    //
    // Only when it actually declares one, though. A package that is merely
    // *not permitted* has nothing to be allowed -- suggesting it would name a
    // package the reader did not do anything wrong in, next to the one they
    // did.
    if let Some((name, Some(directory))) = building {
        let declares = own_declarations(directory, named).map(|found| !found.is_empty());
        if !permissions.may_declare_extern(name)
            && declares.unwrap_or(false)
            && !names.iter().any(|n| n == name)
        {
            names.push(name.to_string());
        }
    }
    for package in &resolution.packages {
        if !permissions.may_declare_extern(&package.name) && !names.contains(&package.name) {
            names.push(package.name.clone());
        }
    }
    names.sort();
    names.iter().map(|n| format!("\"{n}\"")).collect::<Vec<_>>().join(", ")
}

/// Every `extern fn` import the package being built declares: its tree, its
/// `src/bin` programs, and the file named on the command line.
///
/// **The `src/bin` programs**, which `gather` leaves out so that a build gets
/// one entry point. A scan that inherited the skip let every one of them
/// declare an `extern fn` past a `deny` table, and they are this package's
/// code as much as `src/main.kh` is. `binaries` is the list `build` builds
/// from. **This package's only**: a dependency's `src/bin` programs are
/// never built into this one, and refusing them would push the reader to
/// write `extern = ["dep"]`, which lets the dependency's library declare one
/// too.
///
/// **The named file too**, because it is compiled whether or not the walk
/// would reach it: `khora check scratch/tool.kh` inside a package compiles
/// `tool.kh` under this package's manifest, and the walk does not go into
/// `build`, `target` or a directory with a manifest of its own. A file the
/// build compiles is a file the rule covers.
fn own_declarations(directory: &Path, named: Option<&Path>) -> Result<Vec<ExternDeclaration>> {
    let mut found = extern_declarations(directory)?;
    let mut more_files = binaries(directory);
    more_files.extend(named.map(Path::to_path_buf));
    for more in declarations_in(&more_files) {
        if !found.iter().any(|f| same_file(&f.file, &more.file) && f.line == more.line) {
            found.push(more);
        }
    }
    // **Only the imports.** A `pub extern fn` with a body is this package's
    // own Khora function published under a C name -- a plugin's entry
    // point, a `--lib` export -- held to its signature like any other, and
    // it reaches nothing. Counted, it refused a plugin's exports under
    // `default = "deny"`, and the way through, `extern = ["self"]`, let the
    // package bind a foreign function as well. A dependency's definitions
    // are still counted: see `ExternDeclaration::defines`.
    found.retain(|declaration| !declaration.defines);
    Ok(found)
}

/// Every `extern fn` in a package's library tree, with where it is: what
/// `gather` collects, which is what a dependency contributes to a build.
///
/// A syntax question, so it is answered from the tree rather than by
/// type-checking a package the build may be about to refuse.
fn extern_declarations(directory: &Path) -> Result<Vec<ExternDeclaration>> {
    let mut files = Vec::new();
    gather(directory, &mut files)?;
    Ok(declarations_in(&files))
}

/// The `extern fn` declarations in `files`. A file that cannot be read is
/// skipped: the compile that follows reports it.
fn declarations_in(files: &[PathBuf]) -> Vec<ExternDeclaration> {
    use khora_syntax::ast::{self, AstNode};

    let db = KhoraDatabase::new();
    let mut out = Vec::new();
    for path in files {
        let Ok(text) = std::fs::read_to_string(path) else { continue };
        let file = SourceFile::new(&db, path.clone(), text.clone());
        let parse = khora_db::parse(&db, file);
        for declaration in parse.source_file().decls() {
            if let ast::Decl::Fn(f) = declaration {
                if f.is_extern() {
                    let function = f
                        .name()
                        .and_then(|n| n.ident())
                        .unwrap_or_else(|| "<unnamed>".to_string());
                    // The `extern` keyword rather than the node's start, which
                    // would be the doc comment above it when there is one.
                    let at = f
                        .syntax()
                        .children_with_tokens()
                        .filter_map(|it| it.into_token())
                        .find(|t| t.kind() == khora_syntax::SyntaxKind::EXTERN_KW)
                        .map_or_else(|| f.syntax().text_range().start(), |t| t.text_range().start());
                    let (line, column) = line_and_column(&text, usize::from(at));
                    let defines = f.body().is_some();
                    out.push(ExternDeclaration { file: path.clone(), function, line, column, defines });
                }
            }
        }
    }
    out
}

/// One `extern fn`, found by [`declarations_in`].
struct ExternDeclaration {
    file: PathBuf,
    function: String,
    /// One-based, as an editor counts.
    line: usize,
    /// One-based, in characters.
    column: usize,
    /// Whether it has a body: a C symbol this package *defines*, rather than
    /// one it binds.
    ///
    /// **Not counted in the package being built, counted in a dependency.**
    /// The root's definitions are its own published entry points. A
    /// dependency's are another matter outside a plugin: a definition is
    /// global in the executable and takes the place of the C library's
    /// function of that name for every caller, the runtime included -- a
    /// dependency defining `write` silences the program's output -- and the
    /// `extern` key is the place a program says which packages it trusts
    /// with that.
    defines: bool,
}

impl ExternDeclaration {
    /// `file:line:column`, which a terminal or an editor opens at the line.
    fn place(&self) -> String {
        format!("{}:{}:{}", self.file.display(), self.line, self.column)
    }
}

/// The one-based line and column of byte `offset` in `text`.
fn line_and_column(text: &str, offset: usize) -> (usize, usize) {
    let before = &text[..offset.min(text.len())];
    let line = before.matches('\n').count() + 1;
    let start = before.rfind('\n').map_or(0, |at| at + 1);
    (line, before[start..].chars().count() + 1)
}

/// Whether `--locked` was asked for, by flag or by `KHORA_LOCKED`.
///
/// Read here rather than threaded through every command because it is a
/// property of the run, not of the subcommand, and every path that resolves
/// wants the same answer.
fn locked_requested() -> bool {
    LOCKED.load(std::sync::atomic::Ordering::Relaxed) || std::env::var_os("KHORA_LOCKED").is_some()
}

/// The flag's half of [`locked_requested`], set once the command line is
/// parsed and before anything resolves.
static LOCKED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Refuses `khora <command>`, whose work is changing the lockfile, under
/// `KHORA_LOCKED`, and before anything is changed. The command has no
/// `--locked` for the parser to refuse, so the variable is all there is to ask.
fn changes_the_lockfile(command: &str) -> Result<()> {
    if locked_requested() {
        anyhow::bail!(
            "`khora {command}` changes khora.lock, and `KHORA_LOCKED` is set, which says not to. \
             Unset it for this command"
        );
    }
    Ok(())
}

/// Tells a `khora` this one starts, itself or through a task's shell line,
/// that the run is locked. Without it `khora task ci --locked` would hold
/// nothing: the resolving is done by the commands the task runs.
fn pass_on_locked(command: &mut std::process::Command) {
    if locked_requested() {
        command.env("KHORA_LOCKED", "1");
    }
}

/// `khora sbom` — a bill of materials for what a package actually builds
/// against.
///
/// Rendered from the *resolution* rather than from a `khora.lock` read off
/// disk, so the document describes what a build here would use rather than
/// what a lockfile last recorded. Those differ exactly when the lockfile is
/// stale, which is the case an audit most wants not to be misled about; pass
/// `--locked` to refuse that difference instead of absorbing it.
///
/// A package with no dependencies still gets a document. An empty bill of
/// materials is a fact about the package, and a tool that produces nothing
/// cannot be told apart from one that failed.
fn sbom(path: &Path, out: Option<&Path>) -> Result<()> {
    let manifest_path = nearest_manifest(path).with_context(|| {
        format!(
            "no `khora.toml` in {} or any directory above it, and a bill of \
             materials is about a package",
            path.display()
        )
    })?;
    let parsed =
        khora_manifest::Manifest::load(&manifest_path).map_err(|e| anyhow::anyhow!("{e}"))?;

    let store = khora_pkg::Store::open()?;
    let resolution = khora_pkg::resolve(&manifest_path, &store, locked_requested())?;

    // An SBOM names the thing it describes, so a workspace root has nothing to
    // put at the top of one. Refused rather than filled in with the directory
    // name: a bill of materials is a document somebody may hand to an auditor,
    // and a made-up subject is worse than no document.
    let subject = parsed.manifest.package().ok_or_else(|| {
        anyhow::anyhow!(
            "{} is a workspace root rather than a package, so there is nothing for an SBOM \
             to be *about*. Run this in a member directory.",
            manifest_path.display()
        )
    })?;
    if let Some(file) = out {
        let ours = || std::fs::read(file).map(|text| text.is_empty() || is_an_sbom_of_ours(&text));
        if let Some(blocked) = overwrite::in_the_way(file, true, ours) {
            anyhow::bail!("{blocked}. Nothing was written. Name another file with `--out`, or move that one");
        }
    }
    let document = khora_pkg::cyclonedx(
        &resolution.lockfile,
        &subject.name,
        &subject.version,
        khora_toolchain::RUNNING,
    );
    match out {
        Some(file) => khora_manifest::saving::save(file, document)
            .with_context(|| format!("writing {}", file.display())),
        None => {
            print!("{document}");
            Ok(())
        }
    }
}

/// Whether `text` is a bill of materials that `khora` alone made. One put
/// together from several names the other tools beside it.
fn is_an_sbom_of_ours(text: &[u8]) -> bool {
    let Ok(document) = serde_json::from_slice::<serde_json::Value>(text) else { return false };
    let tools = document["metadata"]["tools"].as_array();
    tools.is_some_and(|tools| !tools.is_empty() && tools.iter().all(|tool| tool["vendor"] == "khora"))
}

/// What to document and where to put it, when the command line said neither.
///
/// **The defaults used to be this repository's own layout**: `std` for the
/// sources and `website/content/docs/stdlib/api` for the output, both relative
/// to wherever the caller was standing. Somebody running `khora doc` in their
/// own package documented nothing they owned and wrote pages into a four-deep
/// path that meant nothing there. It is a package-relative pair now, so the
/// command means the same thing in every package: document this one, and put
/// the pages beside its manifest. This repository still passes both
/// explicitly, which is why its own invocation is unchanged.
fn doc_targets(paths: Vec<PathBuf>, out: Option<PathBuf>) -> Result<(Vec<PathBuf>, PathBuf)> {
    if !paths.is_empty() {
        // Sources were named, so the output is beside the manifest nearest the
        // first of them rather than the one nearest the caller: `khora doc
        // ../other/src` documents `../other`, not here.
        let out = match out {
            Some(out) => out,
            None => doc_output_for(&paths[0])?,
        };
        return Ok((paths, out));
    }

    let here = std::env::current_dir().context("finding the current directory")?;
    let Some(manifest) = nearest_manifest(&here) else {
        anyhow::bail!(
            "no `khora.toml` here or above, so there is no package to document.\n\
             Name what to document, as in `khora doc src`, or run this inside a package"
        );
    };
    let root = manifest.parent().unwrap_or(&here).to_path_buf();
    let source = root.join("src");
    if !source.is_dir() {
        anyhow::bail!(
            "{} has no `src` directory, so there is nothing to document by default.\n\
             Name what to document, as in `khora doc {}`",
            root.display(),
            root.display()
        );
    }
    let out = out.unwrap_or_else(|| root.join("docs").join("api"));
    Ok((vec![source], out))
}

/// `docs/api` beside the manifest nearest `path`, or beside `path` itself when
/// nothing above it is a package.
fn doc_output_for(path: &Path) -> Result<PathBuf> {
    if let Some(manifest) = nearest_manifest(path) {
        let root = manifest.parent().unwrap_or(Path::new(".")).to_path_buf();
        return Ok(root.join("docs").join("api"));
    }
    let base = if path.is_dir() { path.to_path_buf() } else { PathBuf::from(".") };
    Ok(base.join("docs").join("api"))
}

/// A page per module, out of the comments already in the source.
///
/// **Everything it produces is a pure function of the input** -- no timestamp,
/// no version, no path from this machine -- because a generated tree is only
/// reviewable if regenerating it after no change produces no diff.
///
/// **What it produced, it prunes.** A page for a module somebody deleted is
/// worse than no page at all, so a page this command wrote and would no longer
/// write is removed. What it did not write it leaves alone, and says so:
/// the directory is somewhere a caller pointed it, not somewhere it owns.
/// [`DOC_OWNED`] is how the two are told apart.
fn doc(paths: &[PathBuf], out: &Path, check: bool) -> Result<bool> {
    let files = documentable(paths)?;
    if files.is_empty() {
        anyhow::bail!("no `.kh` files found");
    }

    let mut read = Vec::new();
    for path in &files {
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("reading {}", path.display()))?;
        let parsed = khora_syntax::parse(&text);
        if !parsed.ok() {
            anyhow::bail!(
                "{} does not parse, so there is nothing to document. Run `khora check` on it",
                path.display()
            );
        }
        read.push(khora_doc::module_of(&parsed.source_file()));
    }

    let mut undocumented: Vec<String> = Vec::new();
    let mut modules: Vec<(String, khora_doc::Module)> = Vec::new();
    for module in khora_doc::merge(read) {
        let Some(module_path) = module.path.clone() else { continue };
        if module.doc.is_empty() {
            undocumented.push(module_path.clone());
        }
        modules.push((module_path, module));
    }
    let names = page_names(&modules.iter().map(|(path, _)| path.as_str()).collect::<Vec<_>>());
    let pages: BTreeMap<PathBuf, String> =
        modules.iter().map(|(path, module)| (out.join(&names[path.as_str()]), khora_doc::markdown(module))).collect();

    // **A page is written over only if this command wrote it**, and it says so
    // at its top. The record of pages cannot answer: a tree older than the
    // record has none, and a page in it may have been replaced by hand since.
    // The record itself is ours by its name, whoever edited it.
    let record = out.join(DOC_OWNED);
    for path in pages.keys().chain(std::iter::once(&record)) {
        let ours = || Ok(*path == record || is_a_page_of_ours(path)?);
        if let Some(blocked) = overwrite::in_the_way(path, false, ours) {
            anyhow::bail!(
                "{blocked}, and `khora doc` writes a file there. Nothing was written. Choose another \
                 directory with `--out`, or move that file"
            );
        }
    }

    // **Only what this command wrote is this command's to delete.** The
    // stale-page sweep used to take every `.md` under `--out`, which is
    // correct when the directory is a generated tree and destroys somebody's
    // work when it is not -- and the old default sent it into a path the
    // caller had never named. What it owns is recorded in the directory, so
    // the sweep is scoped to pages a previous run put there, and a directory
    // with no record is one this command has not written to before.
    // A page that was replaced by hand since is not a page of this command's,
    // whatever the record says.
    let owned: BTreeSet<PathBuf> =
        owned_pages(out).into_iter().filter(|p| is_a_page_of_ours(p).unwrap_or(false)).collect();
    let unowned: Vec<PathBuf> = existing_pages(out)
        .into_iter()
        .filter(|p| !pages.contains_key(p) && !owned.contains(p))
        .collect();
    let stale: Vec<PathBuf> =
        owned.into_iter().filter(|p| !pages.contains_key(p)).collect();
    let mut changed: Vec<String> = Vec::new();
    for path in stale {
        changed.push(format!("  delete {}", path.display()));
        if !check {
            let _ = std::fs::remove_file(&path);
            prune_empty(out, &path);
        }
    }
    for path in &unowned {
        eprintln!(
            "warning: {} was not written by `khora doc`, so it is left alone",
            path.display()
        );
    }
    for (path, page) in &pages {
        let before = std::fs::read_to_string(path).ok();
        // **Compared with the line endings normalized.** Pages are written
        // with `\n`; a checkout on Windows with `core.autocrlf` set hands them
        // back with `\r\n`, and a byte comparison then says every page is
        // stale for ever. Found by the gate failing on all fifteen pages
        // immediately after a rebase, with `git diff` showing nothing --
        // which is exactly the way a gate stops being believed.
        if before.as_deref().map(unified) == Some(unified(page)) {
            continue;
        }
        changed.push(format!(
            "  {} {}",
            if before.is_some() { "update" } else { "write " },
            path.display()
        ));
        if !check {
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)
                    .with_context(|| format!("creating {}", parent.display()))?;
            }
            khora_manifest::saving::save(path, page)
                .with_context(|| format!("writing {}", path.display()))?;
        }
    }

    if !check {
        write_owned(out, pages.keys())?;
    }

    for module in &undocumented {
        eprintln!("warning: `{module}` has no `//!` block, so its page has no introduction");
    }

    if check {
        if changed.is_empty() {
            println!("{} page(s) up to date", pages.len());
            return Ok(true);
        }
        println!("{} page(s) out of date:", changed.len());
        for line in &changed {
            println!("{line}");
        }
        println!("Run `khora doc` and commit the result.");
        return Ok(false);
    }

    println!("{} page(s) in {}", pages.len(), out.display());
    Ok(true)
}

/// Where a module's page goes, relative to the directory being written.
///
/// `std::net::socket` becomes `net/socket.md`, so the sidebar nests the way
/// the module path does. The leading segment is the package and is already
/// the name of the directory this writes into -- unless `with_package`, where
/// it is `std/net/socket.md`.
fn page_of(module_path: &str, with_package: bool) -> PathBuf {
    let mut segments: Vec<&str> = module_path.split("::").collect();
    if segments.len() > 1 && !with_package {
        segments.remove(0);
    }
    let last = segments.pop().unwrap_or_default();
    let mut file: PathBuf = segments.iter().collect();
    file.push(format!("{last}.md"));
    file
}

/// Each module's page, relative to the directory being written, no two the
/// same file.
///
/// **On Windows and macOS `Util.md` and `util.md` are one file**, so the page
/// of `p::Util` was replaced by that of `p::util` there, and a tree committed
/// from Linux could not be checked out. The second in order is `util-2.md`,
/// which no module can be called, and is so on every system: the tree is the
/// same wherever it is generated.
fn page_names<'a>(module_paths: &[&'a str]) -> BTreeMap<&'a str, PathBuf> {
    let with_package = !one_package_suffices(module_paths);
    let mut taken: BTreeSet<String> = BTreeSet::new();
    let mut names = BTreeMap::new();
    for path in module_paths.iter().copied().collect::<BTreeSet<_>>() {
        let mut page = page_of(path, with_package);
        let mut count = 2;
        while !taken.insert(page.to_string_lossy().to_lowercase()) {
            page = page_of(&format!("{path}-{count}"), with_package);
            count += 1;
        }
        names.insert(path, page);
    }
    names
}

/// Whether these modules' pages can leave the package's name out of their
/// paths: they are one package's, and no two would be one file.
///
/// **What this prevents: a page written over another one.** `one::util` and
/// `two::util` were both `util.md`, and so were `p` and `p::p`; the second
/// replaced the first, and the count said nothing was missing. It decides for
/// all of them together, so that a page's path does not depend on which other
/// package happens to have a module of the same name.
fn one_package_suffices(module_paths: &[&str]) -> bool {
    let packages: BTreeSet<&str> = module_paths.iter().filter_map(|path| path.split("::").next()).collect();
    let pages: BTreeSet<PathBuf> = module_paths.iter().map(|path| page_of(path, false)).collect();
    packages.len() <= 1 && pages.len() == module_paths.len()
}

/// The `.kh` files to document, which is not the same set a build would use.
///
/// Two differences from [`collect_sources`], and both matter.
///
/// **Every platform's files, not this machine's.** A build reads
/// `socket_windows.kh` and never opens `socket_linux.kh`; documentation has to
/// read all three, or the published reference for `std::net::socket` is
/// whichever platform the person who ran the command happened to be on, and
/// `--check` fails in CI for no reason anybody can see. [`khora_doc::merge`]
/// puts the variants back together.
///
/// **No `std` and no dependencies.** A build needs them to resolve a name;
/// documentation of `packages/postgres` that also emitted fifteen pages of
/// `std` would be documenting something nobody asked about.
fn documentable(paths: &[PathBuf]) -> Result<Vec<PathBuf>> {
    let roots: Vec<PathBuf> =
        if paths.is_empty() { vec![PathBuf::from(".")] } else { paths.to_vec() };
    let mut out = Vec::new();
    for root in &roots {
        if root.is_dir() {
            every_source(root, &mut out)?;
        } else {
            out.push(root.clone());
        }
    }
    // Sorted, because `merge` settles a disagreement between two files of one
    // module by taking the earlier, and "earlier" has to mean something stable.
    out.sort();
    out.dedup();
    Ok(out)
}

fn every_source(dir: &Path, out: &mut Vec<PathBuf>) -> Result<()> {
    for entry in std::fs::read_dir(dir).with_context(|| format!("reading {}", dir.display()))? {
        let path = entry?.path();
        if path.is_dir() {
            if passed_over(&path) {
                continue;
            }
            if khora_manifest::leads_out(&path) {
                left_out(&path);
                continue;
            }
            every_source(&path, out)?;
        } else if path.extension().is_some_and(|e| e == "kh") {
            out.push(path);
        }
    }
    Ok(())
}

/// The same text whatever a checkout did to its line endings.
fn unified(text: &str) -> String {
    text.replace("\r\n", "\n")
}

/// Every `.md` already under `out`, so the ones this run did not write can go.
/// The name of the record a generated tree keeps of its own pages.
const DOC_OWNED: &str = ".khora-doc";

/// Whether the file at `path` says that `khora doc` wrote it, or is empty.
///
/// **It says so first, below the front matter.** Anywhere else it is a page
/// somebody wrote that quotes one of these.
fn is_a_page_of_ours(path: &Path) -> std::io::Result<bool> {
    let bytes = std::fs::read(path)?;
    let text = unified(&String::from_utf8_lossy(&bytes));
    let body = text.strip_prefix("---\n").and_then(|rest| rest.split_once("\n---\n")).map(|(_, body)| body);
    Ok(bytes.is_empty() || body.is_some_and(|body| body.trim_start().starts_with(khora_doc::GENERATED)))
}

/// The pages a previous `khora doc` wrote into `out`.
///
/// **Absent means "nothing here is mine"**, which is the safe reading in both
/// directions: a directory this command has never written to loses nothing,
/// and the first run after this file was introduced adopts the tree by
/// recording it rather than by deleting it.
///
/// A line that is not a page under `out` is passed over. This command writes
/// none, and the record is a committed file that anybody can edit: `../notes.md`
/// in it had `khora doc` delete a file outside the directory.
fn owned_pages(out: &Path) -> BTreeSet<PathBuf> {
    let Ok(text) = std::fs::read_to_string(out.join(DOC_OWNED)) else {
        return BTreeSet::new();
    };
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .filter(|line| {
            let page = Path::new(line);
            page.extension().is_some_and(|e| e == "md")
                && page.components().all(|part| matches!(part, std::path::Component::Normal(_)))
        })
        .map(|line| out.join(line))
        .collect()
}

/// Records the pages just written, so the next run knows what it may remove.
///
/// Paths are relative and `/`-separated, because this file is committed
/// alongside the tree it describes and a Windows checkout and a Linux one have
/// to agree about it.
fn write_owned<'a>(out: &Path, pages: impl Iterator<Item = &'a PathBuf>) -> Result<()> {
    let mut text = String::from(
        "# Written by `khora doc`. It lists the pages this directory's\n\
         # generator owns, and is what lets a later run delete a page whose\n\
         # module is gone without touching anything it did not write.\n",
    );
    let mut lines: Vec<String> = Vec::new();
    for page in pages {
        let relative = page.strip_prefix(out).unwrap_or(page);
        let mut spelled = String::new();
        for (i, part) in relative.components().enumerate() {
            if i > 0 {
                spelled.push('/');
            }
            spelled.push_str(&part.as_os_str().to_string_lossy());
        }
        lines.push(spelled);
    }
    lines.sort();
    for line in lines {
        text.push_str(&line);
        text.push('\n');
    }
    std::fs::create_dir_all(out).with_context(|| format!("creating {}", out.display()))?;
    khora_manifest::saving::save(&out.join(DOC_OWNED), text)
        .with_context(|| format!("writing {}", out.join(DOC_OWNED).display()))
}

fn existing_pages(out: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut stack = vec![out.to_path_buf()];
    while let Some(here) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&here) else { continue };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path.extension().is_some_and(|e| e == "md") {
                found.push(path);
            }
        }
    }
    found.sort();
    found
}

/// Removes the directories that deleting `page` left empty, up to `out`.
///
/// **Not every empty directory under `out`**, which is what this removed. In
/// a new repository `.git/refs` holds only empty ones, and after `khora doc
/// src --out .` git found no repository there.
fn prune_empty(out: &Path, page: &Path) {
    let above = page.ancestors().skip(1).take_while(|dir| *dir != out && dir.starts_with(out));
    for dir in above {
        // Refused for one that is not empty, and then so are those above it.
        if std::fs::remove_dir(dir).is_err() {
            return;
        }
    }
}

/// Whether `khora update ...` is the toolchain's update in its old spelling.
///
/// `--pre` belongs only to the toolchain's update, and outside any project
/// there are no dependencies to update. Anything else is the dependencies'.
fn toolchain_update_spelled_old(dependencies: &[String], path: &Path, pre: bool) -> bool {
    pre || (dependencies.is_empty() && nearest_manifest(path).is_none())
}

/// `khora update [<dependency>...]`: raise requirements, resolve again, and
/// hold what each dependency reaches to what was approved.
///
/// **Updating is not approving.** A dependency already in `khora.lock` whose
/// new version reaches more is refused exactly as a build refuses it, and the
/// refusal names the `khora approve` to run; the manifest and the lockfile
/// keep the new versions, so the next build refuses the same way until then.
/// They have to: put back, they would leave `khora approve` nothing to approve.
///
/// **A resolution that fails puts them back**, since nothing the person can
/// approve would make it succeed. See [`khora_pkg::Before`].
fn update_dependencies(path: &Path, names: &[String]) -> Result<()> {
    changes_the_lockfile("update")?;
    let manifest_path = nearest_manifest(path).with_context(|| {
        format!("no `khora.toml` in {} or any directory above it", path.display())
    })?;
    clear_leftovers(std::iter::once(manifest_path.as_path()));
    let store = khora_pkg::Store::open()?;
    let lock_before = khora_pkg::lock_path_for(&manifest_path);
    let before = khora_pkg::Lockfile::read(&lock_before).unwrap_or_default();

    // A workspace root depends on nothing itself: each member is resolved,
    // and held to its approvals, against the one lockfile.
    let members = khora_manifest::read_workspace(&manifest_path)
        .map_err(|why| anyhow::anyhow!("{}", why.with_file(&manifest_path)))?
        .map(|w| w.members)
        .unwrap_or_default();
    let manifests: Vec<PathBuf> = if members.is_empty() {
        vec![manifest_path.clone()]
    } else {
        members.iter().map(|m| m.join("khora.toml")).collect()
    };
    let moving = if names.is_empty() { khora_pkg::Moving::All } else { khora_pkg::Moving::These(names) };

    let files = khora_pkg::Before::of(&manifest_path)?;
    let updated =
        khora_pkg::update(&manifest_path, &store, names).map_err(|why| dependencies::undone(&files, &[], why))?;
    // `./khora.toml` reads as `khora.toml`: the file in the directory the
    // command ran in.
    let shown = |path: &Path| path.strip_prefix(".").unwrap_or(path).display().to_string();
    let raises: Vec<String> = updated
        .raised
        .iter()
        .map(|raised| match &raised.from {
            Some(from) => {
                format!("{}: version \"{from}\" -> \"{}\" in {}", raised.name, raised.to, shown(&raised.manifest))
            }
            None => format!(
                "{}: added version \"{}\" to {}, since it is a dependency of a dependency",
                raised.name,
                raised.to,
                shown(&raised.manifest)
            ),
        })
        .collect();
    // Resolving any member resolves the workspace, so a conflict is found
    // here, before a word is printed about requirements that did not stay.
    let resolve = |manifest: &Path| {
        khora_pkg::resolve_moving(manifest, &store, moving).map_err(|why| dependencies::undone(&files, &raises, why))
    };
    // Kept for its member's turn below: resolved a second time, a package new
    // to the lockfile is one that was already there, with no record of its
    // reach to hold it to.
    let mut first = Some(resolve(&manifests[0])?);
    for line in &raises {
        println!("{line}");
    }
    for pinned in &updated.pinned {
        println!(
            "{}: \"{}\" is an exact pin, which `khora update` leaves alone; {} is out. To take it, change the \
             requirement in khora.toml",
            pinned.name, pinned.written, pinned.newest
        );
    }
    for (name, newest) in &updated.newest_already {
        println!("{name}: {newest} is the newest release its requirement's line has");
    }
    for elsewhere in &updated.other_lines {
        println!(
            "{}: {} is out, on another line; `khora update` stays on {}. Moving lines can break \
             code: change the requirement to \"{}\" in khora.toml when ready",
            elsewhere.name, elsewhere.newest, elsewhere.line, elsewhere.suggested
        );
    }

    let mut lock_path = lock_before;
    for manifest in &manifests {
        let resolution = match first.take() {
            Some(resolution) => resolution,
            None => resolve(manifest)?,
        };
        for note in &resolution.notes {
            note_once(note.clone());
        }
        lock_path = resolution.lock_path.clone();
        let settled = khora_pkg::reach::settle(&resolution, khora_pkg::reach::Approval::Build { locked: false })
            .map_err(|why| dependencies::kept(&files, !raises.is_empty(), why))?;
        report_reach(&settled, &resolution.lock_path);
    }

    let after = khora_pkg::Lockfile::read(&lock_path).unwrap_or_default();
    let mut moved = 0;
    for entry in &after.packages {
        let old = before.get(&entry.name);
        let was = old.and_then(|o| o.version.clone().or_else(|| o.revision.as_ref().map(|r| r.chars().take(12).collect())));
        let now = entry.version.clone().or_else(|| entry.revision.as_ref().map(|r| r.chars().take(12).collect()));
        if was != now {
            moved += 1;
            match (was, now) {
                (Some(was), Some(now)) => println!("  {} {was} -> {now}", entry.name),
                (None, Some(now)) => println!("  {} {now} (new)", entry.name),
                _ => {}
            }
        }
    }
    if moved == 0 {
        println!("khora.lock is unchanged: every dependency is at the version its requirements select");
    }
    Ok(())
}

/// `khora install [url]` -- add a dependency, or fetch the declared ones.
///
/// Two commands sharing a name, and they belong together: both end at "the
/// lockfile now matches the manifest, and everything it names is on this
/// machine". With a URL the manifest gains a line first.
///
/// **A bare name is looked up in the package index and nowhere else**, and
/// then installed exactly as its URL would be: a table of well-known names
/// here would be an index with none of the review that makes one worth
/// trusting, and writing the index's name into the manifest would make every
/// build depend on it.
///
/// **It reports what was locked, and only once it is.** The entry has to be
/// written before it can be resolved, so a version that another package rules
/// out, or a conflict, is found after; `khora.toml` is put back then, and
/// nothing has been said about adding anything.
fn install(url: Option<&str>, asked: khora_pkg::Asked<'_>, subdir: Option<&str>, path: &Path) -> Result<()> {
    dependencies::must_exist(path)?;
    let manifest_path = nearest_manifest(path).with_context(|| {
        format!(
            "no `khora.toml` in {} or any directory above it, and installing is about a \
             project",
            path.display()
        )
    })?;
    clear_leftovers(std::iter::once(manifest_path.as_path()));
    let store = khora_pkg::Store::open()?;
    let mut advice = None;
    let mut changing = None;

    let resolution = if let Some(url) = url {
        changes_the_lockfile(&format!("install {url}"))?;
        if let Some((name, version)) = name_and_version(url) {
            anyhow::bail!(
                "`{url}` is a name and a version. The version goes in `--version`:\n    \
                 khora install {name} --version {version}"
            );
        }
        let (address, subdir, looked_up) = if looks_like_a_url(url) {
            (url.to_string(), subdir.map(str::to_string), None)
        } else {
            if subdir.is_some() {
                anyhow::bail!(
                    "`--subdir` goes with a URL. `{url}` is a name, and its entry in the package \
                     index already says where in its repository the package is"
                );
            }
            let entry = from_index(url, &store)?;
            (entry.git, entry.subdir, Some(url))
        };
        let before = khora_pkg::Before::of(&manifest_path)?;
        // Put back here too: a disk that fills up while `khora.toml` is being
        // written leaves half of it.
        let done = khora_pkg::install(&manifest_path, &address, asked, subdir.as_deref(), looked_up, &store)
            .map_err(|why| dependencies::undone(&before, &[], why))?;
        let resolution = match &done.selected {
            Some(version) => {
                khora_pkg::resolve_at(&manifest_path, &store, locked_requested(), &done.name, version)
            }
            None => khora_pkg::resolve(&manifest_path, &store, locked_requested()),
        }
        .map_err(|why| dependencies::undone(&before, &[], why))?;
        if let (Some(name), khora_pkg::Asked::NewestRelease) = (looked_up, asked) {
            advice = dependencies::may_not_fit(khora_toolchain::RUNNING, name, &done.version, &address, path);
        }
        changing = Some((before, done.outcome != khora_pkg::Outcome::Unchanged));
        let verb = done.outcome.verb();
        println!(
            "{verb} {} {} in {}",
            done.name,
            done.version,
            manifest_path.display()
        );
        match &done.requirement {
            Some(requirement) => println!("  {address}, version \"{requirement}\""),
            None => println!("  {address} at {}", done.revision),
        }
        println!("  import {}::...", done.name);
        resolution
    } else {
        khora_pkg::resolve(&manifest_path, &store, locked_requested())?
    };
    let count = resolution.packages.len();
    println!(
        "{count} {} resolved",
        if count == 1 { "package" } else { "packages" }
    );
    for note in &resolution.notes {
        eprintln!("note: {note}");
    }
    // A package new to the lockfile has its reach recorded and shown, item
    // by item, since this is the moment the person installing can read it.
    // One already there is held to what was approved, as a build holds it:
    // installing again is not reading what changed.
    let settled = khora_pkg::reach::settle(
        &resolution,
        khora_pkg::reach::Approval::Build { locked: locked_requested() },
    )
    .map_err(|why| match &changing {
        Some((before, written)) => dependencies::kept(before, *written, why),
        None => why,
    })?;
    if let Some(upgraded) = &settled.upgrade {
        hold_upgrade(&resolution.lock_path, upgraded, Vec::new());
    }
    for recorded in settled.recorded.iter().filter(|r| !r.added.is_empty()) {
        println!("`{}` reaches:", recorded.name);
        for (item, place) in &recorded.added {
            println!("  + {item}  {place}");
        }
    }
    if let Some(advice) = advice {
        eprintln!("note: {advice}");
    }
    Ok(())
}

/// Whether an argument is an address rather than a bare name.
///
/// Deliberately loose: a name has no `:` or `\` in it, and
/// `deploy@host:path`, `C:\repo` and `\\server\repo` do. Whether an address
/// can be used is for `khora_manifest::address` and git to say.
fn looks_like_a_url(argument: &str) -> bool {
    argument.contains([':', '\\']) || argument.starts_with(['.', '/'])
}

/// The two halves of `postgres:0.1` or `postgres@0.1`, as other package
/// managers spell a version.
///
/// **What this prevents: ssh to a host called `postgres`**, which is how git
/// reads the first of them. Only numbers with dots between them count, and
/// what may follow a `-` after three, so `host:path` is not taken for it, nor
/// is `host:2048.git`.
fn name_and_version(argument: &str) -> Option<(&str, &str)> {
    let (name, version) = argument.split_once([':', '@'])?;
    let named = !name.is_empty() && name.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '-');
    let (numbers, pre) = version.split_once('-').map_or((version, None), |(n, p)| (n, Some(p)));
    let parts: Vec<&str> = numbers.split('.').collect();
    let numbered = parts.iter().all(|part| !part.is_empty() && part.chars().all(|c| c.is_ascii_digit()))
        && match pre {
            None => (2..=3).contains(&parts.len()),
            Some(pre) => parts.len() == 3 && pre.chars().all(|c| c.is_ascii_alphanumeric() || ".-".contains(c)),
        };
    (named && numbered).then_some((name, version))
}

#[cfg(all(test, feature = "llvm"))]
mod uncached {
    use super::uncached_is_news;

    /// A missing linker is one error, not an aside about the cache and then an
    /// error; every other build without a key still says so.
    ///
    /// A function rather than a run of `khora build`, because a compiler built
    /// from this tree finds the LLVM it was built with whatever `PATH` says.
    #[test]
    fn a_build_with_no_linker_says_nothing_about_the_cache() {
        assert!(!uncached_is_news(None, false));
        assert!(!uncached_is_news(Some("x86_64-unknown-linux-musl"), false));
        assert!(uncached_is_news(Some("wasm32-unknown-unknown"), false), "that build succeeds");
        assert!(uncached_is_news(None, true));
    }
}

#[cfg(test)]
mod install_argument {
    #[test]
    fn a_version_typed_after_the_name_is_not_a_host() {
        for (typed, version) in [
            ("postgres:0.1", "0.1"),
            ("postgres@0.1", "0.1"),
            ("postgres@0.2.0-rc.1", "0.2.0-rc.1"),
        ] {
            assert_eq!(super::name_and_version(typed), Some(("postgres", version)), "{typed}");
        }
        for other in [
            "postgres",
            "host:path",
            "host:2048.git",
            "host:2048-game",
            "deploy@host:a/b",
            "git@10.0.0.1:a/b",
            "host:0.1/x",
            r"C:\repo",
            "https://a.b/c",
        ] {
            assert_eq!(super::name_and_version(other), None, "{other}");
        }
    }

    #[test]
    fn an_address_is_told_from_a_name() {
        for address in [
            "https://example.com/a/b.git",
            "git@example.com:a/b",
            "deploy@example.com:a/b",
            "example.com:a/b",
            "/srv/repo",
            "./repo",
            r"C:\repo",
            "C:/repo",
            r"\\server\repo",
        ] {
            assert!(super::looks_like_a_url(address), "{address}");
        }
        for name in ["postgres", "plugin-host", "my_package"] {
            assert!(!super::looks_like_a_url(name), "{name}");
        }
    }
}

/// The package index, read from the copy in `KHORA_HOME` beside `store`.
fn open_index(store: &khora_pkg::Store, refresh: khora_pkg::index::Refresh) -> Result<khora_pkg::index::Index> {
    let index = khora_pkg::index::open(&store.root().with_file_name("index"), refresh)?;
    for note in &index.notes {
        eprintln!("note: {note}");
    }
    if !index.fetched && khora_pkg::versions::offline() {
        eprintln!(
            "note: offline: using the package index fetched {}",
            khora_pkg::index::described_age(index.age)
        );
    }
    Ok(index)
}

/// The index's entry for `name`, or a refusal naming what is close to it.
fn from_index(name: &str, store: &khora_pkg::Store) -> Result<khora_pkg::index::Entry> {
    let index = open_index(store, khora_pkg::index::Refresh::IfStale)?;
    if let Some(entry) = index.find(name) {
        return Ok(entry.clone());
    }
    let near = index.near(name);
    anyhow::bail!(
        "the package index ({}) has no package called `{name}`.{}\n\
         A package the index does not list is installed by address:\n    \
         khora install https://example.com/some/repo.git\n\
         with `--subdir <directory>` if it sits inside the repository rather than at its root",
        index.location,
        if near.is_empty() { String::new() } else { format!(" Close: {}.", near.join(", ")) }
    )
}

/// `khora search <words>`.
fn search(words: &[String], refresh: bool, versions: bool) -> Result<()> {
    let store = khora_pkg::Store::open()?;
    let refresh = if refresh { khora_pkg::index::Refresh::Always } else { khora_pkg::index::Refresh::IfStale };
    let index = open_index(&store, refresh)?;
    let hits = index.search(words);
    if hits.is_empty() {
        println!("no package in the index matches {}", words.join(" "));
        return Ok(());
    }
    for entry in hits {
        let newest = if versions {
            let tags = khora_pkg::versions::tags(&entry.git, entry.subdir.as_deref(), &store.root().with_file_name("tags"));
            match tags {
                Ok(tags) => match tags.iter().rev().find(|t| t.version.pre.is_none()) {
                    Some(tag) => format!("  {}", tag.version),
                    None => "  (no release yet)".to_string(),
                },
                Err(why) => format!("  (versions unavailable: {why})"),
            }
        } else {
            String::new()
        };
        println!("{}  {}{newest}", entry.name, entry.description);
        println!("    khora install {}", entry.name);
    }
    Ok(())
}

/// The directory of the package `start` is part of.
///
/// **The nearest manifest is not necessarily a package.** A workspace root has
/// no `[package]`, and treating its directory as one made `khora check` on a
/// single file compile every member of the workspace: the file's *package* was
/// the whole repository. So a manifest without a `[package]` is walked past,
/// exactly as a directory without a manifest is.
///
/// **For a directory, the one it is *in***, so not itself: [`package_of`]
/// asks both.
fn enclosing_package(start: &Path) -> Option<PathBuf> {
    upward(start).into_iter().skip(usize::from(start.is_dir())).find(|directory| {
        let manifest = directory.join("khora.toml");
        manifest.is_file()
            && khora_manifest::Manifest::load(&manifest).is_ok_and(|parsed| parsed.manifest.package.is_some())
    })
}

/// The directory `start` is, or is in, and every one above it, nearest first.
///
/// **What this prevents: a file joining the package its caller stands in.**
/// Dropping the last word of a relative path goes up only while there are
/// words. `../loose/tool.kh` went to `../loose`, to `..` and then to the empty
/// path, which is the working directory: `khora build ../loose/tool.kh` typed
/// in a package compiled the file with that package's permissions, to that
/// package's output. And `main.kh` typed in `src` never left `src`, so it was
/// in no package at all. Here `..` is what comes after the last word.
///
/// **A symbolic link that was typed is a directory like any other**: above
/// `app/src/main.kh` is `app`, wherever `src` leads, because that is the
/// package whose walk finds the file.
fn upward(start: &Path) -> Vec<PathBuf> {
    use std::path::Component;
    let from = if start.is_dir() { start } else { start.parent().unwrap_or(Path::new(".")) };
    // The empty path means the working directory, which is `.` rather than
    // nowhere.
    let named = |path: &Path| if path.as_os_str().is_empty() { PathBuf::from(".") } else { path.to_path_buf() };
    let mut here = named(from);
    let mut found = Vec::new();
    loop {
        let above = match here.components().next_back() {
            Some(Component::Normal(_)) => here.parent().map(named),
            Some(Component::CurDir | Component::ParentDir) | None => {
                // Above the root is the root again.
                let is_below = here.canonicalize().is_ok_and(|real| real.parent().is_some());
                is_below.then(|| if here == Path::new(".") { PathBuf::from("..") } else { here.join("..") })
            }
            Some(Component::RootDir | Component::Prefix(_)) => None,
        };
        found.push(here);
        match above {
            Some(above) => here = above,
            None => return found,
        }
    }
}

/// The `khora.toml` governing `start`: in it if it is a directory, beside it if
/// it is a file, or in the nearest ancestor of either.
///
/// **The directory component is never dropped.** A manifest spelled as the
/// bare name `khora.toml` has no parent to look above: reading it found no
/// workspace root, so a member inheriting `lints.workspace = true` was told
/// "there is no workspace root above this manifest to take it from" with the
/// root two directories up. `./khora.toml` has one, and [`upward`] spells the
/// working directory that way.
fn nearest_manifest(start: &Path) -> Option<PathBuf> {
    upward(start).into_iter().map(|directory| directory.join("khora.toml")).find(|manifest| manifest.is_file())
}

/// Whether two paths name the same file.
///
/// By canonical path where both exist, and by the paths themselves otherwise —
/// a `src/main.kh` that is not there cannot be canonicalized and also cannot be
/// in the list being filtered.
fn same_file(a: &Path, b: &Path) -> bool {
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(x), Ok(y)) => x == y,
        _ => a == b,
    }
}

/// Whether `file` is inside `directory`.
///
/// The containment counterpart of [`same_file`], and canonical for the same
/// reason: `.` and `./src/bin/backfill.kh` are one inside the other and share
/// no prefix as written, while `../pkg` and `pkg` share one and mean different
/// things. Falls back to the paths themselves where either does not exist,
/// which is the case a caller comparing two paths it just built cannot hit.
fn under(directory: &Path, file: &Path) -> bool {
    match (std::fs::canonicalize(directory), std::fs::canonicalize(file)) {
        (Ok(dir), Ok(file)) => file.starts_with(dir),
        _ => file.starts_with(directory),
    }
}

/// Whether `dir` is a package's `src/bin`.
///
/// By position rather than by name: a directory called `bin` three levels down
/// inside somebody's data is not this, and the one that is has a manifest two
/// levels up. `.` and the empty path are one too, for whoever stands in it.
fn is_bin_dir(dir: &Path) -> bool {
    let placed = |dir: &Path| {
        dir.file_name().is_some_and(|n| n == "bin")
            && dir.parent().is_some_and(|src| src.file_name().is_some_and(|n| n == "src"))
            && dir.parent().and_then(Path::parent).is_some_and(|root| root.join("khora.toml").is_file())
    };
    let here = if dir.as_os_str().is_empty() { Path::new(".") } else { dir };
    placed(dir) || here.canonicalize().is_ok_and(|real| placed(&real))
}

/// Whether a source file declares a `test` block.
///
/// **Read from the file rather than guessed from its name.** `_test.kh` is a
/// convention, not a rule -- nothing rejects a test in `checks.kh` -- so a
/// filename test would silently mean something different for anybody who
/// named theirs otherwise. Parsing is what `khora test` effectively does to
/// find them, and this asks the same question of the same tree.
///
/// A file that cannot be read or does not parse is not a test file: it is
/// somebody else's error to report, and answering `false` leaves it in the
/// compilation where the real diagnostic will find it.
fn holds_a_test(path: &Path) -> bool {
    let Ok(text) = std::fs::read_to_string(path) else {
        return false;
    };
    khora_syntax::parse(&text)
        .source_file()
        .decls()
        .any(|declaration| matches!(declaration, khora_syntax::ast::Decl::Test(_)))
}

/// The programs in a package's `src/bin`, sorted, or nothing if it has none.
///
/// **One program per file, named after the file.** `src/bin/backfill.kh`
/// becomes `build/backfill.exe`. A directory inside `src/bin` is not looked
/// into: a program that needs several modules is a package, and the shape that
/// makes that clear is the one that does not almost work.
pub(crate) fn binaries(package: &Path) -> Vec<PathBuf> {
    let dir = package.join("src").join("bin");
    let Ok(entries) = std::fs::read_dir(&dir) else { return Vec::new() };
    let mut out: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_file() && p.extension().is_some_and(|e| e == "kh"))
        .collect();
    out.sort();
    out
}

/// Whether a package has a program for `khora build` to make: one in
/// `src/bin`, or a function named `main`.
///
/// A file that does not parse counts as one. What it declares is not known,
/// and the build is what says what is wrong with it; taken for a library, a
/// broken program would be passed over and the build called a success.
pub(crate) fn has_program(package: &Path) -> bool {
    let mut files = Vec::new();
    if !binaries(package).is_empty() || gather(package, &mut files).is_err() {
        return true;
    }
    files.iter().any(|file| {
        let Ok(text) = std::fs::read_to_string(file) else { return true };
        let parsed = khora_syntax::parse(&text);
        !parsed.ok()
            || parsed.source_file().decls().any(|declaration| match declaration {
                khora_syntax::ast::Decl::Fn(function) => {
                    function.name().and_then(|name| name.ident()).is_some_and(|name| name == "main")
                }
                _ => false,
            })
    })
}

/// Which files a [`walk`] takes.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Files {
    /// What a build here compiles.
    OfThisTarget,
    /// Those for other targets as well, for asking whether there is any code.
    OfEveryTarget,
}

/// A directory no walk looks into, by name.
fn passed_over(directory: &Path) -> bool {
    directory.file_name().is_some_and(|n| n == "build" || n == "target" || n == ".git")
        || khora_manifest::staging::is_staging(directory)
}

/// Says that the sources in a linked directory are not compiled, if there are
/// any: the error that follows is "cannot find module", about a file the
/// reader can see. Looks in the directory itself and no deeper, since it may
/// be `/`.
fn left_out(link: &Path) {
    let Ok(entries) = std::fs::read_dir(link) else { return };
    let holds_source = entries.flatten().any(|entry| entry.path().extension().is_some_and(|e| e == "kh"));
    let back_up = link.canonicalize().ok().zip(link.parent().and_then(|p| p.canonicalize().ok()));
    if holds_source && !back_up.is_some_and(|(target, holder)| holder.starts_with(target)) {
        note_once(format!(
            "`{}` is a symbolic link out of the package, so the Khora files in it are not part of it. To use \
             them, make that directory a package and depend on it by `path`, or link each file",
            link.display()
        ));
    }
}

fn walk(dir: &Path, out: &mut Vec<PathBuf>, wanted: Files) -> Result<()> {
    for entry in std::fs::read_dir(dir).with_context(|| format!("reading {}", dir.display()))? {
        let path = entry?.path();
        if path.is_dir() {
            if passed_over(&path) {
                continue;
            }
            // **A manifest is a package boundary, and a walk stops at one.**
            // The doc comment on `collect_sources` already says the package is
            // the manifest's directory; this is where that stopped being true.
            // A package nested inside another -- a scratch reproducer, a
            // vendored copy, a half-finished second program -- was absorbed
            // into its parent's compilation, so its `fn main` competed with
            // the parent's and its errors were reported against the parent.
            //
            // Workspace members are unaffected: they are checked one at a
            // time by the member loop rather than by walking the root, and a
            // dependency arrives as its own `gather` call.
            if path.join("khora.toml").is_file() {
                continue;
            }
            // **`src/bin` is not part of the package's own compilation.**
            // Each file in it is a program of its own, built with the
            // package's modules but not with the others -- so a walk that
            // swept them in would put every `main` in the package into one
            // program, which is the state this directory exists to leave.
            // `binaries` lists them and `sources_for` puts exactly one back.
            if is_bin_dir(&path) {
                continue;
            }
            if khora_manifest::leads_out(&path) {
                left_out(&path);
                continue;
            }
            walk(&path, out, wanted)?;
        } else if path.extension().is_some_and(|e| e == "kh") {
            // A file whose name carries a target suffix belongs to that target
            // only — `socket_windows.kh` is not read at all elsewhere, so two
            // files may declare the same module. `khora_db::selected_for_target`.
            if wanted == Files::OfEveryTarget || khora_db::selected_for_target(&path, khora_db::host_target()) {
                out.push(path);
            }
        }
    }
    Ok(())
}

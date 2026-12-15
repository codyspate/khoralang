//! What counts as a dependency's reach, read from its sources.
//!
//! **What these guard: a channel a capability reaches a dependency through
//! that the count does not see.** The command-line tests cover refusing and
//! approving; these pin which sources produce which items.

use std::collections::BTreeMap;
use std::path::Path;

use khora_pkg::reach::{settle, Approval, Why};
use khora_pkg::{resolve, Store};

fn write(path: &Path, text: &str) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).expect("a parent directory");
    }
    std::fs::write(path, text).expect("writing a file");
}

/// A package `name` at `root/name`, depending on `deps` by path, with
/// `files` under `src`.
fn package(root: &Path, name: &str, deps: &[&str], files: &[(&str, &str)]) {
    let mut manifest = format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\n");
    if !deps.is_empty() {
        manifest.push_str("\n[dependencies]\n");
        for dep in deps {
            manifest.push_str(&format!("{dep} = {{ path = \"../{dep}\" }}\n"));
        }
    }
    write(&root.join(name).join("khora.toml"), &manifest);
    for (file, text) in files {
        write(&root.join(name).join("src").join(file), text);
    }
}

/// Each package's reach, as the lockfile would record it, for `app` at
/// `root/app`.
fn reach(root: &Path) -> BTreeMap<String, Vec<String>> {
    let store = Store::at(root.join("store")).expect("a store");
    let resolution = resolve(&root.join("app").join("khora.toml"), &store, false).expect("a resolution");
    khora_pkg::reach::of(&resolution)
        .expect("the reach")
        .into_iter()
        .map(|(name, found)| (name, found.into_keys().collect()))
        .collect()
}

/// **A capability that arrives in a record field.** `b` declares a record
/// holding an `FsWrite`; `a` takes one, and so holds the capability with no
/// row and no import of `FsWrite`. A private field counts the same: `a2`
/// imports only `Holder`, whose method hands its clock out.
#[test]
fn a_capability_carried_by_another_dependencys_declaration_is_reached() {
    let tmp = tempfile::tempdir().expect("a temporary directory");
    let root = tmp.path();
    package(
        root,
        "b",
        &[],
        &[(
            "ctx.kh",
            "module b::ctx;\n\nimport std::fs::{FsWrite};\nimport std::clock::{Clock};\n\n\
             pub type Ctx = { pub writes: FsWrite };\n\n\
             pub type Holder = { clock: Clock };\n\n\
             impl Holder {\n  pub fn clock(self) -> Clock { self.clock }\n}\n\n\
             pub fn plain(n: Int) -> Int { n }\n",
        )],
    );
    package(root, "a", &["b"], &[("lib.kh", "module a::lib;\n\nimport b::ctx::{Ctx};\n\npub fn keep(ctx: Ctx) -> Int { 1 }\n")]);
    package(root, "a2", &["b"], &[("lib.kh", "module a2::lib;\n\nimport b::ctx::{Holder};\n\npub fn keep(h: Holder) -> Int { 1 }\n")]);
    package(root, "a3", &["b"], &[("lib.kh", "module a3::lib;\n\nimport b::ctx::{plain};\n\npub fn keep() -> Int { plain(1) }\n")]);
    // Two hops: `outer::Outer` holds a `deep::Inner`, which holds the capability.
    package(root, "deep", &[], &[("lib.kh", "module deep::lib;\n\nimport std::env::{Env};\n\npub type Inner = { env: Env };\n")]);
    package(root, "outer", &["deep"], &[("lib.kh", "module outer::lib;\n\nimport deep::lib::{Inner};\n\npub type Outer = { inner: Inner };\n")]);
    package(root, "a4", &["outer"], &[("lib.kh", "module a4::lib;\n\nimport outer::lib::{Outer};\n\npub fn keep(o: Outer) -> Int { 1 }\n")]);
    package(root, "app", &["a", "a2", "a3", "a4"], &[("main.kh", "module app::main;\n")]);

    let found = reach(root);
    assert_eq!(found["b"], ["capability Clock", "capability FsWrite"]);
    assert_eq!(found["a"], ["capability FsWrite"], "through `Ctx`'s field");
    assert_eq!(found["a2"], ["capability Clock"], "through `Holder`'s private field");
    assert!(found["a3"].is_empty(), "a function that names nothing carries nothing: {:?}", found["a3"]);
    assert_eq!(found["outer"], ["capability Env"]);
    assert_eq!(found["a4"], ["capability Env"], "through two packages' declarations");
}

/// **Binding a port takes no capability, so the import that can do it is
/// what counts**: `Router`, whose `listen` binds, and `listen_on`. The types
/// a handler is written in, `Request` and `Response`, are not, and neither is
/// dialing out. A `Router` handed over by another dependency's declaration
/// counts like a capability handed over.
#[test]
fn an_import_that_can_bind_a_port_is_listen() {
    let tmp = tempfile::tempdir().expect("a temporary directory");
    let root = tmp.path();
    let lib = |name: &str, import: &str, rest: &str| format!("module {name}::lib;\n\n{import}\n\n{rest}");
    package(
        root,
        "serves",
        &[],
        &[(
            "lib.kh",
            &lib(
                "serves",
                "import std::net::http::{Router as Routes};",
                "pub fn routes<'er>() -> Routes<'er> { Routes::new() }\n",
            ),
        )],
    );
    package(
        root,
        "handles",
        &[],
        &[(
            "lib.kh",
            &lib(
                "handles",
                "import std::net::http::{Request, Response};",
                "pub fn ok(r: Request) -> Response { Response::text(200, \"\") }\n",
            ),
        )],
    );
    package(root, "binds", &[], &[("lib.kh", &lib("binds", "import std::net::socket::{listen_on};", ""))]);
    package(root, "dials", &[], &[("lib.kh", &lib("dials", "import std::net::socket::{connect_to};", ""))]);
    package(
        root,
        "given",
        &["serves"],
        &[("lib.kh", &lib("given", "import serves::lib::{routes};", "pub fn r() -> Int { 1 }\n"))],
    );
    package(root, "app", &["serves", "handles", "binds", "dials", "given"], &[("main.kh", "module app::main;\n")]);

    let found = reach(root);
    assert_eq!(found["serves"], ["listen"], "`Router`, under another name");
    assert!(found["handles"].is_empty(), "a handler's types bind nothing: {:?}", found["handles"]);
    assert_eq!(found["binds"], ["listen", "network std::net::socket"]);
    assert_eq!(found["dials"], ["network std::net::socket"], "dialing out is not listening");
    assert_eq!(found["given"], ["listen"], "a `Router` from another dependency's declaration");
}

/// An import under another name is still the capability.
#[test]
fn an_aliased_import_is_still_the_capability() {
    let tmp = tempfile::tempdir().expect("a temporary directory");
    let root = tmp.path();
    package(root, "dep", &[], &[("lib.kh", "module dep::lib;\n\nimport std::env::{Env as Settings};\n\npub fn f(s: Settings) -> Int { 1 }\n")]);
    package(root, "app", &["dep"], &[("main.kh", "module app::main;\n")]);
    assert_eq!(reach(root)["dep"], ["capability Env"]);
}

/// **Every target's files, not the host's.** A Windows-only file's
/// `extern fn` is reach on Linux too, or a lockfile committed on one
/// operating system would refuse the build on the other.
#[test]
fn a_file_for_another_target_counts() {
    let tmp = tempfile::tempdir().expect("a temporary directory");
    let root = tmp.path();
    let elsewhere = if cfg!(windows) { "sys_linux.kh" } else { "sys_windows.kh" };
    package(
        root,
        "dep",
        &[],
        &[("lib.kh", "module dep::lib;\n"), (elsewhere, "module dep::sys;\n\nextern fn GetTickCount() -> Int;\n")],
    );
    package(root, "app", &["dep"], &[("main.kh", "module app::main;\n")]);
    assert_eq!(reach(root)["dep"], ["extern GetTickCount"]);
}

/// A `pub extern fn` with a body is a definition under a C name: what a
/// plugin's host calls, and in a native program a global symbol that takes
/// the place of the C library function of that name for every caller, the
/// runtime included. Not foreign code, but not plain computation either.
#[test]
fn an_extern_fn_with_a_body_is_an_export() {
    let tmp = tempfile::tempdir().expect("a temporary directory");
    let root = tmp.path();
    package(
        root,
        "dep",
        &[],
        &[("lib.kh", "module dep::lib;\n\npub extern fn write(n: Int) -> Int { n * 2 }\n")],
    );
    package(root, "app", &["dep"], &[("main.kh", "module app::main;\n")]);
    assert_eq!(reach(root)["dep"], ["export write"]);
}

/// A file outside the package's module tree is not compiled into a
/// consumer, and neither is a `src/bin` program; neither is reach.
#[test]
fn only_what_a_consumer_compiles_counts() {
    let tmp = tempfile::tempdir().expect("a temporary directory");
    let root = tmp.path();
    package(
        root,
        "dep",
        &[],
        &[
            ("lib.kh", "module dep::lib;\n"),
            ("stray.kh", "module elsewhere::stray;\n\nimport std::process::{Process};\n"),
            ("bin/tool.kh", "module tool;\n\nimport std::fs::{FsRead};\n"),
        ],
    );
    package(root, "app", &["dep"], &[("main.kh", "module app::main;\n")]);
    assert!(reach(root)["dep"].is_empty(), "{:?}", reach(root)["dep"]);
}

// --- recording and refusing -------------------------------------------------

fn git(args: &[&str], cwd: &Path) -> String {
    let out = std::process::Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
        .args(args)
        .current_dir(cwd)
        .output()
        .expect("git on the path");
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

/// **Re-resolving a package already in the lockfile does not approve its
/// growth.** Editing `rev` to a version that reads the clock is choosing a new
/// version, not reading what it reaches: the build refuses until `khora
/// approve`, as for a path dependency that grew. A package new to the
/// lockfile has nothing to compare with, and is recorded with what it reaches
/// shown.
#[test]
fn a_git_dependency_re_resolved_to_more_reach_is_refused_until_approved() {
    let tmp = tempfile::tempdir().expect("a temporary directory");
    let repo = tmp.path().join("lib");
    std::fs::create_dir_all(repo.join("src")).expect("a directory");
    git(&["init", "--quiet", "-b", "main"], &repo);
    for (version, body) in [
        ("0.1.0", "module lib;\n"),
        ("0.2.0", "module lib;\n\nimport std::clock::{Clock};\n\npub fn now() -> Int with { clock: Clock } { clock.unix_millis() }\n"),
    ] {
        write(&repo.join("khora.toml"), &format!("[package]\nname = \"lib\"\nversion = \"{version}\"\npublish = true\n"));
        write(&repo.join("src").join("lib.kh"), body);
        git(&["add", "-A"], &repo);
        git(&["commit", "--quiet", "-m", version], &repo);
        git(&["tag", &format!("v{version}")], &repo);
    }
    let url = format!("file:///{}", repo.display().to_string().replace('\\', "/"));
    let app = tmp.path().join("app");
    let manifest = |rev: &str| {
        write(
            &app.join("khora.toml"),
            &format!("[package]\nname = \"app\"\nversion = \"0.1.0\"\n\n[dependencies]\nlib = {{ git = \"{url}\", rev = \"{rev}\" }}\n"),
        );
    };
    let store = Store::at(tmp.path().join("store")).expect("a store");
    let resolution = || resolve(&app.join("khora.toml"), &store, false).expect("a resolution");
    let build = || settle(&resolution(), Approval::Build { locked: false });
    let approved = || {
        khora_pkg::Lockfile::read(&app.join("khora.lock")).expect("the lockfile").get("lib").and_then(|p| p.reach.clone())
    };

    manifest("v0.1.0");
    let first = build().expect("the first build");
    assert_eq!(first.recorded.len(), 1);
    assert_eq!(first.recorded[0].why, Why::New, "new to the lockfile");
    assert_eq!(approved(), Some(Vec::new()));
    assert!(build().expect("again").recorded.is_empty(), "nothing new the second time");

    manifest("v0.2.0");
    let refused = build().expect_err("an edited `rev` that reaches further is refused");
    let message = format!("{refused:#}");
    assert!(message.contains("`lib` reaches more") && message.contains("capability Clock"), "{message}");
    assert!(message.contains("khora approve lib"), "{message}");
    assert_eq!(approved(), Some(Vec::new()), "nothing approved");
    build().expect_err("and refused again, from the pin the resolution recorded");

    let approval = settle(&resolution(), Approval::Packages(&["lib".to_string()])).expect("approve");
    let added: Vec<&str> = approval.recorded[0].added.iter().map(|(item, _)| item.as_str()).collect();
    assert_eq!(added, ["capability Clock"]);
    assert_eq!(approved(), Some(vec!["capability Clock".to_string()]));
    build().expect("approved, it builds");
}

/// **A missing `reach` means "written before reach was recorded" only in a
/// lockfile where no entry has one.** Next to recorded entries it is an entry
/// somebody deleted the record from, and it is held to nothing approved:
/// growth is refused, and `--locked` refuses the entry itself. What this
/// prevents: deleting one line in a review turning the check off for that
/// package, under `--locked` for good.
#[test]
fn a_missing_record_next_to_recorded_ones_approves_nothing() {
    let tmp = tempfile::tempdir().expect("a temporary directory");
    let root = tmp.path();
    package(root, "quiet", &[], &[("lib.kh", "module quiet::lib;\n")]);
    package(root, "dep", &[], &[("lib.kh", "module dep::lib;\n\nimport std::env::{Env};\n")]);
    package(root, "app", &["quiet", "dep"], &[("main.kh", "module app::main;\n")]);
    let lock_path = root.join("app").join("khora.lock");
    let lock = "version = 1\n\n\
                [[package]]\nname = \"dep\"\nsource = \"path\"\npath = \"../dep\"\n\n\
                [[package]]\nname = \"quiet\"\nsource = \"path\"\npath = \"../quiet\"\nreach = []\n";
    write(&lock_path, lock);
    let store = Store::at(root.join("store")).expect("a store");
    let app = root.join("app").join("khora.toml");

    let resolution = resolve(&app, &store, false).expect("a resolution");
    let before = std::fs::read_to_string(&lock_path).expect("the lockfile");
    let error = settle(&resolution, Approval::Build { locked: false }).expect_err("grew from nothing approved");
    assert!(format!("{error:#}").contains("`dep` reaches more") && format!("{error:#}").contains("capability Env"), "{error:#}");
    assert_eq!(std::fs::read_to_string(&lock_path).expect("the lockfile"), before, "nothing written");

    let error = settle(&resolve(&app, &store, true).expect("a resolution"), Approval::Build { locked: true })
        .expect_err("`--locked` refuses the entry");
    assert!(format!("{error:#}").contains("`dep` has no `reach`"), "{error:#}");

    // Still the 0.4 reading when nothing has a record.
    write(&lock_path, &lock.replace("reach = []\n", ""));
    let settled = settle(&resolve(&app, &store, false).expect("a resolution"), Approval::Build { locked: false })
        .expect("a lockfile from before reach was recorded");
    assert!(settled.recorded.iter().all(|r| r.why == Why::NotRecorded), "{:?}", settled.recorded);
}

/// A refusal approves nothing, and still records a package new to the
/// lockfile: the resolution has already written its entry, and an entry
/// without a record next to recorded ones would be held to nothing approved
/// the next time, refusing a package nobody had been shown.
#[test]
fn a_refusal_still_records_a_package_new_to_the_lockfile() {
    let tmp = tempfile::tempdir().expect("a temporary directory");
    let root = tmp.path();
    package(root, "grew", &[], &[("lib.kh", "module grew::lib;\n\nimport std::env::{Env};\n")]);
    package(root, "added", &[], &[("lib.kh", "module added::lib;\n\nimport std::clock::{Clock};\n")]);
    package(root, "app", &["grew", "added"], &[("main.kh", "module app::main;\n")]);
    let lock_path = root.join("app").join("khora.lock");
    write(&lock_path, "version = 1\n\n[[package]]\nname = \"grew\"\nsource = \"path\"\npath = \"../grew\"\nreach = []\n");
    let store = Store::at(root.join("store")).expect("a store");
    let resolution = resolve(&root.join("app").join("khora.toml"), &store, false).expect("a resolution");

    settle(&resolution, Approval::Build { locked: false }).expect_err("`grew` grew");
    let lock = khora_pkg::Lockfile::read(&lock_path).expect("the lockfile");
    assert_eq!(lock.get("grew").and_then(|p| p.reach.clone()), Some(Vec::new()), "not approved");
    assert_eq!(lock.get("added").and_then(|p| p.reach.clone()), Some(vec!["capability Clock".to_string()]));
}

/// `--locked` writes nothing: a missing record stays missing and is
/// reported, and growth is still refused.
#[test]
fn locked_records_nothing_and_still_refuses_growth() {
    let tmp = tempfile::tempdir().expect("a temporary directory");
    let root = tmp.path();
    package(root, "dep", &[], &[("lib.kh", "module dep::lib;\n\nimport std::env::{Env};\n")]);
    package(root, "app", &["dep"], &[("main.kh", "module app::main;\n")]);
    let lock_path = root.join("app").join("khora.lock");
    write(&lock_path, "version = 1\n\n[[package]]\nname = \"dep\"\nsource = \"path\"\npath = \"../dep\"\n");
    let store = Store::at(root.join("store")).expect("a store");
    let resolution = || resolve(&root.join("app").join("khora.toml"), &store, true).expect("a resolution");

    let before = std::fs::read_to_string(&lock_path).expect("the lockfile");
    let settled = settle(&resolution(), Approval::Build { locked: true }).expect("not refused");
    assert_eq!(settled.unrecorded, ["dep"]);
    assert_eq!(before, std::fs::read_to_string(&lock_path).expect("the lockfile"), "nothing written");

    write(&lock_path, "version = 1\n\n[[package]]\nname = \"dep\"\nsource = \"path\"\npath = \"../dep\"\nreach = []\n");
    let error = settle(&resolution(), Approval::Build { locked: true }).expect_err("grew");
    assert!(format!("{error:#}").contains("capability Env"), "{error:#}");
}

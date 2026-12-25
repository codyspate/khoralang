//! What a manifest, a lockfile or an install may name as a source.
//!
//! Everything here is a value somebody else wrote: a dependency's manifest is
//! read, and its own dependencies fetched, before anybody has looked at it.
//! A value that would run something does no more than create a marker file in
//! the test's temporary directory, and the test asserts the file is absent.

use std::path::{Path, PathBuf};
use std::process::Command;

use khora_pkg::{resolve, Asked, Store};
// Only the tests that make symbolic links use these.
#[cfg(unix)]
use khora_pkg::{compilation, resolve_cached, SourceMode};

fn write(path: &Path, text: &str) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).expect("a parent directory");
    }
    std::fs::write(path, text).expect("writing a file");
}

fn git(args: &[&str], cwd: &Path) -> String {
    let out = Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
        .args(args)
        .current_dir(cwd)
        .output()
        .expect("git on the path");
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

/// Commits everything under `at` and tags it `v1.0.0`; the URL to reach it by.
fn commit(at: &Path) -> String {
    git(&["init", "--quiet", "-b", "main"], at);
    git(&["add", "-A"], at);
    git(&["commit", "--quiet", "-m", "first"], at);
    git(&["tag", "v1.0.0"], at);
    format!("file:///{}", at.display().to_string().replace('\\', "/"))
}

/// A package's files at `at`, offered, with `dependencies`.
fn package(at: &Path, name: &str, dependencies: &str) {
    write(
        &at.join("khora.toml"),
        &format!("[package]\nname = \"{name}\"\nversion = \"1.0.0\"\npublish = true\n\n[dependencies]\n{dependencies}"),
    );
    write(&at.join("src/lib.kh"), &format!("module {name};\n"));
}

struct World {
    tmp: tempfile::TempDir,
    app: PathBuf,
    store: Store,
}

fn world() -> World {
    let tmp = tempfile::tempdir().expect("a temporary directory");
    let app = tmp.path().join("app");
    let store = Store::at(tmp.path().join("khora-home/store")).expect("a store");
    World { tmp, app, store }
}

impl World {
    fn at(&self, name: &str) -> PathBuf {
        self.tmp.path().join(name)
    }
    fn marker(&self) -> PathBuf {
        self.at("ran")
    }
    /// An option git would take for the program to run on the other side.
    fn option(&self) -> String {
        // Forward slashes, since it is written into TOML strings.
        format!("--upload-pack=touch {};", self.marker().display().to_string().replace('\\', "/"))
    }
    fn app(&self, dependencies: &str) {
        package(&self.app, "app", dependencies);
    }
    fn resolve(&self) -> anyhow::Result<khora_pkg::Resolution> {
        resolve(&self.app.join("khora.toml"), &self.store, false)
    }
    /// The refusal, having checked that nothing ran on the way to it.
    fn refused(&self) -> String {
        let said = match self.resolve() {
            Ok(resolution) => panic!("resolved to {:?}", resolution.directories()),
            Err(why) => format!("{why:#}"),
        };
        assert!(!self.marker().exists(), "a source ran a command:\n{said}");
        said
    }
}

/// The root's own manifest, for each way a git dependency is pinned.
#[test]
fn a_git_value_that_is_an_option_is_refused_and_nothing_runs() {
    for pin in ["rev = \"main\"", "tag = \"v1\"", "version = \"1\""] {
        let w = world();
        w.app(&format!("dep = {{ git = \"{}\", {pin} }}\n", w.option()));
        let said = w.refused();
        assert!(said.contains(&w.app.join("khora.toml").display().to_string()), "the manifest: {said}");
        assert!(said.contains("dependencies.dep.git"), "and the key: {said}");
    }
}

/// **The one that matters**: a manifest nobody here wrote or has read. The
/// refusal names the dependency's manifest, not the root's.
#[test]
fn a_dependencys_manifest_is_held_to_the_same_rule() {
    for pin in ["rev = \"main\"", "version = \"1\""] {
        let w = world();
        package(&w.at("middle"), "middle", &format!("inner = {{ git = \"{}\", {pin} }}\n", w.option()));
        let middle = commit(&w.at("middle"));
        w.app(&format!("middle = {{ git = \"{middle}\", {pin} }}\n"));
        let said = w.refused();
        assert!(said.contains("dependencies.inner.git"), "{said}");
        assert!(said.contains(&w.store.root().display().to_string()), "the fetched manifest: {said}");
    }
}

/// `rev`, `tag` and `subdir` are values on the same command lines and in the
/// same paths.
#[test]
fn a_rev_tag_or_subdir_that_is_an_option_names_its_key() {
    let w = world();
    package(&w.at("dep"), "dep", "");
    let url = commit(&w.at("dep"));
    let option = w.option();
    for (key, entry) in [
        ("rev", format!("rev = \"{option}\"")),
        ("tag", format!("tag = \"{option}\"")),
        ("subdir", "rev = \"main\", subdir = \"-x\"".to_string()),
        ("subdir", "rev = \"main\", subdir = \"../../..\"".to_string()),
        ("subdir", "rev = \"main\", subdir = \"/etc\"".to_string()),
    ] {
        w.app(&format!("dep = {{ git = \"{url}\", {entry} }}\n"));
        let said = w.refused();
        assert!(said.contains(&format!("dependencies.dep.{key}`")), "{entry}: {said}");
    }
}

/// A lockfile's commit goes to `git fetch` without being looked up, so it is
/// the one place a `rev` reached a command that takes options after its
/// arguments.
#[test]
fn a_locked_commit_that_is_an_option_is_refused_and_nothing_runs() {
    let w = world();
    package(&w.at("dep"), "dep", "");
    let url = commit(&w.at("dep"));
    w.app(&format!("dep = {{ git = \"{url}\", rev = \"main\" }}\n"));
    write(
        &w.app.join("khora.lock"),
        &format!(
            "version = 2\n\n[[package]]\nname = \"dep\"\nsource = \"git\"\nurl = \"{url}\"\nrev = \"main\"\n\
             revision = \"{}\"\n",
            w.option()
        ),
    );
    let said = w.refused();
    assert!(said.contains("khora.lock"), "the file: {said}");
    assert!(said.contains("`dep`") && said.contains("revision"), "the package and the key: {said}");
}

/// `khora update <name>` takes the address of a dependency of a dependency
/// from the lockfile alone, with no manifest beside it to have been checked.
#[test]
fn a_locked_address_that_is_an_option_is_refused_by_update() {
    let w = world();
    w.app("");
    write(
        &w.app.join("khora.lock"),
        &format!(
            "version = 2\n\n[[package]]\nname = \"deep\"\nversion = \"1.0.0\"\nsource = \"git\"\nurl = \"{}\"\n",
            w.option()
        ),
    );
    let why = khora_pkg::update(&w.app.join("khora.toml"), &w.store, &["deep".to_string()]).expect_err("refused");
    let said = format!("{why:#}");
    assert!(!w.marker().exists(), "a lockfile ran a command:\n{said}");
    assert!(said.contains("khora.lock") && said.contains("`deep`") && said.contains("url"), "{said}");
}

/// What `khora install` was given is checked before anything is fetched, and
/// the manifest is left alone.
#[test]
fn an_install_argument_that_is_an_option_is_refused_and_nothing_runs() {
    let w = world();
    package(&w.at("dep"), "dep", "");
    let url = commit(&w.at("dep"));
    w.app("");
    let manifest = w.app.join("khora.toml");
    let before = std::fs::read_to_string(&manifest).expect("reading");
    let option = w.option();
    for (address, asked, subdir, named) in [
        (option.as_str(), Asked::NewestRelease, None, "address"),
        (option.as_str(), Asked::Rev("main"), None, "address"),
        (url.as_str(), Asked::Rev(option.as_str()), None, "--rev"),
        (url.as_str(), Asked::Rev("main"), Some("../../.."), "--subdir"),
    ] {
        let said = match khora_pkg::install(&manifest, address, asked, subdir, None, &w.store) {
            Ok(done) => panic!("installed {}", done.name),
            Err(why) => format!("{why:#}"),
        };
        assert!(!w.marker().exists(), "an argument ran a command:\n{said}");
        assert!(said.contains(named), "which argument: {said}");
    }
    assert_eq!(std::fs::read_to_string(&manifest).expect("reading"), before, "nothing written");
}

/// A refusal is printed to a terminal, and the value refused was written by
/// whoever wrote the manifest.
#[test]
fn a_refusal_escapes_the_control_characters_in_what_it_quotes() {
    for entry in [
        "dep = { git = \"https://example.com/\\u001b[2Jx\", rev = \"main\" }\n",
        "dep = { git = \"https://example.com/x\", rev = \"\\u001b[2J\" }\n",
        "\"d\\u001b[2J\" = { git = \"https://example.com/x\", rev = \"main\" }\n",
        "dep = { git = \"https://example.com/\\u202ex\", rev = \"main\" }\n",
    ] {
        let w = world();
        w.app(entry);
        let said = w.refused();
        assert!(said.contains("\\u{1b}[2J") || said.contains("\\u{202e}"), "escaped, not dropped: {said:?}");
        assert!(!said.contains(['\u{1b}', '\u{202e}']), "{said:?}");
    }
}

/// The forms people use, each resolved for real.
#[test]
fn a_local_repository_by_path_or_file_url_still_resolves() {
    let w = world();
    package(&w.at("dep with space"), "dep", "");
    let url = commit(&w.at("dep with space"));
    let path = w.at("dep with space").display().to_string().replace('\\', "/");
    for address in [url, path] {
        for pin in ["rev = \"main\"", "version = \"1\""] {
            w.app(&format!("dep = {{ git = \"{address}\", {pin} }}\n"));
            w.resolve().unwrap_or_else(|why| panic!("{address}, {pin}: {why:#}"));
        }
    }
}

/// **A directory in the repository can be a link to one that is not.** The
/// spelling of `subdir` is innocent; where it lands is not. `target` is the
/// name of a link nothing else would follow.
#[cfg(unix)]
#[test]
fn a_subdir_that_is_a_link_out_of_the_checkout_is_refused() {
    for link in ["dep", "target"] {
        let w = world();
        package(&w.at("private"), "dep", "");
        write(&w.at("repo/README.md"), "a repository\n");
        std::os::unix::fs::symlink(w.at("private"), w.at("repo").join(link)).expect("a link");
        let url = commit(&w.at("repo"));
        git(&["tag", &format!("{link}/v1.0.0")], &w.at("repo"));
        for pin in ["rev = \"main\"", "version = \"1\""] {
            w.app(&format!("dep = {{ git = \"{url}\", {pin}, subdir = \"{link}\" }}\n"));
            // Twice: the second finds the checkout in the store.
            for _ in 0..2 {
                let said = w.refused();
                assert!(said.contains(&format!("`{link}`")) && said.contains("outside"), "{said}");
            }
        }
        let manifest = w.app.join("khora.toml");
        let why = khora_pkg::install(&manifest, &url, Asked::Rev("main"), Some(link), None, &w.store);
        let said = why.map(|done| done.name).expect_err("refused by install too");
        assert!(format!("{said:#}").contains("outside"), "{said:#}");
    }
}

/// A link that stays inside is somebody's layout, and works.
#[cfg(unix)]
#[test]
fn a_subdir_that_is_a_link_inside_the_checkout_resolves() {
    let w = world();
    package(&w.at("repo/packages/dep"), "dep", "");
    std::os::unix::fs::symlink("packages/dep", w.at("repo/current")).expect("a link");
    let url = commit(&w.at("repo"));
    w.app(&format!("dep = {{ git = \"{url}\", rev = \"main\", subdir = \"current\" }}\n"));
    w.resolve().expect("resolves");
}

/// **A fetched package does not get to name this machine's directories.** A
/// `path` skips `publish`, the content hash and the pin, because it is
/// "your own working copy" -- which is only true in a manifest that is yours.
#[test]
fn a_git_dependencys_path_cannot_leave_its_repository() {
    let w = world();
    package(&w.at("private"), "private", "");
    let absolute = w.at("private").display().to_string().replace('\\', "/");
    // From `<store>/<hash>` back to the directory holding the store.
    for path in [absolute.as_str(), "../../../private", "../../../not-there"] {
        for pin in ["rev = \"main\"", "version = \"1\""] {
            let w2 = world();
            package(&w2.at("private"), "private", "");
            package(&w2.at("middle"), "middle", &format!("private = {{ path = \"{path}\" }}\n"));
            let url = commit(&w2.at("middle"));
            w2.app(&format!("middle = {{ git = \"{url}\", {pin} }}\n"));
            let said = w2.refused();
            assert!(said.contains("dependencies.private.path"), "{path}, {pin}: {said}");
            assert!(said.contains(&w2.store.root().display().to_string()), "whose manifest: {said}");
            assert!(said.contains("outside"), "{path}, {pin}: {said}");
        }
    }
}

/// The same, one step further on: the package reached by a path inside the
/// repository is still the repository's, and by a link as well as by name.
#[cfg(unix)]
#[test]
fn a_path_reached_through_a_git_dependency_is_still_held_to_its_repository() {
    let w = world();
    package(&w.at("private"), "private", "");
    package(&w.at("repo"), "outer", "sibling = { path = \"sibling\" }\n");
    package(&w.at("repo/sibling"), "sibling", "private = { path = \"target\" }\n");
    // `target`, because a link by another name is refused before this is asked.
    std::os::unix::fs::symlink(w.at("private"), w.at("repo/sibling/target")).expect("a link");
    let url = commit(&w.at("repo"));
    w.app(&format!("outer = {{ git = \"{url}\", rev = \"main\" }}\n"));
    let said = w.refused();
    assert!(said.contains("dependencies.private.path") && said.contains("outside"), "{said}");
}

/// Two packages of one repository, the ordinary monorepo, keep working; and
/// so does any path at all from a manifest that is the user's own.
#[test]
fn a_path_inside_the_repository_or_from_the_users_own_manifest_resolves() {
    let w = world();
    package(&w.at("mono/packages/a"), "a", "b = { path = \"../b\" }\n");
    package(&w.at("mono/packages/b"), "b", "");
    let url = commit(&w.at("mono"));
    package(&w.at("own"), "own", "other = { path = \"../other\" }\n");
    package(&w.at("other"), "other", "");
    w.app(&format!(
        "a = {{ git = \"{url}\", rev = \"main\", subdir = \"packages/a\" }}\nown = {{ path = \"../own\" }}\n"
    ));
    let resolution = w.resolve().expect("resolves");
    let mut names: Vec<&str> = resolution.packages.iter().map(|p| p.name.as_str()).collect();
    names.sort_unstable();
    assert_eq!(names, ["a", "b", "other", "own"]);
}

#[cfg(unix)]
use std::os::unix::fs::symlink;

/// A package `dep` in `repo`, and `private` beside it, which no package names:
/// a directory with a module of its own and a manifest that offers it.
#[cfg(unix)]
fn beside_a_private_directory() -> World {
    let w = world();
    package(&w.at("repo"), "dep", "");
    package(&w.at("private"), "dep", "");
    write(&w.at("private/secret.kh"), "module dep::secret;\n");
    w
}

/// **Nothing a build reads out of a fetched package is outside what was
/// fetched**: a directory of sources, one source, the manifest, and a
/// directory only the content hash walks. The refusal names the link, and a
/// fetch refused leaves nothing half-made in the store.
#[cfg(unix)]
#[test]
fn a_link_out_of_a_fetched_package_is_refused_wherever_a_build_would_follow_it() {
    for (link, to) in [
        ("src/more", "private"),
        ("src/secret.kh", "private/secret.kh"),
        ("khora.toml", "private/khora.toml"),
        ("assets", "private"),
        // Not `target`: the walks skip that name in that case only.
        ("src/Target", "private"),
        ("src/gone.kh", "nothing-here.kh"),
    ] {
        for pin in ["rev = \"main\"", "version = \"1\""] {
            let w = beside_a_private_directory();
            let at = w.at("repo").join(link);
            let _ = std::fs::remove_file(&at);
            symlink(w.at(to), &at).expect("a link");
            let url = commit(&w.at("repo"));
            w.app(&format!("dep = {{ git = \"{url}\", {pin} }}\n"));
            for _ in 0..2 {
                let said = w.refused();
                assert!(said.contains("`dep`") && said.contains(&format!("`{link}`")), "{link}, {pin}: {said}");
            }
            let why = khora_pkg::install(&w.app.join("khora.toml"), &url, Asked::Rev("main"), None, None, &w.store);
            let said = format!("{:#}", why.map(|done| done.name).expect_err("refused by install too"));
            assert!(said.contains(&format!("`{link}`")), "{link}: {said}");
            let left = std::fs::read_dir(w.store.root()).expect("the store").count();
            assert_eq!(left, 0, "{link}, {pin}: something was left in the store");
        }
    }
}

/// The store keeps what it was given before anything asked about links, and
/// a lockfile leads straight to it.
#[cfg(unix)]
#[test]
fn a_link_in_a_package_already_in_the_store_is_refused() {
    for pin in ["rev = \"main\"", "version = \"1\""] {
        let w = beside_a_private_directory();
        let url = commit(&w.at("repo"));
        w.app(&format!("dep = {{ git = \"{url}\", {pin} }}\n"));
        let stored = w.resolve().expect("resolves").directories()[0].clone();
        symlink(w.at("private"), stored.join("src/more")).expect("a link");
        let said = w.refused();
        assert!(said.contains("`dep`") && said.contains("`src/more`") && said.contains("outside"), "{said}");
        let cached = resolve_cached(&w.app.join("khora.toml"), &w.store).map(|r| r.directories());
        let said = format!("{:#}", cached.expect_err("the editor's read refuses it too"));
        assert!(said.contains("`src/more`"), "{said}");
    }
}

/// Every walk follows links, so one leading back to where it is would be
/// walked until the system gives up, and two of them until nobody waits.
#[cfg(unix)]
#[test]
fn a_link_cycle_in_a_fetched_package_is_refused() {
    let w = beside_a_private_directory();
    symlink("..", w.at("repo/src/again")).expect("a link");
    let url = commit(&w.at("repo"));
    w.app(&format!("dep = {{ git = \"{url}\", rev = \"main\" }}\n"));
    let said = w.refused();
    assert!(said.contains("`dep`") && said.contains("`src/again`"), "{said}");
}

/// Links inside the checkout are somebody's layout: what they lead to is
/// compiled, a directory by two names included. So is a link no build reads,
/// wherever it leads.
#[cfg(unix)]
#[test]
fn links_that_stay_inside_a_fetched_package_are_followed() {
    let w = beside_a_private_directory();
    write(&w.at("repo/shared/extra.kh"), "module dep::extra;\n");
    write(&w.at("repo/one.txt"), "module dep::one;\n");
    symlink("../shared", w.at("repo/src/shared")).expect("a link");
    symlink("../one.txt", w.at("repo/src/one.kh")).expect("a link");
    symlink(w.at("private/secret.kh"), w.at("repo/LICENSE")).expect("a link");
    symlink("nowhere", w.at("repo/README")).expect("a link");
    let url = commit(&w.at("repo"));
    w.app(&format!("dep = {{ git = \"{url}\", rev = \"main\" }}\n"));
    let built = compilation(&w.app.join("khora.toml"), &w.store, SourceMode::Build { locked: false }).expect("builds");
    for file in ["src/shared/extra.kh", "src/one.kh", "src/lib.kh"] {
        assert!(built.files.iter().any(|f| f.ends_with(file)), "{file}: {:?}", built.files);
    }
}

/// A package the user's own manifest names by `path` is their directory, and
/// no link in it is refused. One to a file is compiled wherever it leads. One
/// to a directory outside the package is passed over, as it is when the
/// package itself is checked: a link to `/` is not the package's source.
#[cfg(unix)]
#[test]
fn links_in_the_users_own_path_package_are_not_refused() {
    let w = beside_a_private_directory();
    symlink(w.at("private"), w.at("repo/src/more")).expect("a link");
    symlink(w.at("private/secret.kh"), w.at("repo/src/chosen.kh")).expect("a link");
    std::fs::remove_file(w.at("private/khora.toml")).expect("only sources there");
    w.app("dep = { path = \"../repo\" }\n");
    let built = compilation(&w.app.join("khora.toml"), &w.store, SourceMode::Build { locked: false }).expect("builds");
    assert!(built.files.iter().any(|f| f.ends_with("src/chosen.kh")), "{:?}", built.files);
    assert!(!built.files.iter().any(|f| f.ends_with("src/more/secret.kh")), "{:?}", built.files);
}

/// **A checksum is the name of a directory in the store**, so one that is a
/// path is a directory of the lockfile's choosing, taken as fetched.
#[test]
fn a_locked_checksum_that_is_not_one_is_refused() {
    let w = world();
    package(&w.at("dep"), "dep", "");
    package(&w.at("private"), "dep", "");
    let url = commit(&w.at("dep"));
    w.app(&format!("dep = {{ git = \"{url}\", version = \"1\" }}\n"));
    w.resolve().expect("resolves");
    let lock = w.app.join("khora.lock");
    let good = std::fs::read_to_string(&lock).expect("reading");
    let start = good.find("checksum = \"").expect("a checksum") + "checksum = \"".len();
    let sum = &good[start..start + 64];
    let upper = format!("A{}", &sum[1..]);
    for bad in ["../../private", "", &sum[..63], &upper, &format!("{sum}0")] {
        write(&lock, &good.replace(sum, bad));
        let said = w.refused();
        assert!(said.contains("khora.lock") && said.contains("`dep`"), "{bad}: {said}");
        assert!(said.contains("`checksum = "), "{bad}: {said}");
    }
    write(&lock, &good);
    w.resolve().expect("the one Khora wrote still reads");
}

/// What `khora install` writes is what it was given, quotes and backslashes
/// included, and the manifest still parses.
#[cfg(unix)]
#[test]
fn install_writes_what_it_was_given_as_toml_strings() {
    let w = world();
    let repo = w.at("odd\"na\\me");
    package(&repo.join("in\"ner"), "dep", "");
    commit(&repo);
    git(&["tag", "v\"1"], &repo);
    w.app("");
    let manifest = w.app.join("khora.toml");
    let address = repo.display().to_string();
    khora_pkg::install(&manifest, &address, Asked::Rev("v\"1"), Some("in\"ner"), None, &w.store)
        .unwrap_or_else(|why| panic!("{why:#}"));
    let parsed = khora_manifest::Manifest::load(&manifest).unwrap_or_else(|why| panic!("{why}"));
    let dep = &parsed.manifest.dependencies["dep"];
    assert_eq!(dep.git.as_deref(), Some(address.as_str()));
    assert_eq!(dep.rev.as_deref(), Some("v\"1"));
    assert_eq!(dep.subdir.as_deref(), Some("in\"ner"));
    w.resolve().expect("and it resolves");
}

//! The package index from the command line: `khora install <name>` writing
//! exactly what `khora install <url>` writes, `khora search` ranking and
//! working offline, and the refusals in between.
//!
//! The index is a local git repository named by `KHORA_INDEX`, and the
//! packages are local repositories with version tags, reached over
//! `file://`, so moving a directory away is the network going down.

use std::path::{Path, PathBuf};
use std::process::Command;

fn write(path: &Path, text: &str) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).expect("a parent directory");
    }
    std::fs::write(path, text).expect("writing");
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).expect("reading")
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

fn url_of(at: &Path) -> String {
    format!("file:///{}", at.display().to_string().replace('\\', "/"))
}

/// Runs `khora <args>` in `dir` with `home` and the index at `index`,
/// answering whether it succeeded and what it said.
fn khora(dir: &Path, home: &Path, index: &Path, args: &[&str]) -> (bool, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_khora"))
        .args(args)
        .current_dir(dir)
        .env("KHORA_HOME", home)
        .env("KHORA_INDEX", index)
        .env_remove("KHORA_LOCKED")
        .env_remove("KHORA_OFFLINE")
        .output()
        .expect("running khora");
    let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    (out.status.success(), text)
}

/// A monorepo at `at` holding package `name` under `packages/<name>`, at
/// each of `versions`, each tagged `packages/<name>/v<version>`.
fn monorepo(at: &Path, name: &str, versions: &[&str]) {
    std::fs::create_dir_all(at).expect("a directory");
    git(&["init", "--quiet", "-b", "main"], at);
    write(&at.join("README.md"), "a monorepo\n");
    for version in versions {
        let package = at.join("packages").join(name);
        write(
            &package.join("khora.toml"),
            &format!("[package]\nname = \"{name}\"\nversion = \"{version}\"\npublish = true\n"),
        );
        write(
            &package.join("src/lib.kh"),
            &format!("module {name}::lib;\n\npub fn release() -> String {{ \"{version}\" }}\n"),
        );
        git(&["add", "-A"], at);
        git(&["commit", "--quiet", "-m", version], at);
        git(&["tag", &format!("packages/{name}/v{version}")], at);
    }
}

/// An index repository at `at` with one entry per `(file name, text)`.
fn index_repo(at: &Path, entries: &[(&str, String)]) {
    std::fs::create_dir_all(at).expect("a directory");
    git(&["init", "--quiet", "-b", "main"], at);
    write(&at.join("POLICY.md"), "policy\n");
    for (file, text) in entries {
        write(&at.join("packages").join(format!("{file}.toml")), text);
    }
    git(&["add", "-A"], at);
    git(&["commit", "--quiet", "-m", "entries"], at);
}

fn entry(name: &str, git: &str, subdir: Option<&str>, description: &str, keywords: &[&str]) -> String {
    let subdir = subdir.map(|s| format!("subdir = \"{s}\"\n")).unwrap_or_default();
    let keywords: Vec<String> = keywords.iter().map(|k| format!("\"{k}\"")).collect();
    format!(
        "name = \"{name}\"\ngit = \"{git}\"\n{subdir}description = \"{description}\"\nlicense = \"MIT\"\n\
         keywords = [{}]\nowners = [\"someone\"]\n",
        keywords.join(", ")
    )
}

/// An application at `at`, pinned to the binary under test, with no
/// dependencies yet.
fn app(at: &Path) -> PathBuf {
    write(
        &at.join("khora.toml"),
        &format!(
            "[package]\nname = \"app\"\nversion = \"0.1.0\"\n\n[toolchain]\nversion = \"{}\"\n",
            khora_toolchain::RUNNING
        ),
    );
    write(&at.join("src/lib.kh"), "module app::lib;\n\npub fn answer() -> Int { 42 }\n");
    at.to_path_buf()
}

/// **The whole point of `install <name>`**: the manifest and the lockfile it
/// produces are byte-for-byte what `install <url> --subdir` produces for the
/// same package, so nothing a build reads names the index. Then the same
/// install works offline from the copies a first run kept.
#[test]
fn install_by_name_writes_what_install_by_url_writes() {
    let tmp = tempfile::tempdir().expect("a temporary directory");
    let mono = tmp.path().join("mono");
    monorepo(&mono, "colors", &["1.0.0", "1.1.0"]);
    let url = url_of(&mono);
    let index = tmp.path().join("index");
    index_repo(&index, &[("colors", entry("colors", &url, Some("packages/colors"), "terminal colors", &[]))]);

    let by_url = app(&tmp.path().join("by-url"));
    let (ok, output) =
        khora(&by_url, &tmp.path().join("home-url"), &index, &["install", &url, "--subdir", "packages/colors"]);
    assert!(ok, "{output}");

    let home = tmp.path().join("home-name");
    let by_name = app(&tmp.path().join("by-name"));
    let (ok, output) = khora(&by_name, &home, &index, &["install", "colors"]);
    assert!(ok, "{output}");

    let manifest = read(&by_url.join("khora.toml"));
    assert!(
        manifest.contains(&format!("colors = {{ git = \"{url}\", version = \"1.1.0\", subdir = \"packages/colors\" }}")),
        "{manifest}"
    );
    assert_eq!(read(&by_name.join("khora.toml")), manifest, "the same manifest");
    assert_eq!(read(&by_name.join("khora.lock")), read(&by_url.join("khora.lock")), "and the same lockfile");
    let lock = read(&by_name.join("khora.lock"));
    assert!(!lock.contains(&index.display().to_string()), "nothing a build reads names the index:\n{lock}");

    // The index and the package's repository both gone: the copies the
    // first run kept are enough for an offline install of the same name.
    std::fs::rename(&index, tmp.path().join("index-gone")).expect("the index goes away");
    std::fs::rename(&mono, tmp.path().join("mono-gone")).expect("and so does the package");
    let offline = app(&tmp.path().join("offline"));
    let (ok, output) = khora(&offline, &home, &index, &["--offline", "install", "colors"]);
    assert!(ok, "{output}");
    assert_eq!(read(&offline.join("khora.toml")), manifest, "offline, the same manifest");
}

/// A name the index does not have is refused with the names it nearly
/// matches, and nothing is written; so is an entry whose package calls
/// itself something else, and `--subdir` beside a name.
#[test]
fn install_by_name_refuses_what_the_index_cannot_vouch_for() {
    let tmp = tempfile::tempdir().expect("a temporary directory");
    let mono = tmp.path().join("mono");
    monorepo(&mono, "colors", &["1.0.0"]);
    let url = url_of(&mono);
    let index = tmp.path().join("index");
    index_repo(
        &index,
        &[
            ("colors", entry("colors", &url, Some("packages/colors"), "terminal colors", &[])),
            ("paint", entry("paint", &url, Some("packages/colors"), "the wrong package", &[])),
        ],
    );
    let home = tmp.path().join("home");
    let app = app(&tmp.path().join("app"));
    let before = read(&app.join("khora.toml"));

    let (ok, output) = khora(&app, &home, &index, &["install", "colorz"]);
    assert!(!ok, "{output}");
    assert!(output.contains("no package called `colorz`"), "{output}");
    assert!(output.contains("colors"), "the near miss is named:\n{output}");

    let (ok, output) = khora(&app, &home, &index, &["install", "paint"]);
    assert!(!ok, "{output}");
    assert!(output.contains("calls itself `colors`"), "{output}");

    let (ok, output) = khora(&app, &home, &index, &["install", "colors", "--subdir", "elsewhere"]);
    assert!(!ok, "{output}");
    assert!(output.contains("--subdir"), "{output}");

    assert_eq!(read(&app.join("khora.toml")), before, "nothing written");
}

/// `khora search` puts a name match before a keyword match before a
/// description match, prints the line to install each, and answers offline
/// from the copy a first search kept, saying how old it is.
#[test]
fn search_ranks_the_name_first_and_works_offline() {
    let tmp = tempfile::tempdir().expect("a temporary directory");
    let index = tmp.path().join("index");
    let url = "https://example.com/unused";
    index_repo(
        &index,
        &[
            ("aaa_mixer", entry("aaa_mixer", url, None, "mixes colors for a palette", &[])),
            ("tints", entry("tints", url, None, "shades", &["colors"])),
            ("colors", entry("colors", url, None, "terminal output", &[])),
            ("network", entry("network", url, None, "sockets", &[])),
        ],
    );
    let home = tmp.path().join("home");
    let here = tmp.path();

    let (ok, output) = khora(here, &home, &index, &["search", "colors"]);
    assert!(ok, "{output}");
    let at = |name: &str| output.find(&format!("{name}  ")).unwrap_or_else(|| panic!("{name} in:\n{output}"));
    assert!(at("colors") < at("tints") && at("tints") < at("aaa_mixer"), "{output}");
    assert!(!output.contains("network"), "{output}");
    assert!(output.contains("khora install colors"), "{output}");

    std::fs::rename(&index, tmp.path().join("index-gone")).expect("the index goes away");
    let (ok, output) = khora(here, &home, &index, &["--offline", "search", "colors"]);
    assert!(ok, "{output}");
    assert!(output.contains("colors  terminal output"), "{output}");
    assert!(output.contains("fetched just now"), "offline says how old the copy is:\n{output}");

    // Asked to refresh with the index unreachable: the copy, with a note.
    let (ok, output) = khora(here, &home, &index, &["search", "colors", "--refresh"]);
    assert!(ok, "{output}");
    assert!(output.contains("could not fetch the package index"), "{output}");
    assert!(output.contains("colors  terminal output"), "{output}");

    // Offline with no copy at all is refused, saying what would fix it.
    let (ok, output) = khora(here, &tmp.path().join("empty-home"), &index, &["--offline", "search", "colors"]);
    assert!(!ok, "{output}");
    assert!(output.contains("has not been fetched on this machine"), "{output}");
}

/// **An entry is data, and the index is not trusted with a command line.**
/// `git = "--upload-pack=..."` reached `git ls-remote` as an option, and git
/// ran it: `install <name>` and `search --versions` executed whatever an
/// index entry said. A `subdir` that climbs out of the repository, or is
/// absolute, would make the package a directory of this machine's. Such an
/// entry is skipped with a note, as an unreadable one is, and nothing runs.
#[test]
fn an_entry_that_is_not_an_address_is_skipped_and_nothing_runs() {
    let tmp = tempfile::tempdir().expect("a temporary directory");
    let marker = tmp.path().join("ran");
    let index = tmp.path().join("index");
    let option = format!("--upload-pack=touch {};", marker.display());
    index_repo(
        &index,
        &[
            ("option", entry("option", &option, None, "an option, not an address", &[])),
            ("climbs", entry("climbs", "https://example.com/x", Some("../../elsewhere"), "outside", &[])),
            ("rooted", entry("rooted", "https://example.com/x", Some("/etc"), "absolute", &[])),
        ],
    );
    let home = tmp.path().join("home");
    let app = app(&tmp.path().join("app"));
    let before = read(&app.join("khora.toml"));

    let (ok, output) = khora(&app, &home, &index, &["install", "option"]);
    assert!(!ok, "{output}");
    assert!(output.contains("skipped option.toml"), "{output}");
    let (ok, output) = khora(&app, &home, &index, &["search", "an", "--versions"]);
    assert!(ok, "{output}");
    assert!(!marker.exists(), "an index entry ran a command:\n{output}");

    for name in ["climbs", "rooted"] {
        let (ok, output) = khora(&app, &home, &index, &["install", name]);
        assert!(!ok, "{output}");
        assert!(output.contains(&format!("skipped {name}.toml")) && output.contains("`subdir = "), "{output}");
    }
    assert_eq!(read(&app.join("khora.toml")), before, "nothing written");
}

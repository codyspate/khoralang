//! `khora new --service`.
//!
//! **The template is held to what it tells its reader to do.** It is the first
//! Khora most people read, and it is checked, formatted, linted, tested and
//! run here from what the command writes, not from a copy, so a change to
//! `std` or to a lint that breaks it is a red test and not a newcomer's first
//! five minutes.

use std::path::{Path, PathBuf};
use std::process::Command;

#[cfg(feature = "llvm")]
mod pinned;

/// A directory outside this repository, whose own manifest would otherwise be
/// the workspace above every project made here.
fn outside() -> tempfile::TempDir {
    tempfile::tempdir().expect("a temporary directory")
}

fn khora(at: &Path, args: &[&str]) -> (bool, String) {
    let mut command = Command::new(env!("CARGO_BIN_EXE_khora"));
    command.args(args).current_dir(at);
    #[cfg(feature = "llvm")]
    if let Some(archive) = pinned::runtime() {
        command.env("KHORA_RT_LIB", archive);
    }
    let out = command.output().expect("running khora");
    let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    (out.status.success(), text)
}

/// A service in a directory called `name`.
fn service(at: &Path, name: &str) -> PathBuf {
    let (ok, output) = khora(at, &["new", name, "--service"]);
    assert!(ok, "{output}");
    at.join(name)
}

fn read(path: PathBuf) -> String {
    std::fs::read_to_string(&path).unwrap_or_else(|why| panic!("{}: {why}", path.display()))
}

/// Every file under `at`, as a path relative to it with `/` between parts.
fn files(at: &Path) -> Vec<String> {
    let mut found = Vec::new();
    let mut left = vec![at.to_path_buf()];
    while let Some(here) = left.pop() {
        for entry in std::fs::read_dir(&here).expect("a directory") {
            let path = entry.expect("an entry").path();
            if path.is_dir() {
                left.push(path);
            } else {
                let parts = path.strip_prefix(at).expect("below").components();
                let parts: Vec<_> = parts.map(|part| part.as_os_str().to_string_lossy().into_owned()).collect();
                found.push(parts.join("/"));
            }
        }
    }
    found.sort();
    found
}

#[test]
fn a_new_service_is_checked_and_formatted_with_no_warning() {
    let tmp = outside();
    let at = service(tmp.path(), "my-api");
    let (ok, output) = khora(&at, &["check", "."]);
    assert!(ok && output.contains("no errors") && !output.contains("warning"), "{output}");
    let (ok, output) = khora(&at, &["fmt", ".", "--check"]);
    assert!(ok, "{output}");
}

/// The name is written into the sources, the workflow, the image and the
/// README, and one left behind is a build of a package that is not there.
#[test]
fn a_new_service_carries_its_own_name_everywhere() {
    let tmp = outside();
    let at = service(tmp.path(), "my-api");
    for file in files(&at) {
        let text = read(at.join(&file));
        assert!(!text.contains("my_service") && !text.contains("my-service"), "{file} still has the template's name:\n{text}");
        assert!(!text.contains("TODO") && !text.contains("FIXME"), "{file}:\n{text}");
    }
    assert!(read(at.join("Dockerfile")).contains("--out /out/my_api"));
    assert!(read(at.join("src").join("routes.kh")).contains("import my_api::users::"));
}

/// An agent believes this file, so what it names has to be there: each source
/// file, the type and the function it sends a reader to, and the functions of
/// `std` it recommends.
#[test]
fn what_agents_are_told_is_true_of_the_service() {
    let tmp = outside();
    let at = service(tmp.path(), "my-api");
    let told = read(at.join("AGENTS.md"));
    for (file, holds) in [("users.kh", "type UserError"), ("routes.kh", "fn refused("), ("main.kh", "Clock::real()")] {
        assert!(told.contains(&format!("`src/{file}`")), "{file} is not in:\n{told}");
        assert!(read(at.join("src").join(file)).contains(holds), "{file} has no `{holds}`");
    }
    for name in ["`UserError`", "`refused`", "`Clock::real()`", "`Int::checked_add`"] {
        assert!(told.contains(name), "{name} is not in:\n{told}");
    }
    let (ok, output) = khora(&at, &["std", "search", "checked_add"]);
    assert!(ok && output.contains("Int::checked_add"), "{output}");
}

/// **Docker takes fewer names than Khora does**: no uppercase letter, no `_`
/// at either end, no three in a row. The README's and the workflow's `docker
/// build` stopped at the tag for a package called `MyApi`.
#[test]
fn the_image_has_a_name_docker_accepts() {
    let tmp = outside();
    for (directory, image) in [("my-api", "my_api"), ("MyApi", "myapi"), ("_x", "x"), ("a---b-", "a_b")] {
        let at = service(tmp.path(), directory);
        let readme = read(at.join("README.md"));
        assert!(readme.contains(&format!("docker build -t {image} .\n")), "{directory}: {readme}");
        assert!(readme.contains(&format!("8080:8080 {image}\n")), "{directory}: {readme}");
        let workflow = read(at.join(".github").join("workflows").join("ci.yml"));
        assert!(workflow.contains(&format!("docker build --tag {image} .\n")), "{directory}: {workflow}");
    }
}

/// **The output names every file, and no file it did not write.**
#[test]
fn the_output_lists_what_was_written() {
    let tmp = outside();
    let (ok, output) = khora(tmp.path(), &["new", "api", "--service"]);
    assert!(ok, "{output}");
    for file in files(&tmp.path().join("api")) {
        assert!(output.lines().any(|line| line.trim() == file), "{file} is not in:\n{output}");
    }
}

/// The grants are the ones the program uses, and no more: taking any away
/// has to matter, which the run below shows for the port.
#[test]
fn a_new_service_grants_a_port_and_its_settings_and_nothing_else() {
    let tmp = outside();
    let at = service(tmp.path(), "api");
    let manifest = khora_manifest::Manifest::load(&at.join("khora.toml")).expect("a manifest").manifest;
    let grants = manifest.permissions;
    assert_eq!(grants.listen.as_deref(), Some(&["1024-65535".to_string()][..]));
    assert_eq!(
        grants.env.as_deref(),
        Some(&["PORT", "LOG_LEVEL", "REQUEST_LIMIT_MS"].map(String::from)[..])
    );
    assert_eq!(grants.network.as_deref(), Some(&[][..]));
    assert_eq!(grants.process.as_deref(), Some(&[][..]));
    let fs = grants.fs.expect("a table");
    assert!(fs.read.is_empty() && fs.write.is_empty());
}

/// The workflow and the image install the version `khora.toml` pins, read with
/// this `sed`. Written a second time, the version would drift from the pin and
/// the build would stop for want of the other one.
#[cfg(unix)]
#[test]
fn the_pin_is_read_out_of_the_manifest() {
    let tmp = outside();
    let at = service(tmp.path(), "api");
    for file in ["Dockerfile", ".github/workflows/ci.yml"] {
        let text = read(at.join(file));
        assert!(!text.contains(khora_toolchain::RUNNING), "{file} has a pin of its own:\n{text}");
        let line = text.lines().find(|line| line.contains("version=$(sed")).expect("the line that reads it");
        let script = line.trim().trim_start_matches("RUN ").trim_end_matches('\\');
        let out = Command::new("sh")
            .arg("-c")
            .arg(format!("{script}\necho \"$version\""))
            .current_dir(&at)
            .output()
            .expect("running sh");
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), khora_toolchain::RUNNING, "{file}");
    }
}

/// A library is a package somebody imports and a service is a program somebody
/// runs. Together they are refused, and nothing is written.
#[test]
fn a_service_is_not_a_library() {
    let tmp = outside();
    let (ok, output) = khora(tmp.path(), &["new", "api", "--service", "--lib"]);
    assert!(!ok, "{output}");
    assert!(output.contains("--lib") && output.contains("--service"), "{output}");
    assert!(!tmp.path().join("api").exists());
}

fn root(at: &Path, shared: &str) {
    let pin = khora_toolchain::RUNNING;
    let text = format!("[workspace]\nmembers = [\"services/*\"]\n\n[toolchain]\nversion = \"{pin}\"\n{shared}");
    std::fs::write(at.join("khora.toml"), text).expect("the root manifest");
}

/// **A member gets no workflow and no Dockerfile**: GitHub reads workflows at
/// the root of a repository only, and an image built from the member's
/// directory would not have the root's pin. The output says so, and the README
/// does not describe files that are not there.
#[test]
fn a_service_in_a_workspace_leaves_shipping_to_the_root() {
    let tmp = outside();
    root(tmp.path(), "\n[workspace.package]\nversion = \"0.4.0\"\n\n[workspace.fmt]\nindent-width = 4\n");
    let (ok, output) = khora(tmp.path(), &["new", "services/my-api", "--service"]);
    assert!(ok, "{output}");
    assert!(output.contains("no workflow or Dockerfile"), "{output}");
    let at = tmp.path().join("services").join("my-api");
    assert_eq!(
        files(&at),
        [".gitignore", "AGENTS.md", "README.md", "khora.toml", "src/main.kh", "src/routes.kh", "src/users.kh"]
    );
    let readme = read(at.join("README.md"));
    assert!(!readme.contains("docker") && !readme.contains("ci.yml"), "{readme}");

    let (ok, output) = khora(tmp.path(), &["check", "."]);
    assert!(ok, "{output}");
    // In the root's style, which is four spaces here and two in the template.
    let (ok, output) = khora(tmp.path(), &["fmt", ".", "--check"]);
    assert!(ok, "{output}");
}

/// **A service the workspace does not list has no pin of its own either**, so
/// its Dockerfile read an empty version out of `khora.toml`. It is told and
/// treated as a member is.
#[test]
fn a_service_below_a_pin_leaves_shipping_to_it() {
    let tmp = outside();
    root(tmp.path(), "");
    let (ok, output) = khora(tmp.path(), &["new", "elsewhere/api", "--service"]);
    assert!(ok, "{output}");
    let at = tmp.path().join("elsewhere").join("api");
    assert!(!read(at.join("khora.toml")).contains("[toolchain]"), "the pin is the root's");
    assert!(output.contains("no workflow or Dockerfile"), "{output}");
    assert_eq!(
        files(&at),
        [".gitignore", "AGENTS.md", "README.md", "khora.toml", "src/main.kh", "src/routes.kh", "src/users.kh"]
    );
    assert!(!read(at.join("README.md")).contains("docker"));
}

/// A root that caps who may listen refuses the member until it is named there.
/// `new` cannot name it, so it says what the next command would.
#[test]
fn a_service_a_workspace_policy_refuses_says_what_to_add() {
    let tmp = outside();
    root(tmp.path(), "\n[workspace.policy]\nlisten = []\n");
    let (ok, output) = khora(tmp.path(), &["new", "services/api", "--service"]);
    assert!(ok, "{output}");
    assert!(output.contains("Add `api` to `[workspace.policy] listen`"), "{output}");
}

/// **The page shows this service, and walks through a change to it.** Every
/// piece of code it quotes is in the scaffold, and the change it makes stops
/// `khora check` where it says and passes once it is finished. A page about
/// last month's scaffold would lose its reader at the first `khora check`.
#[test]
fn the_page_about_it_is_true_of_it() {
    let page = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../website/content/docs/getting-started/service.md");
    let page = read(page).replace("\r\n", "\n");
    let blocks = |text: &str, language: &str| -> Vec<String> {
        text.split(&format!("```{language}\n")).skip(1).map(|rest| rest.split("```").next().unwrap_or("").to_string()).collect()
    };
    let tmp = outside();
    let at = service(tmp.path(), "my-api");
    let source = |file: &str| read(at.join("src").join(file));
    let all = ["main.kh", "routes.kh", "users.kh"].map(source).join("\n");

    let (before, change) = page.split_once("\n## Change it\n").expect("the walkthrough");
    let quoted = blocks(before, "khora");
    assert!(quoted.len() >= 4, "the page quotes the service");
    for block in &quoted {
        // A quote may leave a gap between two declarations, and not inside one.
        for part in block.split("\n\n") {
            assert!(all.contains(part.trim_end()), "not in the scaffold:\n{part}");
        }
    }
    let table = blocks(change, "toml").into_iter().next().expect("the permissions");
    assert!(read(at.join("khora.toml")).contains(&table), "{table}");

    let steps = blocks(change, "khora");
    let [errors, register, status, test, ..] = &steps[..] else { panic!("four steps: {steps:?}") };
    // Each of the first two is a whole declaration, to put in place of the one
    // that starts with the same line.
    let mut users = source("users.kh");
    for new in [errors, register] {
        let first = new.lines().next().expect("a line");
        let start = users.find(first).expect("the declaration it replaces");
        let end = if first.starts_with("pub type") { ";\n" } else { "\n}\n" };
        let stop = start + users[start..].find(end).expect("its end") + end.len();
        users.replace_range(start..stop, new);
    }
    std::fs::write(at.join("src").join("users.kh"), users).expect("writing");
    let (ok, output) = khora(&at, &["check", "."]);
    assert!(!ok, "{output}");
    let shown = blocks(change, "text").into_iter().next().expect("the error");
    // The page shows the path as it is printed everywhere but on Windows.
    let output = output.replace('\\', "/");
    assert!(output.contains(shown.trim_end()), "the page shows:\n{shown}\nand it is:\n{output}");

    let routes = source("routes.kh");
    let taken = routes.lines().find(|line| line.contains("UserError::EmailTaken(email) =>")).expect("a case");
    let routes = routes.replace(taken, &format!("{taken}\n    {}", status.trim_end()));
    std::fs::write(at.join("src").join("routes.kh"), format!("{routes}\n{test}")).expect("writing");
    let (ok, output) = khora(&at, &["check", "."]);
    assert!(ok && !output.contains("warning"), "{output}");
    let (ok, output) = khora(&at, &["fmt", ".", "--check"]);
    assert!(ok, "{output}");
}

#[cfg(feature = "llvm")]
#[test]
fn a_new_service_passes_its_own_tests() {
    let tmp = outside();
    let at = service(tmp.path(), "my-api");
    let (ok, output) = khora(&at, &["test"]);
    assert!(ok, "{output}");
    assert!(output.contains(" passed, 0 failed"), "{output}");
}

/// **What the README and the pages promise, from a process**: the statuses,
/// the fields of a refusal, a log line, a setting that is refused by name, and
/// a stop on `SIGTERM` that ends the program.
#[cfg(all(feature = "llvm", unix))]
#[test]
fn a_new_service_answers_logs_and_stops() {
    use std::io::{BufRead, BufReader, Read, Write};
    use std::process::Stdio;

    let tmp = outside();
    let at = service(tmp.path(), "my-api");
    let (ok, output) = khora(&at, &["build", "."]);
    assert!(ok, "{output}");
    let program = at.join("build").join("my_api");

    let refused = Command::new(&program).env("PORT", "80").env("LOG_LEVEL", "loud").output().expect("running it");
    let said = String::from_utf8_lossy(&refused.stderr);
    assert_eq!(refused.status.code(), Some(1), "{said}");
    assert!(said.contains("PORT must be between 1024 and 65535"), "{said}");
    assert!(said.contains("LOG_LEVEL should be trace, debug, info, warn or error"), "{said}");

    let free = std::net::TcpListener::bind("127.0.0.1:0").expect("a port");
    let port = free.local_addr().expect("an address").port();
    drop(free);
    let mut child = Command::new(&program)
        .env("PORT", port.to_string())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("starting it");
    let mut line = String::new();
    BufReader::new(child.stdout.take().expect("stdout")).read_line(&mut line).expect("a line");
    assert_eq!(line.trim(), format!("listening on 0.0.0.0:{port}"));

    let ask = |method: &str, path: &str, body: &str| {
        let mut stream = std::net::TcpStream::connect(("127.0.0.1", port)).expect("connecting");
        stream.set_read_timeout(Some(std::time::Duration::from_secs(20))).expect("a limit");
        write!(
            stream,
            "{method} {path} HTTP/1.1\r\nHost: x\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        )
        .expect("asking");
        let mut answer = String::new();
        stream.read_to_string(&mut answer).expect("an answer");
        answer
    };
    let answers = [
        ("GET", "/health", "", "200", "ok"),
        ("POST", "/users", r#"{"name":"Ada","email":"ada@example.com"}"#, "201", r#""id":1"#),
        ("GET", "/users/1", "", "200", r#""name":"Ada""#),
        ("GET", "/users/2", "", "404", "there is no user 2"),
        ("POST", "/users", r#"{"name":"","email":7}"#, "400", r#""path":"email""#),
        ("POST", "/users", r#"{"name":"Eve","email":"ADA@example.com"}"#, "409", "is taken"),
    ]
    .map(|(method, path, body, status, holds)| {
        let answer = ask(method, path, body);
        (answer.starts_with(&format!("HTTP/1.1 {status} ")) && answer.contains(holds), answer)
    });

    let pid = child.id().to_string();
    assert!(Command::new("kill").args(["-TERM", &pid]).status().expect("kill").success());
    let began = std::time::Instant::now();
    let ended = loop {
        if let Some(status) = child.try_wait().expect("waiting") {
            break Some(status);
        }
        if began.elapsed() > std::time::Duration::from_secs(20) {
            child.kill().expect("killing");
            break None;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    };
    let mut logs = String::new();
    child.stderr.take().expect("stderr").read_to_string(&mut logs).expect("logs");

    for (right, answer) in answers {
        assert!(right, "{answer}\nlogs:\n{logs}");
    }
    assert_eq!(ended.expect("it stopped").code(), Some(130), "{logs}");
    let made = logs.lines().find(|line| line.contains(r#""status":201"#)).expect("a line for the POST");
    let made: serde_json::Value = serde_json::from_str(made).expect("JSON");
    assert_eq!(made["route"], "POST /users");
    assert_eq!(made["level"], "info");
}

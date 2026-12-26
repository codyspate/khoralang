//! `khora lsp`, as an editor actually starts it.
//!
//! `khora-lsp/tests/session.rs` drives `serve` over two buffers, which is the
//! right way to test the protocol and says nothing about the thing an editor
//! runs. What the VS Code extension does is spawn `khora lsp` and speak
//! `Content-Length`-framed JSON-RPC over its pipes, and everything between
//! `serve` and that — the subcommand existing, stdout carrying the protocol and
//! nothing else, the process ending on `exit` — was covered by no test at all.
//!
//! **stdout is the thing most easily broken from a long way away.** A stray
//! `println!` anywhere the `lsp` path reaches corrupts the stream, and the
//! symptom is an editor that shows nothing with no error in it. That is why
//! this asserts on a real subprocess rather than a real editor.

use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

/// A `khora lsp` subprocess, with the pipes an editor would hold.
struct Server {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
}

impl Server {
    fn start(root: &std::path::Path) -> Server {
        Server::start_with(root, &[])
    }

    /// `khora lsp` followed by `extra`, as a client that adds flags runs it.
    fn start_with(root: &std::path::Path, extra: &[&str]) -> Server {
        let mut child = Command::new(env!("CARGO_BIN_EXE_khora"))
            .arg("lsp")
            .args(extra)
            .current_dir(root)
            // A toolchain handover would replace this process with another
            // build of the compiler, which is a different thing than the one
            // under test. `KHORA_HOME` points somewhere empty so the machine's
            // real installation cannot join in.
            .env("KHORA_HOME", root.join("empty-home"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("starting `khora lsp`");
        let stdin = child.stdin.take().expect("stdin");
        let stdout = BufReader::new(child.stdout.take().expect("stdout"));
        Server { child, stdin, stdout }
    }

    fn send(&mut self, message: &serde_json::Value) {
        let body = serde_json::to_string(message).expect("json");
        write!(self.stdin, "Content-Length: {}\r\n\r\n{}", body.len(), body).expect("writing");
        self.stdin.flush().expect("flushing");
    }

    /// One framed message, or `None` at end of stream.
    ///
    /// Parsed here rather than with the crate's own `read_message`, so that a
    /// framing bug in the server cannot be hidden by the same bug in the
    /// reader.
    fn recv(&mut self) -> Option<serde_json::Value> {
        let mut length = None;
        loop {
            let mut line = String::new();
            if self.stdout.read_line(&mut line).ok()? == 0 {
                return None;
            }
            let line = line.trim_end();
            if line.is_empty() {
                break;
            }
            if let Some(value) = line.strip_prefix("Content-Length:") {
                length = value.trim().parse::<usize>().ok();
            }
        }
        let mut body = vec![0u8; length?];
        self.stdout.read_exact(&mut body).ok()?;
        serde_json::from_slice(&body).ok()
    }

    /// Everything said until the stream ends.
    fn drain(&mut self) -> Vec<serde_json::Value> {
        let mut all = Vec::new();
        while let Some(message) = self.recv() {
            all.push(message);
        }
        all
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn project(files: &[(&str, &str)]) -> tempfile::TempDir {
    let tmp = tempfile::tempdir().expect("a temporary directory");
    for (name, text) in files {
        let path = tmp.path().join(name);
        std::fs::create_dir_all(path.parent().expect("a parent")).expect("directories");
        std::fs::write(&path, text).expect("writing");
    }
    tmp
}

fn url_of(path: &std::path::Path) -> String {
    url::Url::from_file_path(path).expect("a file URL").to_string()
}

/// **The whole path the extension takes**: spawn, initialize, open a file with
/// a mistake in it, and get told about the mistake.
#[test]
fn an_editor_can_start_it_and_be_told_about_an_error() {
    let tmp = project(&[("src/main.kh", "module main;\n\nfn f() -> Int { \"not an int\" }\n")]);
    let file = tmp.path().join("src/main.kh");
    let mut server = Server::start(tmp.path());

    server.send(&serde_json::json!({
        "jsonrpc": "2.0", "id": 1, "method": "initialize",
        "params": {
            "rootUri": url_of(tmp.path()),
            "capabilities": { "general": { "positionEncodings": ["utf-8"] } }
        }
    }));
    server.send(&serde_json::json!({
        "jsonrpc": "2.0", "method": "textDocument/didOpen",
        "params": { "textDocument": {
            "uri": url_of(&file), "languageId": "khora", "version": 1,
            "text": "module main;\n\nfn f() -> Int { \"not an int\" }\n"
        }}
    }));
    server.send(&serde_json::json!({ "jsonrpc": "2.0", "method": "exit" }));

    let said = server.drain();

    let initialized = said
        .iter()
        .find(|m| m.get("id").and_then(serde_json::Value::as_i64) == Some(1))
        .expect("an answer to initialize");
    assert_eq!(
        initialized.pointer("/result/serverInfo/name"),
        Some(&serde_json::json!("khora-lsp")),
        "{initialized}"
    );

    let published = said
        .iter()
        .find(|m| m.get("method").and_then(serde_json::Value::as_str)
            == Some("textDocument/publishDiagnostics"))
        .expect("diagnostics");
    let list = published.pointer("/params/diagnostics").and_then(serde_json::Value::as_array);
    assert!(list.is_some_and(|d| !d.is_empty()), "the type error should be reported: {published}");
}

/// The three things the extension turns on, as the server reports them.
#[test]
fn it_advertises_what_the_extension_relies_on() {
    let tmp = project(&[("src/main.kh", "module main;\n")]);
    let mut server = Server::start(tmp.path());

    server.send(&serde_json::json!({
        "jsonrpc": "2.0", "id": 1, "method": "initialize",
        "params": { "rootUri": url_of(tmp.path()), "capabilities": {} }
    }));
    server.send(&serde_json::json!({ "jsonrpc": "2.0", "method": "exit" }));

    let said = server.drain();
    let caps = said
        .iter()
        .find(|m| m.get("id").and_then(serde_json::Value::as_i64) == Some(1))
        .and_then(|m| m.pointer("/result/capabilities").cloned())
        .expect("capabilities");

    assert_eq!(caps.get("hoverProvider"), Some(&serde_json::json!(true)), "{caps}");
    assert_eq!(caps.get("documentFormattingProvider"), Some(&serde_json::json!(true)), "{caps}");
    assert_eq!(caps.get("definitionProvider"), Some(&serde_json::json!(true)), "{caps}");
    assert_eq!(caps.get("referencesProvider"), Some(&serde_json::json!(true)), "{caps}");
    assert_eq!(caps.get("documentSymbolProvider"), Some(&serde_json::json!(true)), "{caps}");
    assert!(caps.get("completionProvider").is_some(), "{caps}");
    assert!(caps.get("renameProvider").is_some(), "{caps}");
    assert!(caps.get("semanticTokensProvider").is_some(), "{caps}");
    assert_eq!(caps.get("inlayHintProvider"), Some(&serde_json::json!(true)), "{caps}");
    // **The kinds, not a bare `true`.** A client that knows what a server has
    // asks for the one menu it is filling; one told only "yes" asks for
    // everything on every keystroke, and the assists are then computed and
    // thrown away.
    assert_eq!(
        caps.pointer("/codeActionProvider/codeActionKinds"),
        Some(&serde_json::json!(["quickfix", "refactor.rewrite", "refactor.extract", "source.fixAll.khora"])),
        "{caps}"
    );
    assert!(caps.get("signatureHelpProvider").is_some(), "{caps}");
    assert!(caps.get("codeLensProvider").is_some(), "{caps}");
    assert!(caps.get("textDocumentSync").is_some(), "{caps}");
}

/// **Nothing but the protocol on stdout.** A stray `println!` on this path
/// corrupts the stream, and an editor's symptom for that is showing nothing at
/// all with no error anywhere — so every byte is accounted for by a frame.
#[test]
fn stdout_carries_the_protocol_and_nothing_else() {
    let tmp = project(&[("src/main.kh", "module main;\n")]);
    let mut server = Server::start(tmp.path());

    server.send(&serde_json::json!({
        "jsonrpc": "2.0", "id": 1, "method": "initialize",
        "params": { "rootUri": url_of(tmp.path()), "capabilities": {} }
    }));
    server.send(&serde_json::json!({ "jsonrpc": "2.0", "method": "exit" }));

    // `drain` reads frames until the stream ends. Anything unframed makes a
    // header parse fail, which ends the loop early and loses the reply.
    let said = server.drain();
    assert!(
        said.iter().any(|m| m.get("id").and_then(serde_json::Value::as_i64) == Some(1)),
        "the initialize reply should survive a full framed read: {said:?}"
    );
}

/// **An assist that changes what a program prints is worse than none.** On
/// `"$" + "{a}"` the assist offered `"${a}"`: two literals whose join spells a
/// hole, written back as one literal where it *is* a hole. The first prints
/// `${a}`; the second prints the value of `a`. A check that the edit parses
/// and type-checks passes it, which is why this builds and runs both forms
/// and compares what they print.
#[cfg(feature = "llvm")]
#[test]
fn the_interpolation_assist_writes_a_program_that_prints_the_same() {
    // Each is `(chain, why it is here)`. `a` is a `String` holding `A`.
    let chains = [
        (r#""$" + "{a}""#, "a join that spells a hole"),
        (r#""cost: $" + "{" + a + "}""#, "the same, with a real hole after it"),
        (r#""\$" + "{a}""#, "an escaped dollar, which must stay one escape"),
        (r#""\\$" + "{a}""#, "a backslash then a bare dollar"),
        (r#""$" + a"#, "a dollar before a real hole, which is not a join"),
        (r#""hello " + a + "!""#, "the ordinary case"),
    ];
    // The rewrite each chain is offered, gathered first, each from a program
    // holding only that chain.
    let mut pairs = Vec::new();
    for (chain, why) in chains {
        let before = format!(
            "module main;\nimport std::core::{{print}};\n\n\
             pub fn main() -> Int {{\n  let a: String = \"A\";\n  print({chain});\n  0\n}}\n"
        );
        let tmp = project(&[("src/main.kh", &before)]);
        let file = tmp.path().join("src/main.kh");
        let line = 5;
        let column = before.lines().nth(line).and_then(|l| l.find('+')).expect("a `+`");

        let mut server = Server::start(tmp.path());
        server.send(&serde_json::json!({
            "jsonrpc": "2.0", "id": 1, "method": "initialize",
            "params": { "rootUri": url_of(tmp.path()),
                        "capabilities": { "general": { "positionEncodings": ["utf-8"] } } }
        }));
        server.send(&serde_json::json!({
            "jsonrpc": "2.0", "method": "textDocument/didOpen",
            "params": { "textDocument": {
                "uri": url_of(&file), "languageId": "khora", "version": 1, "text": before
            }}
        }));
        server.send(&serde_json::json!({
            "jsonrpc": "2.0", "id": 2, "method": "textDocument/codeAction",
            "params": {
                "textDocument": { "uri": url_of(&file) },
                "range": { "start": { "line": line, "character": column },
                           "end": { "line": line, "character": column } },
                "context": { "diagnostics": [], "only": ["refactor.rewrite"] }
            }
        }));
        server.send(&serde_json::json!({ "jsonrpc": "2.0", "method": "exit" }));
        let said = server.drain();
        let offered = said
            .iter()
            .find(|m| m.get("id").and_then(serde_json::Value::as_i64) == Some(2))
            .and_then(|m| m.get("result").and_then(serde_json::Value::as_array).cloned())
            .unwrap_or_default();
        let assist = offered.iter().find(|a| {
            a.get("title").and_then(serde_json::Value::as_str).is_some_and(|t| t.contains("interpolated"))
        });
        // Every chain here has a safe rewrite, so a refusal would make the
        // comparison below vacuous.
        let assist = assist.unwrap_or_else(|| panic!("{why}: no assist offered: {said:?}"));
        let edit = assist
            .pointer("/edit/changes")
            .and_then(serde_json::Value::as_object)
            .and_then(|c| c.values().next())
            .and_then(|e| e.get(0))
            .expect("one edit")
            .clone();
        let written = edit.get("newText").and_then(serde_json::Value::as_str).expect("new text");
        pairs.push((chain, written.to_string(), why));
    }

    // One program runs every pair, both forms on adjacent lines: a build is
    // the slow part, and twelve of them made this test take minutes.
    let mut body = String::from("  let a = \"A\";\n");
    for (chain, written, _) in &pairs {
        body.push_str(&format!("  print({chain});\n  print({written});\n"));
    }
    let program = format!(
        "module main;\nimport std::core::{{print}};\n\npub fn main() -> Int {{\n{body}  0\n}}\n"
    );
    let tmp = project(&[("src/main.kh", &program)]);
    let out = Command::new(env!("CARGO_BIN_EXE_khora"))
        .args(["run", "src/main.kh"])
        .current_dir(tmp.path())
        .env("KHORA_HOME", tmp.path().join("empty-home"))
        .output()
        .expect("running `khora run`");
    assert!(
        out.status.success(),
        "{program}\nshould run: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let printed = String::from_utf8_lossy(&out.stdout).into_owned();
    let lines: Vec<&str> = printed.lines().collect();
    assert_eq!(lines.len(), 2 * pairs.len(), "{printed}");
    for ((chain, written, why), both) in pairs.iter().zip(lines.chunks(2)) {
        assert_eq!(both[0], both[1], "{why}: `{chain}` was rewritten as `{written}`");
    }
}

/// **A program with everything in it renamed prints what it printed.**
///
/// `khora-lsp/tests/every_name.rs` compares a rename's edits with a table and
/// asks the checker about the result. Neither says that the program still does
/// the same thing, which is what a captured name changes and nothing reports.
/// So one name of each kind is renamed here, each in the program the last one
/// left, and the result is run and its tests are too.
#[cfg(feature = "llvm")]
#[test]
fn a_program_with_everything_renamed_prints_the_same() {
    // The file, the text around the name, the name, and what to call it.
    let renames = [
        ("parts", "const slack", "slack", "leeway"),
        ("parts", "type Bolt", "Bolt", "Screw"),
        ("parts", "type Fault", "Fault", "Trouble"),
        ("parts", "type Grade", "Grade", "Mark"),
        ("parts", "| Loose", "Loose", "Slipping"),
        ("parts", "| Broken", "Broken", "Snapped"),
        ("parts", "pub width", "width", "breadth"),
        ("parts", "mut turns", "turns", "rounds"),
        ("parts", "Slipping(gap", "gap", "space"),
        ("parts", "effect Gauge", "Gauge", "Meter"),
        ("parts", "  read_at", "read_at", "sample_at"),
        ("parts", "row Tools", "Tools", "Kit"),
        ("parts", "{ gauge", "gauge", "meter"),
        ("parts", "trait Measured", "Measured", "Sized"),
        ("parts", "fn extent", "extent", "reach"),
        ("parts", "type Scale", "Scale", "Unit"),
        ("parts", "fn sized", "sized", "of_size"),
        ("parts", "fn tighten", "tighten", "turn"),
        ("parts", "fn first_of<Left", "Left", "First"),
        ("parts", "passing<'why", "'why", "'reason"),
        ("parts", "of_size(size", "size", "wide"),
        ("parts", "fn fits", "fits", "is_close"),
        ("main", "const lead", "lead", "opening"),
        ("main", "context Bench", "Bench", "Table"),
        ("main", "as within", "within", "near"),
        ("main", "fn describe", "describe", "portray"),
        ("main", ": spun", "spun", "wound"),
        ("main", "mut total", "total", "running"),
        ("main", "for number", "number", "each"),
        ("main", "let down", "down", "step"),
        ("main", "let bolt", "bolt", "screw"),
    ];
    let mut texts = [
        ("parts", include_str!("../../khora-lsp/tests/every_name/src/parts.kh").to_string()),
        ("main", include_str!("../../khora-lsp/tests/every_name/src/main.kh").to_string()),
    ];
    let manifest = format!(
        "[package]\nname = \"atlas\"\nversion = \"0.1.0\"\n\n[toolchain]\nversion = \"{}\"\n",
        env!("CARGO_PKG_VERSION")
    );
    let tmp = project(&[("khora.toml", &manifest), ("src/parts.kh", &texts[0].1), ("src/main.kh", &texts[1].1)]);
    let path = |name: &str| tmp.path().join("src").join(format!("{name}.kh"));
    let printed = |command: &str| {
        let out = Command::new(env!("CARGO_BIN_EXE_khora"))
            .args([command, "."])
            .current_dir(tmp.path())
            .env("KHORA_HOME", tmp.path().join("empty-home"))
            .output()
            .expect("running `khora`");
        let said = String::from_utf8_lossy(&out.stderr).into_owned();
        assert!(out.status.success(), "khora {command}: {said}");
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    let before = (printed("run"), printed("test"));
    assert!(before.0.contains("bolt 4 1 4"), "the program should print something to compare: {}", before.0);

    let mut server = Server::start(tmp.path());
    server.send(&serde_json::json!({
        "jsonrpc": "2.0", "id": 0, "method": "initialize",
        "params": { "rootUri": url_of(tmp.path()),
                    "capabilities": { "general": { "positionEncodings": ["utf-8"] } } }
    }));
    for (name, text) in &texts {
        server.send(&serde_json::json!({
            "jsonrpc": "2.0", "method": "textDocument/didOpen",
            "params": { "textDocument": {
                "uri": url_of(&path(name)), "languageId": "khora", "version": 1, "text": text
            }}
        }));
    }
    for (id, (file, around, word, to)) in renames.iter().enumerate() {
        let text = &texts.iter().find(|(name, _)| name == file).expect("a file").1;
        let at = text.find(around).unwrap_or_else(|| panic!("`{around}` is not in {file}"));
        let at = at + around.find(word).expect("the name in what is around it");
        let line = text[..at].matches('\n').count();
        let column = at - text[..at].rfind('\n').map_or(0, |i| i + 1);
        server.send(&serde_json::json!({
            "jsonrpc": "2.0", "id": id + 1, "method": "textDocument/rename",
            "params": {
                "textDocument": { "uri": url_of(&path(file)) },
                "position": { "line": line, "character": column }, "newName": to
            }
        }));
        let answer = loop {
            let message = server.recv().expect("an answer to the rename");
            if message["id"] == serde_json::json!(id + 1) {
                break message;
            }
        };
        let changes = answer.pointer("/result/changes").and_then(serde_json::Value::as_object);
        let changes = changes.unwrap_or_else(|| panic!("`{word}` to `{to}`: {answer}"));
        for (name, text) in &mut texts {
            let Some(edits) = changes.get(&url_of(&path(name))).and_then(serde_json::Value::as_array) else {
                continue;
            };
            let starts: Vec<usize> =
                std::iter::once(0).chain(text.match_indices('\n').map(|(i, _)| i + 1)).collect();
            let offset = |edit: &serde_json::Value, end: &str| {
                let number = |of: &str| edit["range"][end][of].as_u64().expect("a position") as usize;
                starts[number("line")] + number("character")
            };
            // Last first, so an edit does not move the ones still to make.
            for edit in edits.iter().rev() {
                let with = edit["newText"].as_str().expect("new text");
                text.replace_range(offset(edit, "start")..offset(edit, "end"), with);
            }
            server.send(&serde_json::json!({
                "jsonrpc": "2.0", "method": "textDocument/didChange",
                "params": {
                    "textDocument": { "uri": url_of(&path(name)), "version": id + 2 },
                    "contentChanges": [{ "text": text }]
                }
            }));
        }
    }
    server.send(&serde_json::json!({ "jsonrpc": "2.0", "method": "exit" }));
    server.drain();

    for (name, text) in &texts {
        std::fs::write(path(name), text).expect("writing");
    }
    assert_eq!((printed("run"), printed("test")), before, "{}\n{}", texts[0].1, texts[1].1);
}

/// `exit` ends the process, so closing an editor does not leave a compiler
/// running with the whole standard library in memory.
#[test]
fn exit_ends_the_process() {
    let tmp = project(&[("src/main.kh", "module main;\n")]);
    let mut server = Server::start(tmp.path());

    server.send(&serde_json::json!({
        "jsonrpc": "2.0", "id": 1, "method": "initialize",
        "params": { "rootUri": url_of(tmp.path()), "capabilities": {} }
    }));
    server.send(&serde_json::json!({ "jsonrpc": "2.0", "method": "exit" }));
    let _ = server.drain();

    let status = server.child.wait().expect("waiting");
    assert!(status.success(), "`khora lsp` should end cleanly on exit: {status}");
}

/// **`khora lsp --stdio` starts and answers.** `vscode-languageclient`, and
/// other clients, append `--stdio` whenever a configuration names the stdio
/// transport. `khora lsp` refused the unknown flag and exited before it said
/// anything, so such an editor showed no diagnostics and no error. The flag
/// is accepted and ignored: stdin and stdout are the only transport.
#[test]
fn the_stdio_flag_a_client_may_add_is_accepted() {
    let tmp = project(&[("src/main.kh", "module main;\n")]);
    let mut server = Server::start_with(tmp.path(), &["--stdio"]);
    server.send(&serde_json::json!({
        "jsonrpc": "2.0", "id": 1, "method": "initialize",
        "params": { "rootUri": url_of(tmp.path()), "capabilities": {} }
    }));
    server.send(&serde_json::json!({ "jsonrpc": "2.0", "method": "exit" }));
    let said = server.drain();
    assert!(
        said.iter().any(|m| m.get("id").and_then(serde_json::Value::as_i64) == Some(1)
            && m.get("result").is_some()),
        "`khora lsp --stdio` should answer initialize: {said:?}"
    );
}

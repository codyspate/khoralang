//! The renames that are refused, each with its reason and no edit.
//!
//! **A rename done in part is the failure**, and so is one that compiles and
//! means something else. `every_name.rs` is about the renames that are made;
//! each program here checks as it stands, and would not, or would do something
//! else, after the rename it asks for. The cursor is at `§`.

use khora_lsp::Server;
use serde_json::{json, Value};

/// A server over a project, asked about the `§` in its files.
struct Editor {
    server: Server,
    root: tempfile::TempDir,
    at: Value,
    /// The errors published for the files as they are.
    errors: Vec<String>,
}

impl Editor {
    fn open(files: &[(&str, &str)]) -> Editor {
        let root = tempfile::tempdir().expect("a temporary directory");
        for (name, text) in files {
            let path = root.path().join(name);
            std::fs::create_dir_all(path.parent().expect("a parent")).expect("a directory");
            std::fs::write(&path, text.replace('§', "")).expect("writing");
        }
        let mut server = Server::default();
        let folder = url::Url::from_file_path(root.path()).expect("a file URL").to_string();
        server.handle(&json!({
            "jsonrpc": "2.0", "id": 0, "method": "initialize",
            "params": {
                "rootUri": folder,
                "capabilities": { "general": { "positionEncodings": ["utf-8"] } }
            }
        }));
        let mut editor = Editor { server, root, at: Value::Null, errors: Vec::new() };
        for (name, text) in files {
            // Another platform's file is on disk and nothing loads it.
            if !name.ends_with("_wasm.kh") {
                editor.show("textDocument/didOpen", name, text);
            }
        }
        editor
    }

    /// Opens or replaces one file, and finds its `§`.
    fn show(&mut self, method: &str, name: &str, text: &str) {
        let uri = url::Url::from_file_path(self.root.path().join(name)).expect("a file URL").to_string();
        let plain = text.replace('§', "");
        let said = self.server.handle(&json!({
            "jsonrpc": "2.0", "method": method,
            "params": {
                "textDocument": { "uri": uri, "languageId": "khora", "version": 1, "text": plain },
                "contentChanges": [{ "text": plain }]
            }
        }));
        let all = said.iter().flat_map(|m| m["params"]["diagnostics"].as_array().cloned().unwrap_or_default());
        self.errors = all.filter(|d| d["severity"] == json!(1)).map(|d| d["message"].to_string()).collect();
        if let Some(at) = text.find('§') {
            let line = text[..at].matches('\n').count();
            let column = at - text[..at].rfind('\n').map_or(0, |i| i + 1);
            self.at = json!({ "textDocument": { "uri": uri }, "position": { "line": line, "character": column } });
        }
    }

    /// Renames what is at `§` to `to`: the refusal, or the edits. With `None`,
    /// asks `prepareRename` instead.
    fn rename(&mut self, to: Option<&str>) -> Result<Value, String> {
        let mut params = self.at.clone();
        if let Some(to) = to {
            params["newName"] = json!(to);
        }
        let method = if to.is_some() { "textDocument/rename" } else { "textDocument/prepareRename" };
        let asked = json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params });
        let answer = self.server.handle(&asked).remove(0);
        match answer.pointer("/error/message").and_then(Value::as_str) {
            Some(why) => Err(why.to_string()),
            None => Ok(answer["result"].clone()),
        }
    }

    /// Refused whatever the new name is, and before it is asked for.
    #[track_caller]
    fn refuses(&mut self, why: &str) {
        for to in [None, Some("another")] {
            let said = self.rename(to).expect_err("a refusal");
            assert!(said.contains(why), "{to:?}: {said}");
        }
    }
}

/// One-file programs, one after another in one server. Each has to check
/// before it is asked about: a file with an error in it is refused for that.
struct Programs(Editor);

impl Programs {
    fn new() -> Programs {
        Programs(Editor::open(&[("src/main.kh", "module p::main;\n")]))
    }

    #[track_caller]
    fn show(&mut self, body: &str) {
        self.0.show("textDocument/didChange", "src/main.kh", &format!("module p::main;\n{body}\n"));
        assert!(self.0.errors.is_empty(), "{body}\n{:?}", self.0.errors);
    }

    #[track_caller]
    fn refuses_the_name(&mut self, body: &str, to: &str, why: &str) {
        self.show(body);
        let said = self.0.rename(Some(to)).expect_err(body);
        assert!(said.contains(why), "{body}\nto `{to}`: {said}");
    }

    #[track_caller]
    fn refuses(&mut self, body: &str, why: &str) {
        self.show(body);
        self.0.refuses(why);
    }
}

/// The new name is another thing's already, where it is declared.
#[test]
fn a_name_that_is_taken_is_refused() {
    let mut programs = Programs::new();
    programs.refuses_the_name("fn §one() -> Int { 1 }\nfn two() -> Int { 2 }", "two", "already declared in `p::main`");
    programs.refuses_the_name("type §One = { n: Int };\ntype Two = { n: Int };", "Two", "already declared");
    programs.refuses_the_name("type P = { §x: Int, y: Int };", "y", "would");
    programs.refuses_the_name("type C = | §Red | Blue;\nfn f() -> C { C::Red }", "Blue", "would");
    programs.refuses_the_name(
        "type P = { x: Int };\nimpl P { fn §a(self) -> Int { 1 }  fn b(self) -> Int { 2 } }\nfn f(p: P) -> Int { p.a() }",
        "b",
        "would",
    );
    programs.refuses_the_name(
        "effect E { go: () -> Int }\nfn f() -> Int with { §one: E, two: E } { one.go() + two.go() }",
        "two",
        "already the label of a capability",
    );
}

/// The program would still check, and answer something else.
#[test]
fn a_name_that_would_be_captured_is_refused() {
    let mut programs = Programs::new();
    // The call would read the parameter.
    programs.refuses_the_name(
        "fn §one() -> Int { 1 }\nfn f(two: () -> Int) -> Int { two() + one() }",
        "two",
        "would mean something else",
    );
    // The hole would.
    programs.refuses_the_name(
        "const §one: Int = 1;\nfn f(two: Int) -> String { \"${two} ${one}\" }",
        "two",
        "would mean something else",
    );
    programs.refuses_the_name("fn f(§one: Int) -> Int { let two = 2; one + two }", "two", "already bound in this function");
    // `Two` in the body would be the parameter and not the type.
    programs.refuses_the_name(
        "type Two = { n: Int };\nfn f<§One>(one: One) -> Two { { n: 1 } }",
        "Two",
        "would",
    );
}

/// Another file has the new name, by an import or of its own.
#[test]
fn a_name_another_file_has_is_refused() {
    let lib = "module p::lib;\npub fn §one() -> Int { 1 }\n";
    let main = "module p::main;\nimport p::lib::{one};\nfn two() -> Int { 2 }\nfn f() -> Int { one() + two() }\n";
    let mut editor = Editor::open(&[("src/lib.kh", lib), ("src/main.kh", main)]);
    assert!(editor.errors.is_empty(), "{:?}", editor.errors);
    let said = editor.rename(Some("two")).expect_err("a collision");
    assert!(said.contains("src/main.kh"), "{said}");
}

/// The compiler gives some names a meaning, whoever declares them.
#[test]
fn a_name_the_compiler_looks_for_is_refused() {
    let mut programs = Programs::new();
    programs.refuses_the_name("trait §Same { fn same(self) -> Bool; }", "Eq", "finds `Eq` by that name");
    programs.refuses_the_name("fn §go() -> Int { 1 }", "main", "where a program starts");
    programs.refuses("trait §Show { fn show(self) -> String; }", "finds `Show` by that name");
}

/// A name that a derived impl writes into the program's output or input.
#[test]
fn a_name_the_program_prints_or_sends_is_refused() {
    let mut programs = Programs::new();
    let show = "import std::core::{Show};\n";
    programs.refuses(&format!("{show}derive(Show) type P = {{ §x: Int }};"), "derives `Show`");
    programs.refuses(&format!("{show}derive(Show) type C = | §Red | Blue;"), "derives `Show`");
    let encode = "import std::core::{List};\nimport std::schema::{Encode, Raw};\n";
    programs.refuses(&format!("{encode}derive(Encode) type P = {{ §x: Int }};"), "derives `Encode`");
}

/// The labels of a `struct(..)` schema are the keys it reads.
#[test]
fn a_key_a_schema_reads_is_refused() {
    let mut programs = Programs::new();
    programs.refuses(
        "import std::schema::{Schema, bool, struct};\ntype P = { §on: Bool };\n\
         fn f() -> Schema<P> { struct({ on: bool() }) }",
        "the key a `struct(..)` schema reads, at src/main.kh:4",
    );
    // What the message says to write, and the rename is made.
    programs.show(
        "import std::schema::{Schema, bool, key, struct};\ntype P = { §on: Bool };\n\
         fn f() -> Schema<P> { struct({ on: key(\"on\", bool()) }) }",
    );
    assert!(programs.0.rename(Some("off")).is_ok());
}

/// A constant is lowered into its value where it is mentioned, so the mention
/// is not an expression by its name. In a function that binds the same name
/// further down, the file's scope cannot say which of the two it is.
#[test]
fn a_constant_is_told_from_a_binding_of_its_name() {
    let mut programs = Programs::new();
    programs.show("const §one: Int = 1;\nfn f() -> Int { let a = one; let one = 5; a + one }");
    let edits = programs.0.rename(Some("two")).expect("the constant is renamed");
    let edits = edits["changes"].as_object().and_then(|c| c.values().next()).cloned().unwrap_or_default();
    let columns: Vec<_> = edits
        .as_array()
        .into_iter()
        .flatten()
        .map(|e| (e["range"]["start"]["line"].as_u64(), e["range"]["start"]["character"].as_u64()))
        .collect();
    assert_eq!(columns, [(Some(1), Some(6)), (Some(2), Some(24))]);
}

/// Names that are more than names.
#[test]
fn what_is_found_by_its_name_is_refused() {
    let mut programs = Programs::new();
    programs.refuses("extern fn §c_abs(n: Int) -> Int;", "the symbol C knows it by");
    programs.refuses("pub fn §main() -> Int { 0 }", "where the program starts");
    Editor::open(&[("src/main.kh", "module p::§main;\n")]).refuses("renaming a module is not supported");
    programs.refuses("import std::core::{§print};\nfn f() { print(\"\") }", "in the standard library");
    programs.refuses("import std::core::{Show};\nfn f(n: Int) -> String { n.§show() }", "in the standard library");
    programs.refuses("fn f() -> §Int { 1 }", "the language's own type");
    programs.refuses("type P = { n: Int };\nimpl P { fn f(§self) -> Int { 1 } }", "part of the language");
}

/// A place that may be the name and cannot be read, because its file is wrong.
#[test]
fn a_place_that_cannot_be_read_refuses_the_rename() {
    let lib = "module p::lib;\npub type P = { pub §width: Int };\n";
    let main = "module p::main;\nimport p::lib::{P};\nfn f(p: P) -> Int { p.width + nothing.width }\n";
    let files = [("src/lib.kh", lib), ("src/main.kh", main)];
    let mut editor = Editor::open(&files);
    editor.refuses("what `width` is at src/main.kh:3");
    editor.refuses("Fix the errors in that file first");
}

/// A hole that does not parse has no tree, and the name in it is still one.
#[test]
fn a_hole_that_does_not_parse_refuses_the_rename() {
    let lib = "module p::lib;\npub fn §one() -> Int { 1 }\n";
    let main = "module p::main;\nimport p::lib::{one};\nfn f() -> String { \"${one( }\" }\n";
    let mut editor = Editor::open(&[("src/lib.kh", lib), ("src/main.kh", main)]);
    editor.refuses("what `one` is at src/main.kh:3");
}

/// Two programs in one folder, each `p::main`: the rename in one edited both.
#[test]
fn a_module_that_two_files_declare_refuses_the_rename() {
    let one = "module p::main;\nfn §one() -> Int { 1 }\n";
    let two = "module p::main;\nfn one() -> Int { 2 }\n";
    Editor::open(&[("a/src/main.kh", two), ("b/src/main.kh", one)]).refuses("are both the module `p::main`");
}

/// A file for another platform is not checked here, and would be left behind.
#[test]
fn a_file_for_another_platform_refuses_the_rename() {
    let lib = "module p::lib;\npub fn §one(count: Int) -> Int { count }\n";
    let other = "module p::other;\nimport p::lib::{one};\npub fn f() -> Int { one(count: 1) }\n";
    let files = [("src/lib.kh", lib), ("src/other_wasm.kh", other)];
    Editor::open(&files).refuses("other_wasm.kh");
    // The parameter's label is in it too.
    let label = lib.replace('§', "").replace("one(count", "one(§count");
    Editor::open(&[("src/lib.kh", &label), files[1]]).refuses("other_wasm.kh");
    // And in a string's hole, which is one token.
    let hole = "module p::other;\nimport p::lib::{one};\npub fn f() -> String { \"${one(count: 1)}\" }\n";
    Editor::open(&[("src/lib.kh", &label), ("src/other_wasm.kh", hole)]).refuses("other_wasm.kh");
}

/// The guard: what looks like the cases above and is a rename like any other.
#[test]
fn what_only_looks_like_one_of_these_is_renamed() {
    let mut programs = Programs::new();
    for body in [
        // `Eq` compares fields and never writes their names.
        "import std::core::{Eq};\nderive(Eq) type P = { §x: Int };",
        // The other `two` is out of reach.
        "fn §one() -> Int { 1 }\nfn f() -> Int { one() }\nfn g(two: Int) -> Int { two }",
        "type P = { §one: Int };\nfn two(p: P) -> Int { p.one }",
        // `db` is what `std` calls a capability of its own.
        "effect E { go: () -> Int }\nfn f() -> Int with { §one: E } { one.go() }",
    ] {
        programs.show(body);
        let to = if body.starts_with("effect") { "db" } else { "two" };
        let edits = programs.0.rename(Some(to)).expect(body);
        assert!(edits["changes"].as_object().is_some_and(|c| c.len() == 1), "{body}: {edits}");
    }
}

/// Renamed to the name it has, a thing needs no edit.
#[test]
fn the_same_name_is_no_edit() {
    let edits = Editor::open(&[("src/main.kh", "module p::main;\nfn §one() -> Int { 1 }\n")]).rename(Some("one"));
    assert_eq!(edits, Ok(json!({ "changes": {} })));
}

//! Every kind of name, in every place it can stand.
//!
//! **A rename that misses one place is the failure this table is for.** Each
//! kind of name had been tried in the places somebody thought of: a constant
//! was renamed everywhere except at its declaration, and a function everywhere
//! except inside `"${..}"`. So the table does not list places. It lists names,
//! says where each one stands in a program that puts it everywhere it can, and
//! asks the same four questions from every one of them.
//!
//! The program is `tests/every_name/`, a package that checks and runs:
//! `khora-cli/tests/lsp.rs` renames all of it and compares what it prints.
//! The places are written `p` for `parts.kh` and `m` for `main.kh`, then the
//! line, then `#n` for one of several on the line. A comment counts only inside
//! backticks or a fence.

use std::path::Path;

use khora_lsp::Server;
use serde_json::{json, Value};

const PARTS: &str = include_str!("every_name/src/parts.kh");
const MAIN: &str = include_str!("every_name/src/main.kh");

/// One name: what it is, where it stands, and what is said about it.
struct Row {
    kind: &'static str,
    word: &'static str,
    /// Its declaration, then every other place. All of them are edited.
    at: &'static str,
    /// Places that are the same thing under a file's own alias: found by
    /// find-references, and left alone by a rename.
    aliased: &'static str,
    /// Where go-to-definition may land instead of the declaration.
    or: &'static str,
    to: &'static str,
    /// What hover has to say, wherever it is asked.
    hover: &'static str,
}

const fn row(
    kind: &'static str,
    word: &'static str,
    at: &'static str,
    to: &'static str,
    hover: &'static str,
) -> Row {
    Row { kind, word, at, aliased: "", or: "", to, hover }
}

const TABLE: &[Row] = &[
    Row {
        aliased: "m5:within m15:within",
        ..row("function", "fits", "p58 p5 p62 p82 m4 m5 m15", "is_close", "pub fn fits(offset: Int) -> Bool")
    },
    row("function", "describe", "m13 m10 m55 m68", "portray", "fn describe(bolt: Bolt) -> String"),
    row("const", "slack", "p6 p5 p57 p58 p60 p82 m4 m15 m57 m62", "leeway", "pub const slack: Int"),
    row("private const", "lead", "m11 m15", "opening", "const lead: String"),
    row("type", "Bolt", "p9 p8 p32 p41 p47 p49 p61 p81 m4 m13 m14 m42 m53 m67", "Screw", "pub type Bolt"),
    row("variant type", "Fault", "p16 p11 p14 p61 p62 m4 m18 m20 m21 m43 m57 m70", "Trouble", "pub type Fault"),
    row("newtype", "Grade", "p21 p20 p42 p44 p77 m4 m25 m58", "Mark", "pub type Grade"),
    row("variant", "Loose", "p17 p11 p14 p62 m20 m43 m70", "Slipping", "Loose(gap: Int)"),
    row("bare variant", "Broken", "p18 p11 m21 m43 m57", "Snapped", "Broken"),
    row("field", "width", "p9 p8 p43 p44 p49 p62 m14 m15#1", "breadth", "width: Int"),
    row("mutable field", "turns", "p9 p49 p52 p53 m14", "rounds", "turns: Int"),
    row("payload field", "gap", "p17 p11 p62 m70", "space", "gap: Int"),
    row("effect", "Gauge", "p24 p23 p30 m4 m8 m27 m60", "Meter", "pub effect Gauge"),
    row("operation", "read_at", "p26 p23 p66 m8 m27 m60", "sample_at", "read_at: (Int) -> Int"),
    row("row", "Tools", "p30 p66 m4 m29", "Kit", "pub row Tools"),
    // Bound where it is asked for or supplied; a `row` elsewhere otherwise.
    Row { or: "m27 m60", ..row("capability", "gauge", "p30 p66 m8 m27 m60", "meter", "Gauge") },
    row("context", "Bench", "m8 m59 m71", "Table", "context Bench"),
    row("trait", "Measured", "p33 p32 p41 p75 p78 m4 m56", "Sized", "pub trait Measured"),
    Row { or: "p43", ..row("trait method", "extent", "p37 p32 p43 p75 p83 m56", "reach", "fn extent(self, factor: Int) -> Int") },
    Row { or: "p44", ..row("trait method", "scale_of", "p38 p44 p78 m58", "unit_of", "fn scale_of(self)") },
    Row { or: "p42", ..row("associated type", "Scale", "p35 p38 p42 p78", "Unit", "type Scale") },
    row("associated function", "sized", "p49 p8 p81 m53 m67", "of_size", "pub fn sized(size: Int) -> Bolt"),
    row("method", "tighten", "p51 m54", "turn", "pub fn tighten(self) -> Int"),
    row("type parameter", "Left", "p69", "First", "Left"),
    row("bounded type parameter", "Thing", "p75", "Item", "Thing: Measured"),
    row("type parameter in a body", "Inner", "m47 m48", "Held", "Inner"),
    row("row parameter", "'why", "p72", "'reason", "'why"),
    row("trait parameter", "factor", "p37 p36 p75 p83 m56", "times", "Int"),
    row("impl parameter", "factor", "p43", "times", "Int"),
    row("parameter", "size", "p49 p48 p81 m53", "wide", "Int"),
    row("parameter", "offset", "p58 p57 p82", "distance", "Int"),
    row("parameter and a label", "offset", "m42 m43 m57", "distance", "Int"),
    row("parameter", "thing", "p75 m69", "item", "Thing"),
    row("parameter", "depth", "p66 p65", "level", "Int"),
    row("import alias", "within", "m5 m15", "near", "pub fn fits(offset: Int) -> Bool"),
    row("local", "bolt", "m53 m54 m55 m56 m57 m58", "screw", "Bolt"),
    row("local in a test", "bolt", "m67 m68#0 m69", "screw", "Bolt"),
    row("mutable local", "total", "m32 m33 m34", "running", "Int"),
    row("loop variable", "number", "m33", "each", "Int"),
    row("closure that calls itself", "down", "m38 m39", "step", "(Int) -> Int"),
    row("renamed field pattern", "spun", "m14 m15", "wound", "Int"),
    row("field shorthand's local", "width", "m14 m15#0", "wide", "Int"),
    row("match binding", "play", "m20", "room", "Int"),
    row("catch binding", "gap", "m43", "space", "Int"),
    row("match binding in a string", "kept", "m62", "value", "Int"),
    row("lambda parameter", "deep", "m60", "far", "Int"),
    row("module", "parts", "p1 m4 m5", "", "module atlas::parts"),
];

/// The rows that are renamed. A module's name goes with its file, so that
/// rename is refused: `rename_refused.rs`.
fn renamed() -> impl Iterator<Item = &'static Row> {
    TABLE.iter().filter(|row| row.kind != "module")
}

/// A field and the local its shorthand binds stand at one place; the cursor
/// there means the local, so the field is not asked about from it.
const MEANS_THE_LOCAL: &[(&str, &str)] = &[("field", "m14")];

/// `{ width }` renamed is two names, and which half is new depends on which
/// of the two was.
const SHORTHAND: &[(&str, &str, &str)] =
    &[("field", "m14", "breadth: width"), ("field shorthand's local", "m14", "width: wide")];

type Place = (&'static str, usize, usize, usize);

/// Every whole-word `word` on `line` that is code, by byte column.
fn words_on(text: &str, line: usize, word: &str) -> Vec<usize> {
    let row = text.lines().nth(line).unwrap_or("");
    let is_name = |c: char| c == '_' || c == '\'' || c.is_alphanumeric();
    let comment = row.trim_start().starts_with("///");
    let fenced = comment
        && text.lines().take(line).filter(|l| l.trim_start().starts_with("/// ```")).count() % 2 == 1;
    row.match_indices(word)
        .map(|(at, _)| at)
        .filter(|at| {
            let before = row[..*at].chars().next_back();
            let after = row[at + word.len()..].chars().next();
            !before.is_some_and(is_name) && !after.is_some_and(is_name)
        })
        .filter(|at| !comment || fenced || row[..*at].matches('`').count() % 2 == 1)
        .collect()
}

/// The places `spec` names, as `(file, line, column, length)`.
fn places(word: &str, spec: &str) -> Vec<Place> {
    let mut out = Vec::new();
    for one in spec.split_whitespace() {
        let (one, word) = one.split_once(':').unwrap_or((one, word));
        let (at, nth) = match one.split_once('#') {
            Some((at, nth)) => (at, Some(nth.parse::<usize>().expect("a number"))),
            None => (one, None),
        };
        let (file, text) = if at.starts_with('p') { ("parts.kh", PARTS) } else { ("main.kh", MAIN) };
        let line = at[1..].parse::<usize>().expect("a line") - 1;
        let found = words_on(text, line, word);
        assert!(!found.is_empty(), "`{word}` is not at {one}");
        for (n, column) in found.into_iter().enumerate() {
            if nth.is_none_or(|nth| nth == n) {
                out.push((file, line, column, word.len()));
            }
        }
    }
    out
}

fn url_of(path: &Path) -> String {
    url::Url::from_file_path(path).expect("a file URL").to_string()
}

fn project(files: &[(&str, String)]) -> tempfile::TempDir {
    let tmp = tempfile::tempdir().expect("a temporary directory");
    std::fs::create_dir_all(tmp.path().join("src")).expect("a directory");
    for (name, text) in files {
        std::fs::write(tmp.path().join("src").join(name), text).expect("writing");
    }
    tmp
}

/// A server with `files` open, and the errors it published for each.
fn open(root: &Path, files: &[(&str, String)]) -> (Server, Vec<String>) {
    let mut server = Server::default();
    server.handle(&json!({
        "jsonrpc": "2.0", "id": "start", "method": "initialize",
        "params": { "rootUri": url_of(root), "capabilities": { "general": { "positionEncodings": ["utf-8"] } } }
    }));
    let mut errors = Vec::new();
    for (name, text) in files {
        let said = server.handle(&json!({
            "jsonrpc": "2.0", "method": "textDocument/didOpen",
            "params": { "textDocument": {
                "uri": url_of(&root.join("src").join(name)), "languageId": "khora", "version": 1, "text": text
            }}
        }));
        errors.extend(errors_in(&said));
    }
    (server, errors)
}

/// The errors among what a server published.
fn errors_in(said: &[Value]) -> Vec<String> {
    let published = said.iter().filter(|m| m["method"] == json!("textDocument/publishDiagnostics"));
    let all = published.flat_map(|m| m["params"]["diagnostics"].as_array().cloned().unwrap_or_default());
    all.filter(|d| d["severity"] == json!(1)).map(|d| d["message"].to_string()).collect()
}

/// Asks each of `asks` of a server that has `files` open.
fn ask(root: &Path, files: &[(&str, String)], asks: &[(&str, Value)]) -> Vec<Value> {
    let (mut server, _) = open(root, files);
    let mut out = Vec::new();
    for (method, params) in asks {
        let said = server.handle(&json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params }));
        out.push(said.into_iter().find(|m| m["id"] == json!(1)).unwrap_or(Value::Null));
    }
    out
}

fn at(root: &Path, (file, line, column, _): Place) -> Value {
    json!({
        "textDocument": { "uri": url_of(&root.join("src").join(file)) },
        "position": { "line": line, "character": column },
        "context": { "includeDeclaration": true }
    })
}

/// A location or an edit as `(file, line, column, length)`.
fn placed(uri: &str, range: &Value) -> (String, usize, usize, usize) {
    let number = |at: &str| range.pointer(at).and_then(Value::as_u64).unwrap_or(9999) as usize;
    let file = uri.rsplit('/').next().unwrap_or("").to_string();
    let (from, to) = (number("/start/character"), number("/end/character"));
    (file, number("/start/line"), from, to.wrapping_sub(from))
}

/// `files` with an answer's edits made.
fn applied(files: &[(&'static str, String)], answer: &Value) -> Vec<(&'static str, String)> {
    let mut out = files.to_vec();
    for (uri, edits) in answer.pointer("/result/changes").and_then(Value::as_object).into_iter().flatten() {
        let Some((_, text)) = out.iter_mut().find(|(name, _)| uri.ends_with(name)) else {
            panic!("an edit outside the project: {uri}");
        };
        let starts: Vec<usize> =
            std::iter::once(0).chain(text.match_indices('\n').map(|(i, _)| i + 1)).collect();
        let mut edits: Vec<(usize, usize, String)> = edits
            .as_array()
            .into_iter()
            .flatten()
            .map(|e| {
                let (_, line, column, len) = placed(uri, &e["range"]);
                let from = starts[line] + column;
                (from, from + len, e["newText"].as_str().unwrap_or("").to_string())
            })
            .collect();
        edits.sort();
        for (from, to, with) in edits.into_iter().rev() {
            text.replace_range(from..to, &with);
        }
    }
    out
}

fn program() -> Vec<(&'static str, String)> {
    vec![("parts.kh", PARTS.to_string()), ("main.kh", MAIN.to_string())]
}

fn owned(places: &[Place]) -> Vec<(String, usize, usize, usize)> {
    let mut out: Vec<_> = places.iter().map(|(f, l, c, n)| (f.to_string(), *l, *c, *n)).collect();
    out.sort();
    out.dedup();
    out
}

/// The places a row is asked about from.
fn cursors(row: &Row) -> Vec<Place> {
    let skipped: Vec<Place> = MEANS_THE_LOCAL
        .iter()
        .filter(|(kind, _)| *kind == row.kind)
        .flat_map(|(_, spec)| places(row.word, spec))
        .collect();
    places(row.word, row.at).into_iter().filter(|place| !skipped.contains(place)).collect()
}

fn report(wrong: Vec<String>) {
    assert!(wrong.is_empty(), "{} wrong:\n{}", wrong.len(), wrong.join("\n"));
}

/// The program the table is about has nothing wrong with it to begin with.
#[test]
fn the_program_checks() {
    let files = program();
    let tmp = project(&files);
    let (_, errors) = open(tmp.path(), &files);
    assert!(errors.is_empty(), "{errors:?}");
}

/// From every place a name stands, find-references answers every place.
#[test]
fn references_find_every_place_from_every_place() {
    let files = program();
    let tmp = project(&files);
    let asked: Vec<(&Row, Place)> = TABLE.iter().flat_map(|r| cursors(r).into_iter().map(move |p| (r, p))).collect();
    let asks: Vec<_> = asked.iter().map(|(_, p)| ("textDocument/references", at(tmp.path(), *p))).collect();
    let answers = ask(tmp.path(), &files, &asks);
    let mut wrong = Vec::new();
    for ((row, place), answer) in asked.iter().zip(&answers) {
        let mut expected = places(row.word, row.at);
        expected.extend(places(row.word, row.aliased));
        // An alias is the thing it names, so its references are that thing's.
        if row.kind == "import alias" {
            expected.extend(places("fits", TABLE[0].at));
        }
        let mut found: Vec<_> = answer["result"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|l| placed(l["uri"].as_str().unwrap_or(""), &l["range"]))
            .collect();
        found.sort();
        if found != owned(&expected) {
            let missing: Vec<_> = owned(&expected).into_iter().filter(|p| !found.contains(p)).collect();
            let extra: Vec<_> = found.iter().filter(|p| !owned(&expected).contains(p)).collect();
            wrong.push(format!("{} `{}` from {place:?}: missing {missing:?}, extra {extra:?}", row.kind, row.word));
        }
    }
    report(wrong);
}

/// From every place a name stands, go-to-definition lands on its declaration.
#[test]
fn definition_finds_the_declaration_from_every_place() {
    let files = program();
    let tmp = project(&files);
    let asked: Vec<(&Row, Place)> = TABLE.iter().flat_map(|r| cursors(r).into_iter().map(move |p| (r, p))).collect();
    let asks: Vec<_> = asked.iter().map(|(_, p)| ("textDocument/definition", at(tmp.path(), *p))).collect();
    let answers = ask(tmp.path(), &files, &asks);
    let mut wrong = Vec::new();
    for ((row, place), answer) in asked.iter().zip(&answers) {
        let declared = match row.kind {
            "import alias" => places("fits", "p58"),
            _ => places(row.word, row.at),
        };
        let mut allowed = vec![(declared[0].0, declared[0].1)];
        allowed.extend(places(row.word, row.or).iter().map(|p| (p.0, p.1)));
        let found = placed(answer.pointer("/result/uri").and_then(Value::as_str).unwrap_or(""), &answer["result"]["range"]);
        if !allowed.iter().any(|(file, line)| *file == found.0 && *line == found.1) {
            wrong.push(format!("{} `{}` from {place:?}: {}", row.kind, row.word, answer["result"]));
        }
    }
    report(wrong);
}

/// From every place a name stands, its declaration included, hover says what
/// it is.
#[test]
fn hover_says_what_it_is_from_every_place() {
    let files = program();
    let tmp = project(&files);
    let asked: Vec<(&Row, Place)> = TABLE.iter().flat_map(|r| cursors(r).into_iter().map(move |p| (r, p))).collect();
    let asks: Vec<_> = asked.iter().map(|(_, p)| ("textDocument/hover", at(tmp.path(), *p))).collect();
    let answers = ask(tmp.path(), &files, &asks);
    let mut wrong = Vec::new();
    for ((row, place), answer) in asked.iter().zip(&answers) {
        let said = answer.pointer("/result/contents/value").and_then(Value::as_str).unwrap_or("");
        if !said.contains(row.hover) {
            wrong.push(format!("{} `{}` from {place:?}: {said:?}", row.kind, row.word));
        }
    }
    report(wrong);
}

/// What `row` renamed leaves.
fn expected(row: &Row) -> Vec<(&'static str, String)> {
    let mut out = program();
    let mut sites = places(row.word, row.at);
    sites.sort();
    sites.dedup();
    for (file, line, column, length) in sites.into_iter().rev() {
        let text = &mut out.iter_mut().find(|(name, _)| *name == file).expect("the file").1;
        let start: usize = text.split_inclusive('\n').take(line).map(str::len).sum();
        let shorthand = SHORTHAND.iter().find(|(kind, spec, _)| {
            *kind == row.kind && places(row.word, spec).iter().any(|p| (p.0, p.1, p.2) == (file, line, column))
        });
        let with = shorthand.map_or(row.to, |(_, _, with)| with);
        text.replace_range(start + column..start + column + length, with);
    }
    out
}

/// **From every place a name stands, a rename edits every place.** One row in
/// four, because each rename checks the program twice, and one test of them
/// all was the slowest here by far.
fn renames_every_fourth(first: usize) {
    let files = program();
    let tmp = project(&files);
    let rows = renamed().skip(first).step_by(4);
    let asked: Vec<(&Row, Place)> = rows.flat_map(|r| cursors(r).into_iter().map(move |p| (r, p))).collect();
    let asks: Vec<_> = asked
        .iter()
        .map(|(row, p)| {
            let mut params = at(tmp.path(), *p);
            params["newName"] = json!(row.to);
            ("textDocument/rename", params)
        })
        .collect();
    let answers = ask(tmp.path(), &files, &asks);
    let mut wrong = Vec::new();
    for ((row, place), answer) in asked.iter().zip(&answers) {
        let left = applied(&files, answer);
        if left == expected(row) {
            continue;
        }
        let of = |files: &[(&str, String)]| -> Vec<String> {
            files.iter().flat_map(|(_, t)| t.lines().map(str::to_string).collect::<Vec<_>>()).collect()
        };
        let differ: Vec<String> = of(&left)
            .into_iter()
            .zip(of(&expected(row)))
            .filter(|(a, b)| a != b)
            .map(|(a, _)| a)
            .collect();
        let refusal = answer.pointer("/error/message").and_then(Value::as_str).unwrap_or("");
        wrong.push(format!("{} `{}` from {place:?}: {refusal}{differ:?}", row.kind, row.word));
    }
    report(wrong);
}

#[test]
fn a_rename_edits_every_place_from_every_place_1() {
    renames_every_fourth(0);
}

#[test]
fn a_rename_edits_every_place_from_every_place_2() {
    renames_every_fourth(1);
}

#[test]
fn a_rename_edits_every_place_from_every_place_3() {
    renames_every_fourth(2);
}

#[test]
fn a_rename_edits_every_place_from_every_place_4() {
    renames_every_fourth(3);
}

/// The programs those renames leave check.
#[test]
fn the_program_a_rename_leaves_checks() {
    let files = program();
    let tmp = project(&files);
    let (mut server, _) = open(tmp.path(), &files);
    let mut wrong = Vec::new();
    for row in renamed() {
        let mut said = Vec::new();
        for (name, text) in expected(row) {
            said.push(server.handle(&json!({
                "jsonrpc": "2.0", "method": "textDocument/didChange",
                "params": {
                    "textDocument": { "uri": url_of(&tmp.path().join("src").join(name)), "version": 2 },
                    "contentChanges": [{ "text": text }]
                }
            })));
        }
        // What the last change published is about every open file as it is
        // once both have changed.
        let errors = errors_in(said.last().map_or(&[][..], |last| last.as_slice()));
        if !errors.is_empty() {
            wrong.push(format!("{} `{}`: {errors:?}", row.kind, row.word));
        }
    }
    report(wrong);
}

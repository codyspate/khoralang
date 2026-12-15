//! **No text the compiler shows a user names a file in this repository.**
//!
//! A message, a `--help` page or a generated header that says "see
//! `docs/design/ffi.md`" or "errata 35" points at something the reader cannot
//! open: an installed toolchain has no `docs/`, no `crates/` and no errata.
//! The citation either becomes the published page on khoralang.com or goes.
//!
//! Two halves, because the text comes from two places. Every `--help` page is
//! read from the built binary, subcommand by subcommand, which is where a
//! `///` on a clap item ends up. Every string literal in every crate's `src/`
//! is read from the source, which is where a diagnostic, a lint message or a
//! generated file's text is written. Comments are not read: a comment is for
//! the maintainer, and is where these citations belong.
//!
//! What it costs: a literal that names a repository path on purpose -- a test
//! fixture inside a `#[cfg(test)]` module, or a tool whose job is to read the
//! repository -- has to be skipped by name below, with its reason.

use std::path::{Path, PathBuf};
use std::process::Command;

/// What a reader cannot open, compared lowercased. `docs/` alone is not here:
/// `khora doc` writes to a `docs/api` directory of the user's own package.
const REPOSITORY: [&str; 7] =
    ["docs/design", "docs/roadmap", "docs/errata", "docs/llvm-setup", "crates/", ".github/", "errata"];

/// `roadmap` on its own, which is a word; the index is cited by number. And a
/// relative path to a Markdown file, `getting-started/installation.md`, which
/// names a file in the repository whatever directory it starts from.
fn cites(text: &str) -> Option<&'static str> {
    let lower = text.to_lowercase();
    if let Some(found) = REPOSITORY.iter().find(|p| lower.contains(*p)) {
        return Some(found);
    }
    let markdown = lower
        .split(|c: char| c.is_whitespace() || matches!(c, '`' | '"' | '(' | ')'))
        .map(|word| word.trim_end_matches(['.', ',', ';', ':']))
        .any(|word| word.contains('/') && word.ends_with(".md") && !word.starts_with("http"));
    if markdown {
        return Some("a path to a .md file");
    }
    let numbered = lower.match_indices("roadmap").any(|(at, word)| {
        let rest = lower[at + word.len()..].trim_start_matches(['`', ' ', '#']);
        rest.starts_with(|c: char| c.is_ascii_digit())
    });
    numbered.then_some("roadmap <number>")
}

/// Skipped on purpose, as `(file under crates/, a substring of the literal)`.
const ALLOWED: [(&str, &str, &str); 2] = [
    (
        "khora-mcp/src/tools.rs",
        "docs/",
        "the MCP server's `grammar` and `docs` tools read the repository's own files by design",
    ),
    (
        "khora-mcp/src/tools.rs",
        "errata",
        "the MCP server's design-note list names the `errata` note it can read",
    ),
];

fn repository() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).expect("a source directory").flatten() {
        let path = entry.path();
        if path.is_dir() {
            rust_files(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
}

/// Every string literal in `source` outside `#[cfg(test)]` items, with the
/// line it starts on.
///
/// A scanner rather than a parser: it knows line and block comments, plain and
/// raw strings, byte strings, and a `'` that opens a character literal rather
/// than a lifetime. Escapes are kept as written, which is enough to search.
///
/// A `#[cfg(test)]` item is skipped to its closing brace.
fn literals(source: &str) -> Vec<(usize, String)> {
    let chars: Vec<char> = source.chars().collect();
    let mut out = Vec::new();
    let mut line = 1;
    let mut i = 0;
    let mut skip_depth: Option<usize> = None;
    let mut depth = 0usize;
    let mut pending_test = false;
    while i < chars.len() {
        let c = chars[i];
        let next = chars.get(i + 1).copied();
        if c == '\n' {
            line += 1;
            i += 1;
            continue;
        }
        if c == '/' && next == Some('/') {
            while i < chars.len() && chars[i] != '\n' {
                i += 1;
            }
            continue;
        }
        if c == '/' && next == Some('*') {
            let mut nest = 0;
            while i < chars.len() {
                if chars[i] == '/' && chars.get(i + 1) == Some(&'*') {
                    nest += 1;
                    i += 2;
                } else if chars[i] == '*' && chars.get(i + 1) == Some(&'/') {
                    nest -= 1;
                    i += 2;
                    if nest == 0 {
                        break;
                    }
                } else {
                    if chars[i] == '\n' {
                        line += 1;
                    }
                    i += 1;
                }
            }
            continue;
        }
        if c == '#' && chars[i..].iter().collect::<String>().starts_with("#[cfg(test)]") {
            pending_test = true;
            i += "#[cfg(test)]".len();
            continue;
        }
        if c == '{' {
            depth += 1;
            if pending_test && skip_depth.is_none() {
                skip_depth = Some(depth);
            }
            pending_test = false;
            i += 1;
            continue;
        }
        if c == '}' {
            if skip_depth == Some(depth) {
                skip_depth = None;
            }
            depth = depth.saturating_sub(1);
            i += 1;
            continue;
        }
        if c == ';' && pending_test && skip_depth.is_none() {
            // `#[cfg(test)] use ..;` or `mod tests;`: an item with no body.
            pending_test = false;
        }
        // Raw strings: r"..", r#".."#, br"..".
        let raw_at = if c == 'r' { Some(i + 1) } else if c == 'b' && next == Some('r') { Some(i + 2) } else { None };
        if let Some(mut j) = raw_at {
            let ident_before = i > 0 && (chars[i - 1].is_alphanumeric() || chars[i - 1] == '_');
            let mut hashes = 0;
            while chars.get(j) == Some(&'#') {
                hashes += 1;
                j += 1;
            }
            if !ident_before && chars.get(j) == Some(&'"') {
                let start = line;
                let mut text = String::new();
                j += 1;
                let close: String = std::iter::once('"').chain(std::iter::repeat_n('#', hashes)).collect();
                while j < chars.len() && !chars[j..].iter().take(close.len()).copied().eq(close.chars()) {
                    if chars[j] == '\n' {
                        line += 1;
                    }
                    text.push(chars[j]);
                    j += 1;
                }
                if skip_depth.is_none() {
                    out.push((start, text));
                }
                i = j + close.len();
                continue;
            }
        }
        if c == '"' {
            let start = line;
            let mut text = String::new();
            i += 1;
            while i < chars.len() && chars[i] != '"' {
                if chars[i] == '\\' {
                    text.push(chars[i]);
                    i += 1;
                }
                if chars[i] == '\n' {
                    line += 1;
                }
                text.push(chars[i]);
                i += 1;
            }
            if skip_depth.is_none() {
                out.push((start, text));
            }
            i += 1;
            continue;
        }
        if c == '\'' {
            // A character literal is `'x'` or `'\..'`; anything else is a
            // lifetime or a label, and has no closing quote to look for.
            if next == Some('\\') {
                i += 2;
                while i < chars.len() && chars[i] != '\'' {
                    i += 1;
                }
                i += 1;
                continue;
            }
            if chars.get(i + 2) == Some(&'\'') {
                i += 3;
                continue;
            }
        }
        i += 1;
    }
    out
}

#[test]
fn no_string_literal_in_a_crate_names_a_repository_path() {
    let crates = repository().join("crates");
    let mut files = Vec::new();
    for entry in std::fs::read_dir(&crates).expect("crates/").flatten() {
        let src = entry.path().join("src");
        if src.is_dir() {
            rust_files(&src, &mut files);
        }
    }
    files.sort();
    assert!(files.len() > 100, "the walk found {} files; is this the repository?", files.len());
    let mut found = Vec::new();
    let mut used = vec![false; ALLOWED.len()];
    for file in &files {
        let relative = file.strip_prefix(&crates).expect("under crates/").to_string_lossy().replace('\\', "/");
        let source = std::fs::read_to_string(file).expect("readable source");
        for (line, text) in literals(&source) {
            let Some(what) = cites(&text) else { continue };
            let skip = ALLOWED
                .iter()
                .position(|(path, part, _)| relative == *path && text.to_lowercase().contains(part));
            match skip {
                Some(at) => used[at] = true,
                None => found.push(format!("crates/{relative}:{line}: {what} in {text:?}")),
            }
        }
    }
    assert!(found.is_empty(), "text a user reads names a repository path:\n{}", found.join("\n"));
    // A skip that matches nothing has outlived its literal.
    let stale: Vec<_> = ALLOWED
        .iter()
        .zip(&used)
        .filter(|(_, used)| !**used)
        .map(|((path, part, _), _)| format!("{path}: {part}"))
        .collect();
    assert!(stale.is_empty(), "skips that no longer match anything: {stale:?}");
}

/// The scanner reads what a literal holds and nothing a comment holds.
#[test]
fn the_scanner_reads_literals_and_skips_comments_and_tests() {
    let source = "// \"docs/design/a.md\"\n\
                  fn f<'a>(x: &'a str) -> char { let _ = \"crates/x\"; let _ = r#\"errata 3\"#; '\"' }\n\
                  /* \"docs/roadmap.md\" */\n\
                  #[cfg(test)]\nmod tests { fn g() { let _ = \"docs/design/t.md\"; } }\n\
                  fn h() { let _ = \"after\"; }\n";
    let found: Vec<String> = literals(source).into_iter().map(|(_, t)| t).collect();
    assert_eq!(found, ["crates/x", "errata 3", "after"]);
    assert_eq!(cites("see `docs/roadmap.md` 14.16"), Some("docs/roadmap"));
    assert_eq!(cites("Roadmap 14.26"), Some("roadmap <number>"));
    assert_eq!(cites("a roadmap of the work"), None);
    assert_eq!(cites("written to `docs/api`"), None);
    assert_eq!(cites("`getting-started/installation.md` documents it"), Some("a path to a .md file"));
    assert_eq!(cites("see https://example.com/a/b.md"), None);
    assert_eq!(cites("writes README.md"), None);
}

/// Every subcommand's names, from the `Commands:` section of a help page.
fn subcommands(help: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut inside = false;
    for line in help.lines() {
        if line.starts_with("Commands:") {
            inside = true;
            continue;
        }
        if inside {
            if line.trim().is_empty() || !line.starts_with("  ") {
                break;
            }
            if let Some(name) = line.split_whitespace().next() {
                if name != "help" {
                    out.push(name.to_string());
                }
            }
        }
    }
    out
}

/// `khora <path..> --help`, for every subcommand at every depth.
#[test]
fn no_help_page_names_a_repository_path() {
    let mut pending: Vec<Vec<String>> = vec![Vec::new()];
    let mut read = 0;
    let mut found = Vec::new();
    while let Some(path) = pending.pop() {
        let out = Command::new(env!("CARGO_BIN_EXE_khora"))
            .args(&path)
            .arg("--help")
            .env("NO_COLOR", "1")
            .output()
            .expect("running khora");
        let help = String::from_utf8_lossy(&out.stdout).into_owned();
        assert!(out.status.success(), "`khora {} --help` failed: {help}", path.join(" "));
        read += 1;
        for line in help.lines() {
            if let Some(what) = cites(line) {
                found.push(format!("khora {} --help: {what}: {}", path.join(" "), line.trim()));
            }
        }
        for sub in subcommands(&help) {
            let mut deeper = path.clone();
            deeper.push(sub);
            pending.push(deeper);
        }
    }
    assert!(read > 20, "read only {read} help pages");
    assert!(found.is_empty(), "help text names a repository path:\n{}", found.join("\n"));
}

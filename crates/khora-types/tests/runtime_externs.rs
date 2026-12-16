//! `extern fn khora_*` outside the standard library.
//!
//! **What these guard: a program binding a runtime symbol at a signature the
//! runtime does not have**, which compiles, links, and is undefined behavior
//! at every call. Only the symbols in `khora_types::runtime_externs`'s table
//! may be declared, and only as the runtime defines them; the last test holds
//! the table to the runtime's own `extern "C"` definitions.

use std::path::{Path, PathBuf};

use khora_db::{DependencyFiles, KhoraDatabase, SourceFile, SourceRoot};
use khora_types::runtime_externs::{RuntimeValue, RUNTIME_EXTERNS};

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

fn sources(dir: &Path, extension: &str, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).expect("the source directory should exist").flatten() {
        let path = entry.path();
        if path.is_dir() {
            sources(&path, extension, out);
        } else if path.extension().is_some_and(|e| e == extension) {
            out.push(path);
        }
    }
}

/// The diagnostics of `program`, compiled with `std` as a driver compiles it:
/// with the resolver's answer declared (here, no dependencies).
fn diagnostics(program: &str) -> Vec<String> {
    let mut paths = Vec::new();
    sources(&repo().join("std"), "kh", &mut paths);
    paths.sort();
    let db = KhoraDatabase::new();
    let mut files: Vec<SourceFile> = paths
        .iter()
        .map(|p| SourceFile::new(&db, p.clone(), std::fs::read_to_string(p).expect("readable")))
        .collect();
    let main = SourceFile::new(&db, PathBuf::from("/nowhere/app/src/main.kh"), program.to_string());
    files.push(main);
    SourceRoot::new(&db, files);
    DependencyFiles::new(&db, Vec::new());
    let found: Vec<String> =
        khora_types::diagnostics(&db, main).iter().map(|e| e.message.clone()).collect();
    // A message is one sentence on the reader's screen: a `\` left in the
    // source's line continuation shows up in it.
    assert!(found.iter().all(|m| !m.contains('\\') && !m.contains("  ")), "{found:#?}");
    found
}

fn program(declaration: &str) -> String {
    format!(
        "module app::main;\nimport std::core::{{print}};\n{declaration}\n\
         pub fn main() -> Int {{ print(\"ok\"); 0 }}\n"
    )
}

/// The documented leak check, the clock a package takes deadlines from,
/// and the foreign-job runner the plugin host package declares.
#[test]
fn the_table_s_symbols_declared_as_the_runtime_defines_them_check() {
    for declaration in [
        "extern fn khora_live_count() -> Int;",
        "extern fn khora_alloc_count() -> Int;",
        "extern fn khora_monotonic_millis() -> Int;",
        "extern fn khora_blocking_foreign_in(pool: Ptr, pool_len: Int, threads: Int, abandon: Int, job: Ptr) -> Int;",
    ] {
        let found = diagnostics(&program(declaration));
        assert!(found.is_empty(), "{declaration}: {found:#?}");
    }
}

/// A table symbol at another signature: refused, showing the right one.
#[test]
fn a_runtime_symbol_at_another_signature_is_refused_with_the_runtime_s() {
    let found = diagnostics(&program("extern fn khora_live_count(label: Int) -> Int;"));
    assert_eq!(found.len(), 1, "{found:#?}");
    assert!(
        found[0].contains("`khora_live_count` is the runtime's")
            && found[0].contains("`extern fn khora_live_count() -> Int`"),
        "{found:#?}"
    );
    let found = diagnostics(&program("extern fn khora_monotonic_millis() -> I32;"));
    assert_eq!(found.len(), 1, "{found:#?}");
    // The plugin host's runner with the pool's length dropped: refused,
    // showing the runtime's five parameters.
    let found = diagnostics(&program("extern fn khora_blocking_foreign_in(pool: Ptr, threads: Int, abandon: Int, job: Ptr) -> Int;"));
    assert_eq!(found.len(), 1, "{found:#?}");
    assert!(found[0].contains("`extern fn khora_blocking_foreign_in(_: Ptr, _: Int, _: Int, _: Int, _: Ptr) -> Int`"), "{found:#?}");
}

/// A runtime symbol a program may not declare, and a made-up one with the
/// prefix: both refused, by name.
#[test]
fn a_khora_symbol_not_in_the_table_is_refused() {
    for (declaration, name) in [
        ("extern fn khora_cancel();", "khora_cancel"),
        ("extern fn khora_add(left: Int, right: Int) -> Int;", "khora_add"),
    ] {
        let found = diagnostics(&program(declaration));
        assert_eq!(found.len(), 1, "{declaration}: {found:#?}");
        assert!(
            found[0].contains(&format!("`{name}` starts with `khora_`"))
                && found[0].contains("`khora_live_count`"),
            "{found:#?}"
        );
    }
}

/// A program exporting a function under the runtime's prefix -- even a name
/// the table lists, which would replace the runtime's own symbol.
#[test]
fn a_program_cannot_export_a_khora_symbol() {
    for declaration in [
        "pub extern fn khora_answer() -> Int { 42 }",
        "pub extern fn khora_live_count() -> Int { 0 }",
    ] {
        let found = diagnostics(&program(declaration));
        assert!(
            found.iter().any(|m| m.contains("cannot export a function under it")),
            "{declaration}: {found:#?}"
        );
    }
}

/// Another prefix is the program's own C function, as it always was.
#[test]
fn a_c_function_of_the_program_s_own_checks() {
    let found = diagnostics(&program("extern fn mylib_add(left: Int, right: Int) -> Int;"));
    assert!(found.is_empty(), "{found:#?}");
}

/// Whether `rust` -- a parameter or return type as the runtime's source
/// spells it -- is what the runtime has to use for `value`.
///
/// **Any raw pointer is a `Ptr`**: `*const ForeignJob`, `*mut u8` and
/// `*mut c_void` are one address across the C ABI. An integer is not, and
/// neither is a reference or a `usize`, which is how the check still fails
/// on a pointer turned into a number or the reverse.
fn spells(value: RuntimeValue, rust: &str) -> bool {
    let rust = rust.trim();
    match value {
        RuntimeValue::Int => rust == "i64",
        RuntimeValue::Ptr => rust.starts_with("*const ") || rust.starts_with("*mut "),
    }
}

/// The pointer spellings `spells` accepts and the near misses it refuses,
/// so the rule a future `Ptr` row relies on is tested before one exists.
#[test]
fn any_raw_pointer_spells_a_ptr_and_nothing_else_does() {
    for rust in ["*const ForeignJob", "*mut u8", "*mut c_void", "*const u8", "*mut i64"] {
        assert!(spells(RuntimeValue::Ptr, rust), "{rust}");
        assert!(!spells(RuntimeValue::Int, rust), "{rust} is not an Int");
    }
    for rust in ["i64", "usize", "&u8", "u64", "Option<*mut u8>"] {
        assert!(!spells(RuntimeValue::Ptr, rust), "{rust} is not a Ptr");
    }
}

/// **A pointer-versus-integer mismatch fails the sync check**, in both
/// directions: the check reads a definition against a row exactly as
/// `every_table_entry_is_the_runtime_s_definition` does.
#[test]
fn the_sync_check_refuses_a_pointer_where_the_table_says_int_and_back() {
    let pointer = "pub extern \"C\" fn khora_blocking_foreign(job: *const ForeignJob) -> i64 {";
    let number = "pub extern \"C\" fn khora_blocking_foreign(job: i64) -> i64 {";
    let row = |params: &'static [RuntimeValue]| khora_types::runtime_externs::RuntimeExtern {
        name: "khora_blocking_foreign",
        params,
        ret: Some(RuntimeValue::Int),
    };
    assert_eq!(disagreements(&row(&[RuntimeValue::Ptr]), pointer), Some(Vec::new()));
    assert_eq!(disagreements(&row(&[RuntimeValue::Ptr]), number).map(|d| d.len()), Some(1));
    assert_eq!(disagreements(&row(&[RuntimeValue::Int]), pointer).map(|d| d.len()), Some(1));
}

/// What disagrees between `entry` and every definition of its symbol in
/// `source`, or `None` when `source` defines no such symbol.
fn disagreements(
    entry: &khora_types::runtime_externs::RuntimeExtern,
    source: &str,
) -> Option<Vec<String>> {
    let needle = format!("extern \"C\" fn {}(", entry.name);
    let mut rest = source;
    let mut seen = false;
    let mut out = Vec::new();
    while let Some(at) = rest.find(&needle) {
        seen = true;
        let after = &rest[at + needle.len()..];
        let close = after.find(')').expect("a parameter list ends");
        let params: Vec<&str> = after[..close]
            .split(',')
            .map(str::trim)
            .filter(|p| !p.is_empty())
            .map(|p| p.split_once(':').map_or(p, |(_, ty)| ty).trim())
            .collect();
        let ret = after[close + 1..]
            .trim_start()
            .strip_prefix("->")
            .map(|r| r.trim_start().split('{').next().unwrap_or("").trim().to_string());
        if params.len() != entry.params.len()
            || params.iter().zip(entry.params).any(|(rust, value)| !spells(*value, rust))
        {
            out.push(format!("parameters {params:?} against {:?}", entry.params));
        }
        let ret_ok = match (entry.ret, ret.as_deref()) {
            (None, None) => true,
            (Some(value), Some(rust)) => spells(value, rust),
            _ => false,
        };
        if !ret_ok {
            out.push(format!("return {ret:?} against {:?}", entry.ret));
        }
        rest = &after[close..];
    }
    seen.then_some(out)
}

/// **Each table entry is the runtime's actual definition.** Read from
/// `khora-rt`'s source: every `extern "C" fn` of that name, in every file and
/// under every `cfg`, has the table's parameters and return. Renaming one,
/// adding a parameter, or changing `i64` to `usize` fails here, before a
/// program declaring the old shape reaches a call.
#[test]
fn every_table_entry_is_the_runtime_s_definition() {
    let mut files = Vec::new();
    sources(&repo().join("crates").join("khora-rt").join("src"), "rs", &mut files);
    for entry in RUNTIME_EXTERNS {
        let mut seen = false;
        for file in &files {
            let text = std::fs::read_to_string(file).expect("readable");
            if let Some(wrong) = disagreements(&entry, &text) {
                seen = true;
                assert!(
                    wrong.is_empty(),
                    "{} in {}: the runtime's definition and the table disagree: {wrong:?}",
                    entry.name,
                    file.display()
                );
            }
        }
        assert!(seen, "the runtime defines no `extern \"C\" fn {}`", entry.name);
    }
}

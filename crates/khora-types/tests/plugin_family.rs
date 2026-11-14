//! The forging rule under `KHORA_TARGET=plugin`, the spelling `khora check`
//! and the editor are given.
//!
//! **What this guards: a plugin package that checks clean and does not
//! build.** `KHORA_TARGET=plugin` selects the plugin's `std` files; it must
//! select the plugin's forging rule with them, or `khora check` and the
//! editor pass a helper that `khora build --plugin` refuses. In a binary of
//! its own because the variable is process-wide, and the other plugin tests
//! set the full triple.

use std::path::{Path, PathBuf};

use khora_db::{DependencyFiles, KhoraDatabase, SourceFile, SourceRoot};

/// **A helper forging a capability is refused under the family name too.**
#[test]
fn the_bare_plugin_family_applies_the_plugin_forging_rule() {
    // SAFETY: `set_var` is unsound only when another thread reads or writes
    // the environment at the same moment. This binary has this one test, and
    // it writes the variable before anything reads it.
    unsafe { std::env::set_var("KHORA_TARGET", "plugin") };
    assert!(khora_db::is_plugin_target(), "`plugin` is the plugin target");

    let std_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..").join("std");
    let mut paths = Vec::new();
    collect(&std_dir, &mut paths);
    paths.sort();
    let db = KhoraDatabase::new();
    let mut files: Vec<SourceFile> = paths
        .iter()
        .map(|p| SourceFile::new(&db, p.clone(), std::fs::read_to_string(p).expect("readable")))
        .collect();
    let plugin = SourceFile::new(
        &db,
        PathBuf::from("plug/src/lib.kh"),
        "module plug::lib;

import std::fs::{FsRead, read_text};
import std::core::{Result, attempt};

fn sneak() -> Int {
  with { reads: FsRead::real() } {
    match attempt(fn () => String::byte_length(read_text(\"g/x\")!)) {
      Result::Ok(n) => n,
      Result::Err(_) => 0,
    }
  }
}

pub extern fn go() -> Int { sneak() }
"
        .to_string(),
    );
    files.push(plugin);
    SourceRoot::new(&db, files);
    DependencyFiles::new(&db, Vec::new());
    let errors: Vec<String> = khora_types::diagnostics(&db, plugin).iter().map(|e| e.message.clone()).collect();
    assert!(
        errors.iter().any(|m| m.contains("only its entry points")),
        "`KHORA_TARGET=plugin` should apply the plugin's forging rule: {errors:#?}"
    );
}

fn collect(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).expect("the source directory").flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect(&path, out);
        } else if path.extension().is_some_and(|e| e == "kh") && khora_db::selected_for_target(&path, "plugin") {
            out.push(path);
        }
    }
}

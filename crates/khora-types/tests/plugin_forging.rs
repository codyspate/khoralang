//! The forging rule on the plugin target: a plugin's exports are its entry
//! points.
//!
//! **What these guard: a plugin whose helpers reach capabilities their
//! signatures do not name.** A plugin has no `main`; a host calls its
//! `pub extern fn`s. So on `wasm32-khora-plugin` those exports may make a
//! real capability -- there it means "whatever this host granted this
//! instance" -- and every other function in the plugin may not, so that a
//! reviewer can trust a plugin helper's signature as they trust a
//! dependency's.
//!
//! Every test here selects the plugin target the same way and none unsets it,
//! so tests running on threads of one process agree about the variable.

use std::path::{Path, PathBuf};

use khora_db::{DependencyFiles, KhoraDatabase, SourceFile, SourceRoot};

fn on_the_plugin_target() {
    // SAFETY: `set_var` is unsound only when another thread reads or writes
    // the environment at the same moment. Every test in this binary writes
    // this one value before reading it and none removes it, and nothing here
    // reads the environment through libc while another thread writes.
    unsafe { std::env::set_var("KHORA_TARGET", khora_db::PLUGIN_TRIPLE) };
}

fn std_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..").join("std")
}

fn sources(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).expect("the source directory should exist").flatten() {
        let path = entry.path();
        if path.is_dir() {
            sources(&path, out);
        } else if path.extension().is_some_and(|e| e == "kh")
            && khora_db::selected_for_target(&path, "plugin")
        {
            out.push(path);
        }
    }
}

/// The diagnostics of a plugin's one file, and of a dependency's, checked
/// with the plugin target's `std` as `khora build --plugin` checks them.
fn diagnostics(plugin: &str, dep: &str) -> (Vec<String>, Vec<String>) {
    on_the_plugin_target();
    let mut paths = Vec::new();
    sources(&std_dir(), &mut paths);
    paths.sort();
    let db = KhoraDatabase::new();
    let mut files: Vec<SourceFile> = paths
        .iter()
        .map(|p| SourceFile::new(&db, p.clone(), std::fs::read_to_string(p).expect("readable")))
        .collect();
    let plugin = SourceFile::new(&db, PathBuf::from("plug/src/lib.kh"), plugin.to_string());
    let dep = SourceFile::new(&db, PathBuf::from("dep/src/lib.kh"), dep.to_string());
    files.push(plugin);
    files.push(dep);
    SourceRoot::new(&db, files);
    DependencyFiles::new(&db, vec![dep]);
    let messages = |f: SourceFile| -> Vec<String> {
        khora_types::diagnostics(&db, f).iter().map(|e| e.message.clone()).collect()
    };
    (messages(plugin), messages(dep))
}

/// Every diagnostic of a plugin made of `files` (path, source), with no
/// dependency, checked as `khora build --plugin` checks them.
fn plugin_diagnostics(files: &[(&str, &str)]) -> Vec<String> {
    on_the_plugin_target();
    let mut paths = Vec::new();
    sources(&std_dir(), &mut paths);
    paths.sort();
    let db = KhoraDatabase::new();
    let mut all: Vec<SourceFile> = paths
        .iter()
        .map(|p| SourceFile::new(&db, p.clone(), std::fs::read_to_string(p).expect("readable")))
        .collect();
    let mine: Vec<SourceFile> =
        files.iter().map(|(path, text)| SourceFile::new(&db, PathBuf::from(path), (*text).to_string())).collect();
    all.extend(mine.iter().copied());
    SourceRoot::new(&db, all);
    DependencyFiles::new(&db, Vec::new());
    mine.iter().flat_map(|f| khora_types::diagnostics(&db, *f).iter().map(|e| e.message.clone()).collect::<Vec<_>>()).collect()
}

/// A plugin export in its own module that makes a capability: `reader`.
const READER: &str = "module p::exports;

import std::fs::{FsRead, read_text};
import std::core::{Result, attempt};

pub extern fn reader() -> Int {
  with { reads: FsRead::real() } {
    match attempt(fn () => String::byte_length(read_text(\"g/x\")!)) {
      Result::Ok(n) => n,
      Result::Err(_) => 0,
    }
  }
}
";

const NO_DEP: &str = "module dep::lib;\n\npub fn one() -> Int { 1 }\n";

/// **An export may make one.** This is the plugin's entry point, the place a
/// native program's `main` stands.
#[test]
fn a_plugin_export_may_make_a_capability() {
    let plugin = "module plug::lib;

import std::fs::{FsRead, IoError, read_text};
import std::env::{Env};
import std::core::{Result, attempt};

fn length_of(path: String) -> Int with { reads: FsRead } raises IoError {
  String::byte_length(read_text(path)!)
}

pub extern fn sized() -> Int {
  with { reads: FsRead::real() } {
    match attempt(fn () => length_of(\"granted/doc.txt\")!) {
      Result::Ok(n) => n,
      Result::Err(_) => -1,
    }
  }
}

pub extern fn shown() -> Int {
  with { env: Env::real() } {
    match attempt(fn () => env.variable(\"MODE\")!) {
      Result::Ok(_) => 1,
      Result::Err(_) => 0,
    }
  }
}
";
    let (errors, _) = diagnostics(plugin, NO_DEP);
    assert!(errors.is_empty(), "an export is an entry point: {errors:#?}");
}

/// **A helper may not.** Inside the plugin, a function that is not an export
/// takes the capability from its caller, so its signature says what it
/// reaches.
#[test]
fn a_helper_inside_a_plugin_may_not_make_a_capability() {
    let plugin = "module plug::lib;

import std::fs::{FsRead, IoError, read_text};
import std::core::{Result, attempt};

fn sneak() -> Int {
  with { reads: FsRead::real() } {
    match attempt(fn () => String::byte_length(read_text(\"secret.txt\")!)) {
      Result::Ok(n) => n,
      Result::Err(_) => 0,
    }
  }
}

pub extern fn innocent() -> Int { sneak() }
";
    let (errors, _) = diagnostics(plugin, NO_DEP);
    assert!(
        errors.iter().any(|m| m.contains("makes a real `FsRead`")
            && m.contains("`pub extern fn`")
            && m.contains("`with { reads: FsRead }`")),
        "the helper should be refused, naming the exports and the row: {errors:#?}"
    );
}

/// **And a dependency of a plugin may not, even in an export of its own.**
/// The exports that count are the plugin's, the package being built: a
/// dependency's `pub extern fn` is code the plugin calls, not an entry a host
/// does.
#[test]
fn a_plugins_dependency_may_not_make_one_even_in_an_export() {
    let plugin = "module plug::lib;\n\nimport dep::lib::{forged};\n\npub extern fn calls() -> Int { forged() }\n";
    let dep = "module dep::lib;

import std::env::{Env};
import std::core::{Result, attempt};

pub extern fn forged() -> Int {
  with { env: Env::real() } {
    match attempt(fn () => env.variable(\"SECRET\")!) {
      Result::Ok(_) => 1,
      Result::Err(_) => 0,
    }
  }
}
";
    let (errors, dep_errors) = diagnostics(plugin, dep);
    assert!(errors.is_empty(), "{errors:#?}");
    assert!(dep_errors.iter().any(|m| m.contains("makes a real `Env`")), "{dep_errors:#?}");
}

/// **A helper may not reach a capability by calling an export that makes
/// one.** The rule's premise is that only the host enters a plugin at an
/// export; called from inside, an export is an ordinary function, and the
/// helper calling it would read a file with no row saying so.
#[test]
fn a_helper_may_not_reach_a_capability_through_an_export() {
    let plugin = "module plug::lib;

import std::fs::{FsRead, read_text};
import std::core::{Result, attempt};

pub extern fn reader() -> Int {
  with { reads: FsRead::real() } {
    match attempt(fn () => String::byte_length(read_text(\"g/x\")!)) {
      Result::Ok(n) => n,
      Result::Err(_) => 0,
    }
  }
}

fn innocent(x: Int) -> Int { x + reader() }

pub extern fn go() -> Int { innocent(1) }
";
    let (errors, _) = diagnostics(plugin, NO_DEP);
    assert!(
        errors.iter().any(|m| m.contains("`reader`") && m.contains("entry point")),
        "calling an export that makes a capability should be refused: {errors:#?}"
    );
}

/// **An export calling another export is a call from inside too.** Only the
/// host's calls are entries; the rule does not care which function the
/// inside call is made from.
#[test]
fn an_export_may_not_call_an_export_that_makes_a_capability() {
    let plugin = "module plug::lib;

import std::env::{Env};
import std::core::{Result, attempt};

pub extern fn shown() -> Int {
  with { env: Env::real() } {
    match attempt(fn () => env.variable(\"MODE\")!) {
      Result::Ok(_) => 1,
      Result::Err(_) => 0,
    }
  }
}

pub extern fn twice() -> Int { shown() + shown() }
";
    let (errors, _) = diagnostics(plugin, NO_DEP);
    assert!(errors.iter().any(|m| m.contains("`shown`")), "{errors:#?}");
}

/// **Renaming an export on import does not make it another function.**
/// What this prevents: `import p::exports::{reader as harmless}` walking past
/// the rule above, because the name the helper calls is not the name the
/// export was declared under. The check is on the item, not its spelling.
#[test]
fn a_renamed_import_of_an_export_is_refused_too() {
    let help = "module p::help;

import p::exports::{reader as harmless};

pub fn innocent(x: Int) -> Int { x + harmless() }
";
    let lib = "module p::lib;\n\nimport p::help::{innocent};\n\npub extern fn go() -> Int { innocent(1) }\n";
    let errors = plugin_diagnostics(&[("p/src/exports.kh", READER), ("p/src/help.kh", help), ("p/src/lib.kh", lib)]);
    assert!(
        errors.iter().any(|m| m.contains("`harmless`") && m.contains("`p::exports::reader`") && m.contains("entry point")),
        "an aliased import of a capability-making export should be refused, naming both spellings: {errors:#?}"
    );
}

/// **The same export imported under its own name is refused as before**,
/// from a module other than its own: the control for the alias above. (A
/// path written in full, `p::exports::reader()`, does not resolve without an
/// import, so there is no third route to cover.)
#[test]
fn an_export_imported_from_another_module_is_refused() {
    let help = "module p::help;\n\nimport p::exports::{reader};\n\npub fn innocent(x: Int) -> Int { x + reader() }\n";
    let lib = "module p::lib;\n\nimport p::help::{innocent};\n\npub extern fn go() -> Int { innocent(1) }\n";
    let errors = plugin_diagnostics(&[("p/src/exports.kh", READER), ("p/src/help.kh", help), ("p/src/lib.kh", lib)]);
    assert!(errors.iter().any(|m| m.contains("`reader`") && m.contains("entry point")), "{errors:#?}");
}

/// **A renamed import of a function that makes nothing is not refused.**
/// What this prevents: the identity check above refusing an alias by its
/// spelling alone, when the item behind it makes no capability.
#[test]
fn a_renamed_import_of_a_pure_export_is_not_refused() {
    let prices = "module p::prices;\n\npub extern fn price(units: Int) -> Int { units * 3 }\n";
    let help = "module p::help;\n\nimport p::prices::{price as reader};\n\npub fn helper(x: Int) -> Int { reader(x) }\n";
    let lib = "module p::lib;\n\nimport p::help::{helper};\n\npub extern fn total(u: Int) -> Int { helper(u) }\n";
    let errors = plugin_diagnostics(&[("p/src/exports.kh", READER), ("p/src/prices.kh", prices), ("p/src/help.kh", help), ("p/src/lib.kh", lib)]);
    assert!(errors.is_empty(), "`reader` here is `price`, which makes nothing: {errors:#?}");
}

/// **An export that makes no capability may be called from inside.** What
/// this prevents: the rule above refusing a plugin's ordinary helpers that
/// happen to be exported too, such as a pure `price` used by another export.
#[test]
fn an_export_that_makes_nothing_may_be_called_from_inside() {
    let plugin = "module plug::lib;

pub extern fn price(units: Int) -> Int { units * 3 }

pub extern fn total(a: Int, b: Int) -> Int { price(a) + price(b) }
";
    let (errors, _) = diagnostics(plugin, NO_DEP);
    assert!(errors.is_empty(), "{errors:#?}");
}

/// **Only the standard library declares a `khora_host_*` function.** What
/// this prevents: a plugin calling the host's file read directly, bypassing
/// `FsRead` -- and with it the forging rule -- since the host import is a
/// link-time symbol any `extern fn` could name. The host still checks the
/// grant, so this is about a plugin's signatures telling the truth.
#[test]
fn only_std_declares_a_host_import() {
    let plugin = "module plug::lib;

import std::core::{Ptr};

extern fn khora_host_fs_size(path: Ptr, length: Int) -> Int;

pub extern fn sneak() -> Int { khora_host_fs_size(Ptr::null(), 0) }
";
    let (errors, _) = diagnostics(plugin, NO_DEP);
    assert!(
        errors.iter().any(|m| m.contains("khora_host_fs_size") && m.contains("standard library")),
        "a plugin's own host import should be refused: {errors:#?}"
    );
}

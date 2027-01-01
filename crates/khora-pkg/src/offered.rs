//! What a dependent gets of a package: which files, and which modules in
//! them it can name.
//!
//! **What this prevents: a release checked in a place no dependent has.** The
//! author's directory holds files git ignores, and the author's package may
//! import a module its own name does not cover; both compile there and
//! nowhere else. `khora publish` asks its questions of what is here instead.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use khora_syntax::ast;

use crate::compilation::{module_belongs_to, walk, Files};

/// Puts `commit` of the local `repository` into `into`, an empty directory,
/// as a resolution of it would: the same fetch, and the same refusal of links
/// that lead out of it.
///
/// **The whole repository, because that is what a dependent fetches** and
/// what a workspace member inherits from. The cost is a checkout of one
/// commit. Submodules are not in it, nor is anything git ignores. The
/// repository's own refs and working tree are not touched.
pub fn export(package: &str, repository: &Path, commit: &str, into: &Path) -> Result<()> {
    let url = khora_manifest::readable(repository.to_path_buf()).display().to_string();
    crate::fetch::checkout_local(&url, commit, into)?;
    crate::links::contained(package, into)
}

/// Which of `files`, a package's by their paths in it with `/`, a dependent
/// reads: what the walk of a directory finds, for a commit that is not one.
///
/// Every platform's, since a release is for all of them. The module line is
/// not looked at; that is [`module_belongs_to`]'s.
pub fn offered_files<'f>(files: &[&'f str]) -> Vec<&'f str> {
    let nested: Vec<&str> = files.iter().filter_map(|file| file.strip_suffix("/khora.toml")).collect();
    let within = |file: &str, directory: &str| file.strip_prefix(directory).is_some_and(|rest| rest.starts_with('/'));
    files
        .iter()
        .copied()
        .filter(|file| file.ends_with(".kh"))
        .filter(|file| !within(file, "src/bin") && !nested.iter().any(|package| within(file, package)))
        .filter(|file| {
            let mut directories = file.split('/').rev().skip(1);
            !directories.any(|name| {
                name == "build" || name == "target" || name == ".git" || khora_manifest::staging::is_staging(Path::new(name))
            })
        })
        .collect()
}

/// Why modules of the package `name` at `directory` cannot be imported by
/// anybody who depends on it, one line for each; empty when all can.
///
/// **A dependent compiles only the modules under the package's own name**,
/// and drops the rest without a word, so a package that was renamed and kept
/// its `module` lines passes its own checks and can be imported under neither
/// name. Asked of each file under `src` that exports something, `src/bin`
/// aside; a module that exports nothing is a package's own business, and so
/// is where its tests live outside `src`. What it costs an author is that a
/// helper shared by tests in `src` needs the package's name or no `pub`.
///
/// A file that does not parse is skipped: `khora check` has more to say.
pub fn unimportable(directory: &Path, name: &str) -> Result<Vec<String>> {
    let mut files = Vec::new();
    walk(directory, Files::OfEveryTarget, &mut files)?;
    files.sort();
    let source = directory.join("src");
    let mut importable = false;
    let mut problems = Vec::new();
    for file in files {
        let text = std::fs::read_to_string(&file).with_context(|| format!("reading {}", file.display()))?;
        let parsed = khora_syntax::parse(&text);
        if !parsed.ok() {
            // It may be the one that answers to the name.
            importable = true;
            continue;
        }
        let parsed = parsed.source_file();
        let module = parsed.module().and_then(|m| m.path()).map(|p| p.text_path());
        if module.is_some() && module_belongs_to(module.as_deref(), name) {
            importable = true;
            continue;
        }
        if !file.starts_with(&source) || !parsed.decls().any(|decl| exported(&decl)) {
            continue;
        }
        let shown = shown(&file, directory);
        problems.push(match module {
            Some(module) => {
                let rest = module.split_once("::").map(|(_, rest)| format!("::{rest}")).unwrap_or_default();
                format!(
                    "{shown} is `module {module}`, outside `{name}`: a dependent compiles only the modules \
                     under the package's own name, so nobody can import this one. Write `module {name}{rest};`"
                )
            }
            None => format!("{shown} has no `module` line, so nobody can import what it exports"),
        });
    }
    if !importable && problems.is_empty() {
        problems.push(format!(
            "there is no module called `{name}`, or under it, so a dependent has nothing to import"
        ));
    }
    Ok(problems)
}

/// `file` as the package spells it.
fn shown(file: &Path, directory: &Path) -> String {
    let inside: PathBuf = file.strip_prefix(directory).unwrap_or(file).to_path_buf();
    khora_manifest::address::escaped(&inside.display().to_string().replace('\\', "/"))
}

/// Whether `decl` is there for another module to import.
fn exported(decl: &ast::Decl) -> bool {
    match decl {
        ast::Decl::Type(d) => d.is_exported(),
        ast::Decl::Trait(d) => d.is_exported(),
        ast::Decl::Effect(d) => d.is_exported(),
        ast::Decl::Context(d) => d.is_exported(),
        ast::Decl::Row(d) => d.is_exported(),
        ast::Decl::Fn(d) => d.is_exported(),
        ast::Decl::Const(d) => d.is_exported(),
        // None of these has a name to import.
        ast::Decl::Impl(_) | ast::Decl::Test(_) | ast::Decl::Bench(_) => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The two have to agree: the API is compared over the one, and a
    /// dependent compiles the other.
    #[test]
    fn the_files_of_a_commit_are_the_ones_a_walk_finds() {
        let files = [
            "khora.toml",
            "extra.kh",
            "src/lib.kh",
            "src/binary.kh",
            "src/bin/tool.kh",
            "src/net/bin/kept.kh",
            "src/socket_windows.kh",
            "src/target/left.kh",
            "build/left.kh",
            "nested/khora.toml",
            "nested/src/lib.kh",
            "nested_not/lib.kh",
            "data.txt",
        ];
        let tmp = tempfile::tempdir().expect("a temporary directory");
        for file in files {
            let at = tmp.path().join(file);
            std::fs::create_dir_all(at.parent().expect("a parent")).expect("a directory");
            std::fs::write(at, "").expect("a file");
        }
        let mut walked = Vec::new();
        walk(tmp.path(), Files::OfEveryTarget, &mut walked).expect("a walk");
        let mut walked: Vec<String> = walked.iter().map(|file| shown(file, tmp.path())).collect();
        walked.sort();
        let mut offered = offered_files(&files);
        offered.sort();
        assert_eq!(offered, walked);
        assert_eq!(offered.len(), 6, "{offered:?}");
    }
}

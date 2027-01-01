//! The `khora.toml` project manifest.
//!
//! One file configures the whole toolchain: package identity, the OS
//! capabilities the package may ask for, formatter and lint settings,
//! dependencies, the sandboxed WASM build plugin, and the task DAG. The format
//! is specified in `docs/project.md` §4.1.
//!
//! Reading a manifest is deliberately hard to fail. A key this toolchain does
//! not recognize produces a [`Warning`] and the parse continues, because the
//! format will keep growing and a manifest written against a newer toolchain
//! has to stay buildable by an older one -- the alternative is a lockstep
//! upgrade across every consumer of a package. Only TOML that does not parse,
//! or a known key holding the wrong kind of value, is fatal.
//!
//! ```
//! use khora_manifest::{LintLevel, Manifest};
//!
//! let parsed = Manifest::parse(
//!     r#"
//!     [package]
//!     name = "risk_analyzer"
//!     version = "0.1.0"
//!
//!     [lints]
//!     unused-capabilities = "deny"
//!     "#,
//! )
//! .expect("a well-formed manifest");
//!
//! assert!(parsed.warnings.is_empty());
//! assert_eq!(parsed.manifest.lints["unused-capabilities"].level, Some(LintLevel::Deny));
//! ```
//!
//! Positions survive parsing, so a driver can report against the source:
//!
//! ```
//! use khora_manifest::Manifest;
//!
//! let error = Manifest::parse("[package]\nname = 12\n").expect_err("name is not a string");
//! assert_eq!(error.location().map(|at| (at.line, at.column)), Some((2, 8)));
//! assert!(error.with_file("khora.toml").to_string().starts_with("khora.toml:2:8: "));
//! ```

#![deny(missing_docs)]

use std::path::Path;

pub mod address;
mod audit;
mod denial;
mod error;
pub(crate) mod inherit;
mod model;
mod policy;
pub mod requirement;
pub mod saving;
mod semver;
pub mod staging;
mod warning;
mod workspace;

pub use crate::denial::{Denial, Grant, Outright};
pub use crate::error::{Location, ManifestError};
pub use crate::model::{
    Build, Category, Default_, Dependency, Fmt, FsGrants, IndentStyle, Lint, LintLevel, Lints, Manifest, Package, Permissions, Policy, Task, Toolchain, WorkspacePackage, granted_host, granted_listen, granted_name, granted_path, package_name_problem,
};
pub use crate::requirement::Requirement;
pub use crate::semver::Version;

/// A canonical path without Windows' `\\?\` prefix.
///
/// `canonicalize` returns a *verbatim* path, which is correct and which no
/// person wants to read in a diagnostic: `\\?\C:\Users\...\khora.lock` is the
/// same file as `C:\Users\...\khora.lock` and looks like a mistake. The prefix
/// only turns off path normalization these paths do not need, so the stripped
/// form is safe to keep using and not only to print.
///
/// Here rather than in a utilities crate because there is no utilities crate,
/// and this is the lowest thing every caller already depends on. A no-op
/// everywhere but Windows, which is why it is not behind a `cfg`.
pub fn readable(path: std::path::PathBuf) -> std::path::PathBuf {
    let Some(text) = path.to_str() else { return path };
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        return std::path::PathBuf::from(format!(r"\\{rest}"));
    }
    match text.strip_prefix(r"\\?\") {
        Some(rest) => std::path::PathBuf::from(rest),
        None => path,
    }
}
pub use crate::warning::{Warning, WarningKind};
pub use crate::workspace::{enclosing, leads_out, lists, read as read_workspace, Workspace as WorkspaceLayout};

/// The names no dependency may have, nor start with before a `.`.
const RESERVED_NAMES: [&str; 2] = ["std", "khora"];

/// Whether a read enforces `[workspace.policy]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Policing {
    /// The manifest somebody asked about.
    Enforced,
    /// A sibling, read for its `[dependencies]`.
    Skipped,
}

/// The result of a successful parse.
///
/// Warnings ride alongside the manifest rather than being logged from inside the
/// parser: the same parse feeds the CLI, the language server and the tests, and
/// each renders diagnostics its own way.
#[derive(Debug, Clone, PartialEq)]
pub struct Parsed {
    /// The manifest.
    pub manifest: Manifest,
    /// Everything non-fatal noticed on the way. Empty for a clean manifest.
    pub warnings: Vec<Warning>,
}

impl Manifest {
    /// Reads and parses the manifest at `path`, inheriting from its workspace.
    ///
    /// **The entry point for everything that reads a manifest off disk.**
    /// `workspace = true` needs a root to resolve against, and a root is found
    /// by walking up from the file — which [`Manifest::parse`] cannot do,
    /// because it has only text.
    pub fn load(path: &Path) -> Result<Parsed, ManifestError> {
        Manifest::read(path, Policing::Enforced)
    }

    /// [`Manifest::load`], without the `[workspace.policy]` check.
    ///
    /// **For reading a member you were not asked about.** The one lockfile
    /// needs every member's `[dependencies]`, and a member's permissions are
    /// not a fact about the lockfile. Checking the policy here would report a
    /// violation in one member while somebody was building another, wrapped in
    /// an explanation about lockfiles -- and then report it again, correctly,
    /// when that member's own turn came.
    ///
    /// Inheritance is still resolved: a `version.workspace = true` in a
    /// sibling is a fact the resolution genuinely needs.
    pub fn load_for_resolution(path: &Path) -> Result<Parsed, ManifestError> {
        Manifest::read(path, Policing::Skipped)
    }

    fn read(path: &Path, policing: Policing) -> Result<Parsed, ManifestError> {
        let text = std::fs::read_to_string(path)
            .map_err(|why| ManifestError::io(&format!("reading {}", path.display()), &why))?;
        Manifest::at(&text, path, policing).map_err(|error| error.with_file(path))
    }

    /// Parses manifest text that belongs at `path`.
    ///
    /// For an editor holding a buffer that has not been saved: the buffer is
    /// unsaved, but the workspace root it inherits from is not, so the text
    /// comes from the caller and the root comes from the disk.
    pub fn parse_at(text: &str, path: &Path) -> Result<Parsed, ManifestError> {
        Manifest::at(text, path, Policing::Enforced)
    }

    fn at(text: &str, path: &Path, policing: Policing) -> Result<Parsed, ManifestError> {
        let raw: crate::model::RawManifest =
            toml::from_str(text).map_err(|error| ManifestError::from_toml(error, text))?;

        // **The root is only looked for when something asks to inherit.**
        // Finding one expands the member list, which is a `read_dir` per
        // pattern; almost every manifest writes all its own fields and should
        // not pay for a question it did not ask.
        // The root is wanted for two different reasons, and either is enough
        // to go looking: to fill in an inherited field, and to enforce a cap a
        // member cannot opt out of. A member that inherits nothing and asks
        // for nothing pays for neither.
        let root = if raw.inherits_anything() || raw.asks_for_anything() {
            // Above *this* manifest's directory, not at it. A root resolving
            // its own `[package]` against its own `[workspace.package]` is not
            // wrong exactly, but nothing has wanted it and allowing it means
            // deciding what a cycle means.
            let here = path.parent().unwrap_or(Path::new("."));
            let found = here.parent().and_then(crate::workspace::enclosing_root);
            match found {
                // Being *under* a root is not being *in* it. A directory the
                // root does not list is not a member: it inherits nothing and
                // it is capped by nothing.
                Some(root) if !root.lists(here) => {
                    // Silent for a manifest that only *grants* something --
                    // it is simply not in this workspace, which is not a
                    // mistake. Loud for one that asks to inherit, because
                    // there is then a value it cannot be given and taking one
                    // from a workspace you are not part of is only noticed
                    // once it is published.
                    if raw.inherits_anything() {
                        return Err(ManifestError::invalid_value(
                            "workspace",
                            format!(
                                "this manifest inherits from a workspace, and the root at {} \
                                 does not list it as a member. Add it to `members` there, or \
                                 write the values here",
                                root.directory.join("khora.toml").display()
                            ),
                        ));
                    }
                    None
                }
                other => other,
            }
        } else {
            None
        };

        let table = root.as_ref().map(|found| &found.table);
        let inherits_lints = raw.lints.workspace;
        let mut parsed = Manifest::finish(raw, table, text)?;
        // Inherited group files are relative to the root that named them, and
        // a reader resolves against the member. Absolute is right for both.
        if let (true, Some(found)) = (inherits_lints, &root) {
            for file in parsed.manifest.lint_groups.values_mut() {
                *file = found.directory.join(&*file);
            }
        }
        if let (Policing::Enforced, Some(found), Some(policy)) =
            (policing, &root, table.and_then(|table| table.policy.as_ref()))
        {
            crate::policy::enforce(&parsed.manifest, policy, found)?;
        }
        Ok(parsed)
    }

    /// Parses manifest text.
    ///
    /// Takes text rather than a path so that the language server can parse an
    /// unsaved buffer; attach the file name to a failure with
    /// [`ManifestError::with_file`].
    ///
    /// **`workspace = true` is an error here**, naming the reason: with no
    /// path there is no root to take the value from. [`Manifest::load`] is the
    /// one to use for a manifest that exists as a file.
    pub fn parse(text: &str) -> Result<Parsed, ManifestError> {
        let raw: crate::model::RawManifest =
            toml::from_str(text).map_err(|error| ManifestError::from_toml(error, text))?;
        Manifest::finish(raw, None, text)
    }

    /// Resolves inheritance and runs the checks both entry points share.
    fn finish(
        raw: crate::model::RawManifest,
        root: Option<&crate::model::Workspace>,
        text: &str,
    ) -> Result<Parsed, ManifestError> {
        let manifest = raw.resolve(root)?;
        // A file with neither table is not a manifest. Said here rather than
        // by serde, because serde's own message for a missing `[package]`
        // would now be wrong half the time -- a workspace root is allowed to
        // have none.
        if manifest.package.is_none() && manifest.workspace.is_none() {
            return Err(ManifestError::invalid_value(
                "package",
                "a manifest needs a `[package]` table, or a `[workspace]` one if it is the \
                 root of a monorepo rather than a package itself"
                    .to_string(),
            ));
        }

        // `version` is the field `docs/design/compatibility.md` is written
        // entirely in terms of -- what a major may break, what a minor may add
        // -- and none of that means anything against a string nobody parsed.
        // `"1.2"`, `"v1.2.3"` and `"latest"` all used to be accepted, and the
        // first place any of them would have been noticed is a resolver
        // comparing two and giving an answer nobody could explain. Roadmap
        // 10.1.
        if let Some(package) = &manifest.package {
            crate::semver::Version::parse(&package.version)
                .map_err(|why| ManifestError::invalid_value("package.version", why))?;
        }

        // **What this prevents: a dependency standing in for the standard
        // library.** A package owns the module tree under its name, so a
        // dependency called `std` declared `std.core` itself and replaced it,
        // and the build failed with hundreds of errors about `std` that never
        // said a dependency had done it. Here rather than in the resolver so
        // that `check`, every build and the editor refuse it alike.
        for name in manifest.dependencies.keys() {
            let first = name.split('.').next().unwrap_or(name);
            if RESERVED_NAMES.contains(&first) {
                return Err(ManifestError::invalid_value(
                    &format!("dependencies.{name}"),
                    format!(
                        "`{first}` is reserved: `std` is the standard library, which every \
                         program already has, and `khora` is held back for the toolchain. A \
                         package owns the modules under its name, so a dependency called \
                         `{name}` would replace part of one of them. Depend on the package \
                         under the name its own manifest gives it"
                    ),
                ));
            }
        }

        for (name, dependency) in &manifest.dependencies {
            check_dependency(name, dependency)?;
        }

        // Second read: the typed one above cannot report what it ignored.
        let warnings = audit::unknown_keys(text)?;
        Ok(Parsed { manifest, warnings })
    }
}

/// Refuses a dependency entry that cannot mean what it says, or that says
/// something no fetch should be handed.
///
/// **What this prevents: a `version` resolved against the wrong thing, or not
/// at all.** A version is a tag in a repository, so without `git` there is
/// nothing to read tags from; beside `rev`, `tag` or `path` one of the two
/// would be silently dropped. Here rather than in the resolver so that
/// `check`, every build and the editor refuse it alike, before anything is
/// fetched.
///
/// **And before git is started.** The values here reach a command line, and
/// the manifest being read may be a dependency's: see [`address`].
fn check_dependency(name: &str, dependency: &crate::model::Dependency) -> Result<(), ManifestError> {
    let shown = address::escaped(name);
    if name.chars().any(address::unprintable) {
        return Err(ManifestError::invalid_value(
            &format!("dependencies.{shown}"),
            "a dependency is named what its package is, and that is letters, digits and underscores".to_string(),
        ));
    }
    let checks: [(&str, &Option<String>, address::Problem); 5] = [
        ("git", &dependency.git, address::git_problem),
        ("rev", &dependency.rev, address::rev_problem),
        ("tag", &dependency.tag, address::rev_problem),
        ("subdir", &dependency.subdir, address::subdir_problem),
        ("path", &dependency.path, |path| {
            path.chars().any(address::unprintable).then(|| "has a control character in it".to_string())
        }),
    ];
    for (key, value, problem) in checks {
        let Some(value) = value.as_deref() else { continue };
        if let Some(why) = problem(value) {
            return Err(ManifestError::invalid_value(
                &format!("dependencies.{shown}.{key}"),
                format!("`{}` {why}", address::escaped(value)),
            ));
        }
    }
    if dependency.package.is_some() {
        return Err(ManifestError::invalid_value(
            &format!("dependencies.{name}.package"),
            "`package` is reserved, and naming a dependency differently from its package is \
             not yet supported: a package's modules are imported under its own name. A new \
             major that has to sit beside an old one is published under a new name"
                .to_string(),
        ));
    }
    let Some(text) = dependency.version.as_deref() else { return Ok(()) };
    if dependency.git.is_none() {
        return Err(ManifestError::invalid_value(
            &format!("dependencies.{name}"),
            format!(
                "`{name}` has a `version` and no `git`. A version is a tag in a repository, so \
                 the repository has to be named: `{name} = {{ git = \"<url>\", version = \
                 \"{text}\" }}`"
            ),
        ));
    }
    let others: Vec<&str> = [
        dependency.rev.is_some().then_some("`rev`"),
        dependency.tag.is_some().then_some("`tag`"),
        dependency.path.is_some().then_some("`path`"),
    ]
    .into_iter()
    .flatten()
    .collect();
    if !others.is_empty() {
        return Err(ManifestError::invalid_value(
            &format!("dependencies.{name}"),
            format!(
                "`{name}` gives `version` together with {}. A version already names a tag: \
                 keep `version`, or drop it to pin a commit with `rev`",
                others.join(" and ")
            ),
        ));
    }
    crate::requirement::Requirement::parse(text)
        .map(|_| ())
        .map_err(|why| ManifestError::invalid_value(&format!("dependencies.{name}.version"), why))
}

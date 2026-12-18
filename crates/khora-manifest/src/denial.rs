//! A grant the manifest refuses outright, and the line that refuses it.
//!
//! **What this prevents: a program that builds holding a capability that can
//! do nothing.**
//! Under `default = "deny"` with no `fs` grant, `FsRead::real()` compiles,
//! and every read through it raises `IoError::Denied` at run time. Whether a
//! path is inside a *narrowed* grant is a question about values and is
//! answered at run time; whether there is any grant of the kind at all is
//! known from the manifest alone, so the compiler can say so where the
//! capability is made. This module answers the manifest's half: which grants
//! are empty, and where in which file that was said.
//!
//! **What it does not deliver:** it says nothing about a grant with one entry
//! in it -- that is the run-time check's, as before -- and nothing about the
//! kinds whose capability can still do something with no grant: an `Env`
//! still reads the command line with `env = []`, so `env` is not here.

use std::path::{Path, PathBuf};

use serde::Deserialize;
use toml::Spanned;

use crate::model::{Default_, Permissions};
use crate::Manifest;

/// A grant without which a real capability can do nothing at all.
///
/// **Only the grants whose every operation is checked.** `FsRead::real()`
/// checks each read against `[permissions.fs] read`, so with that list empty
/// it refuses everything; the same holds for `write`, `network` against
/// `HttpClient`, and `process` against `Process`. `env` is not one: an
/// `Env` reads the program's arguments with no grant at all.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Grant {
    /// `[permissions.fs] read`.
    FsRead,
    /// `[permissions.fs] write`.
    FsWrite,
    /// `[permissions] network`.
    Network,
    /// `[permissions] process`.
    Process,
}

impl Grant {
    /// Every grant, for a check that has to cover all of them.
    pub const ALL: [Grant; 4] = [Grant::FsRead, Grant::FsWrite, Grant::Network, Grant::Process];

    /// The grant as a key, `fs.read` or `network`: what a capability's entry
    /// in the compiler's table of constructors names.
    pub fn key(self) -> &'static str {
        match self {
            Grant::FsRead => "fs.read",
            Grant::FsWrite => "fs.write",
            Grant::Network => "network",
            Grant::Process => "process",
        }
    }

    /// Where the grant is written, as the reader would look for it.
    fn written(self) -> &'static str {
        match self {
            Grant::FsRead => "`[permissions.fs] read`",
            Grant::FsWrite => "`[permissions.fs] write`",
            Grant::Network => "`[permissions] network`",
            Grant::Process => "`[permissions] process`",
        }
    }

    /// What the grant lists.
    fn lists(self) -> &'static str {
        match self {
            Grant::FsRead => "path to read",
            Grant::FsWrite => "path to write",
            Grant::Network => "host to reach",
            Grant::Process => "program to run",
        }
    }

    /// The line that would grant something, for the reader to fill in.
    fn example(self) -> &'static str {
        match self {
            Grant::FsRead => "`read = [\"./data/**\"]` under `[permissions.fs]`",
            Grant::FsWrite => "`write = [\"./out/**\"]` under `[permissions.fs]`",
            Grant::Network => "`network = [\"api.example.com:443\"]` under `[permissions]`",
            Grant::Process => "`process = [\"git\"]` under `[permissions]`",
        }
    }
}

/// Why a grant is empty.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Outright {
    /// `default = "deny"`, and the grant is not written.
    ByDefault,
    /// The grant is written, and grants nothing: `network = []`, or a
    /// `[permissions.fs]` table with no `read`.
    Empty,
}

impl Permissions {
    /// Whether `grant` is empty, and why.
    ///
    /// **The same reading the build makes when it writes the grants into the
    /// program**: an unwritten key takes `default`, a written one is what it
    /// says, and a `[permissions.fs]` table that names only `write` grants no
    /// reads. Answering differently would refuse a program whose run-time
    /// grant is not empty, or pass one whose is.
    pub fn denies_outright(&self, grant: Grant) -> Option<Outright> {
        let written: Option<bool> = match grant {
            Grant::FsRead => self.fs.as_ref().map(|fs| fs.read.is_empty()),
            Grant::FsWrite => self.fs.as_ref().map(|fs| fs.write.is_empty()),
            Grant::Network => self.network.as_ref().map(Vec::is_empty),
            Grant::Process => self.process.as_ref().map(Vec::is_empty),
        };
        match written {
            Some(true) => Some(Outright::Empty),
            Some(false) => None,
            None => match self.default {
                Default_::Deny => Some(Outright::ByDefault),
                Default_::Allow => None,
            },
        }
    }
}

/// A grant the manifest refuses outright, and where it says so.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Denial {
    /// The grant.
    pub grant: Grant,
    /// Why it is empty.
    pub why: Outright,
    /// The manifest that says so: the package's own, or the workspace root
    /// whose `[workspace.permissions]` it takes with `workspace = true`.
    pub file: PathBuf,
    /// The 1-based line that says so, when it could be found.
    pub line: Option<usize>,
    /// That line, trimmed: `default = "deny"`, `network = []`.
    pub says: Option<String>,
    /// Whether the table is the workspace root's, taken with
    /// `workspace = true`.
    pub inherited: bool,
}

impl Denial {
    /// The manifest's half of a diagnostic: which line refuses the grant, and
    /// what would allow it. A sentence with no capital and no full stop, for
    /// the compiler to put inside its own.
    pub fn explanation(&self) -> String {
        let place = match self.line {
            Some(line) => format!("{}:{line}", self.file.display()),
            None => self.file.display().to_string(),
        };
        let says = self.says.as_deref().map(|text| format!(" `{text}`")).unwrap_or_default();
        let whose = if self.inherited {
            ", the workspace's `[workspace.permissions]` this package takes with `workspace = true`,"
        } else {
            ""
        };
        let refusal = match self.why {
            Outright::ByDefault => format!(
                "{place}{whose} says{says} and has no {}, so it grants no {} at all",
                self.grant.written(),
                self.grant.lists()
            ),
            Outright::Empty => {
                format!("{place}{whose} grants no {} at all:{says}", self.grant.lists())
            }
        };
        let table = if self.inherited { " in the workspace's `[workspace.permissions]`" } else { "" };
        format!("{refusal}. Add one -- {}{table} -- if it should", self.grant.example())
    }
}

/// The `[permissions]` keys whose position a denial points at.
#[derive(Debug, Default, Deserialize)]
struct Sites {
    #[serde(default)]
    workspace: Option<Spanned<bool>>,
    #[serde(default)]
    default: Option<Spanned<toml::Value>>,
    #[serde(default)]
    network: Option<Spanned<toml::Value>>,
    #[serde(default)]
    process: Option<Spanned<toml::Value>>,
    #[serde(default)]
    fs: Option<Spanned<FsSites>>,
}

/// `[permissions.fs]`, by position.
#[derive(Debug, Default, Deserialize)]
struct FsSites {
    #[serde(default)]
    read: Option<Spanned<toml::Value>>,
    #[serde(default)]
    write: Option<Spanned<toml::Value>>,
}

/// A manifest, read only for where its permission keys are.
#[derive(Debug, Default, Deserialize)]
struct Located {
    #[serde(default)]
    permissions: Option<Sites>,
    #[serde(default)]
    workspace: Option<LocatedWorkspace>,
}

/// The root's `[workspace]`, read only for its `permissions`.
#[derive(Debug, Default, Deserialize)]
struct LocatedWorkspace {
    #[serde(default)]
    permissions: Option<Sites>,
}

impl Sites {
    /// The byte offset of what decides `grant` for `why`.
    fn offset(&self, grant: Grant, why: Outright) -> Option<usize> {
        let span = |value: &Option<Spanned<toml::Value>>| value.as_ref().map(|v| v.span().start);
        match why {
            Outright::ByDefault => span(&self.default),
            Outright::Empty => match grant {
                Grant::Network => span(&self.network),
                Grant::Process => span(&self.process),
                // The key if it is written, `read = []`, and the table if it
                // is not: `[permissions.fs]` naming only `write` is what
                // grants no reads.
                Grant::FsRead => self
                    .fs
                    .as_ref()
                    .and_then(|fs| span(&fs.get_ref().read).or(Some(fs.span().start))),
                Grant::FsWrite => self
                    .fs
                    .as_ref()
                    .and_then(|fs| span(&fs.get_ref().write).or(Some(fs.span().start))),
            },
        }
    }
}

/// The 1-based line `offset` is on, and that line trimmed.
fn line_at(text: &str, offset: usize) -> (usize, String) {
    let offset = offset.min(text.len());
    let start = text[..offset].rfind('\n').map_or(0, |at| at + 1);
    let end = text[offset..].find('\n').map_or(text.len(), |at| offset + at);
    let line = text[..offset].matches('\n').count() + 1;
    (line, text[start..end].trim().to_string())
}

impl Manifest {
    /// Every [`Grant`] the manifest at `path` refuses outright, each with the
    /// line that refuses it.
    ///
    /// **Empty when the manifest does not load**: every command that reads
    /// one reports that itself, in its own words, and a second report here
    /// would say the same thing worse. Empty with no `[permissions]` table,
    /// because then every grant is `**` or `*`.
    ///
    /// What it costs: the manifest is loaded, and read a second time for the
    /// positions of four keys; the workspace root is read too when the table
    /// is inherited.
    pub fn outright_denials(path: &Path) -> Vec<Denial> {
        let Ok(parsed) = Manifest::load(path) else { return Vec::new() };
        let permissions = &parsed.manifest.permissions;
        let refused: Vec<(Grant, Outright)> = Grant::ALL
            .iter()
            .filter_map(|grant| permissions.denies_outright(*grant).map(|why| (*grant, why)))
            .collect();
        if refused.is_empty() {
            return Vec::new();
        }

        let text = std::fs::read_to_string(path).unwrap_or_default();
        let own: Located = toml::from_str(&text).unwrap_or_default();
        let inherited = own
            .permissions
            .as_ref()
            .and_then(|sites| sites.workspace.as_ref())
            .is_some_and(|flag| *flag.get_ref());
        // The table that decides, and the text its positions are in.
        let (file, text, sites) = if inherited {
            let root = path
                .parent()
                .and_then(Path::parent)
                .and_then(crate::workspace::enclosing_root)
                .map(|root| root.directory.join("khora.toml"));
            match root {
                Some(root) => {
                    let text = std::fs::read_to_string(&root).unwrap_or_default();
                    let located: Located = toml::from_str(&text).unwrap_or_default();
                    let sites = located.workspace.and_then(|w| w.permissions);
                    (root, text, sites)
                }
                None => (path.to_path_buf(), text, None),
            }
        } else {
            (path.to_path_buf(), text, own.permissions)
        };

        refused
            .into_iter()
            .map(|(grant, why)| {
                let at = sites.as_ref().and_then(|sites| sites.offset(grant, why));
                let (line, says) = match at.map(|offset| line_at(&text, offset)) {
                    Some((line, says)) => (Some(line), Some(says)),
                    None => (None, None),
                };
                Denial { grant, why, file: file.clone(), line, says, inherited }
            })
            .collect()
    }
}

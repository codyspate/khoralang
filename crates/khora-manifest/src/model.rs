//! The shape of `khora.toml`, as described in `docs/project.md` §4.1.
//!
//! Every table other than `[package]` is optional. Tables whose absence is
//! indistinguishable from being empty (`[permissions]`, `[lints]`,
//! `[dependencies]`, `[tasks]`) default instead of being `Option`; `[fmt]` and
//! `[build]` stay `Option` because a driver has to know whether the manifest
//! said anything at all before falling back to a toolchain-wide default.

use serde::de::{self, MapAccess, Unexpected, Visitor};
use serde::{Deserialize, Deserializer};
use std::collections::BTreeMap;
use std::fmt;
use std::ops::Deref;
use std::path::PathBuf;

use crate::error::ManifestError;
use crate::inherit::{Maybe, Resolved};

/// A parsed `khora.toml`, with every inherited field already filled in.
///
/// **Nothing here remembers whether a value was written or inherited**, which
/// is the point: a `version` is a `String`, so no reader has to cope with one
/// that has not arrived. See [`crate::inherit`].
#[derive(Debug, Clone, PartialEq)]
pub struct Manifest {
    /// Package identity, absent in a workspace root that is only a workspace.
    ///
    /// **Optional because a monorepo's root is not a package.** This repository
    /// holds `std`, four examples, four benchmarks and a package, and none of
    /// them is at the top; a root forced to declare a `[package]` would be
    /// inventing a name for a thing that does not exist, and then that name
    /// would appear in error messages. Cargo calls the shape a virtual
    /// manifest and it is the right one.
    ///
    /// Exactly one rule holds it together, checked in `Manifest::parse`: a
    /// manifest must have `[package]` or `[workspace]` or both, and a file with
    /// neither is not a manifest at all.
    pub package: Option<Package>,
    /// The members this manifest is the root of.
    pub workspace: Option<Workspace>,
    /// OS capabilities the package is allowed to ask for.
    pub permissions: Permissions,
    /// Formatter settings, when the manifest configures the formatter.
    pub fmt: Option<Fmt>,
    /// Lint configuration, keyed by lint name.
    pub lints: Lints,
    /// `[lint-groups]`: this project's own lint groups, name to group file.
    ///
    /// A path written here is relative to this manifest. One taken from
    /// `[workspace.lint-groups]` along with `lints.workspace = true` is made
    /// absolute against the root when the manifest is loaded from disk, so a
    /// reader joins every entry onto this manifest's directory and gets the
    /// right file either way.
    pub lint_groups: BTreeMap<String, PathBuf>,
    /// Dependencies, keyed by module path such as `std.effect`.
    pub dependencies: BTreeMap<String, Dependency>,
    /// Which compiler this project expects.
    pub toolchain: Option<Toolchain>,
    /// Build settings, when the manifest configures the build.
    pub build: Option<Build>,
    /// Task-runner entries, keyed by task name.
    pub tasks: BTreeMap<String, Task>,
}

/// A `khora.toml` as written, before the workspace root has been consulted.
///
/// The only difference from [`Manifest`] is that the inheritable fields may
/// still say `workspace = true`. It exists so that [`Manifest`] cannot.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub(crate) struct RawManifest {
    pub(crate) package: Option<RawPackage>,
    pub(crate) workspace: Option<Workspace>,
    #[serde(default)]
    pub(crate) permissions: Permissions,
    pub(crate) fmt: Option<Fmt>,
    #[serde(default)]
    pub(crate) lints: Lints,
    #[serde(default, rename = "lint-groups")]
    pub(crate) lint_groups: BTreeMap<String, PathBuf>,
    #[serde(default)]
    pub(crate) dependencies: BTreeMap<String, Dependency>,
    #[serde(default)]
    pub(crate) toolchain: Option<Toolchain>,
    pub(crate) build: Option<Build>,
    #[serde(default)]
    pub(crate) tasks: BTreeMap<String, Task>,
}

/// A `[package]` table as written.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub(crate) struct RawPackage {
    // Not inheritable, and deliberately: a name is the one thing that makes a
    // member a distinct package, and a workspace whose members all inherited
    // one would have several packages with the same name.
    pub(crate) name: String,
    // Required, and not an `Option`, so that a `[package]` with no version at
    // all is serde's "missing field `version`" reported at the table's own
    // span. `version.workspace = true` is a version that is *present* and
    // written elsewhere, which is a different thing from an absent one.
    pub(crate) version: Maybe<String>,
    pub(crate) authors: Option<Maybe<Vec<String>>>,
    pub(crate) publish: Option<Maybe<bool>>,
}

/// Why `name` is not a package name, if it is not.
///
/// **One function for the manifest and for `khora new`.** A package name is a
/// module path segment -- `import app::main` -- so a name that is not one
/// cannot be written in the language that is supposed to import it. With a
/// rule in each place, `khora new match` made a package that did not parse
/// and `khora new 9lives` one whose manifest the next command refused.
///
/// Four kinds are refused: what is not an identifier, what the grammar keeps
/// (`match`, `_`), what is held for a later Khora (`yield`), and `std` and
/// `khora`, which no dependency may be called, so nobody could depend on it.
/// A word that is a keyword in one position only, such as `test`, is a name.
pub fn package_name_problem(name: &str) -> Option<String> {
    if name.is_empty() {
        return Some("a package name cannot be empty".to_string());
    }
    if name.chars().next().is_some_and(|c| c.is_ascii_digit()) {
        return Some(format!(
            "`{name}` starts with a digit, and a package name is a module path segment -- \
             `import {name}::main` is not something the language can read"
        ));
    }
    if !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
        return Some(format!(
            "`{name}` is not a package name: a module path is made of identifiers, so letters, \
             digits and underscores. `{}` is the usual spelling",
            name.replace(['-', '.', ' '], "_")
        ));
    }
    if name == "_" || khora_syntax::SyntaxKind::from_keyword(name).is_some() {
        return Some(format!(
            "`{name}` is part of the language and cannot be a package name: a package name starts \
             every module path in it, and `module {name}::main;` does not parse"
        ));
    }
    if khora_syntax::is_reserved_word(name) {
        return Some(format!(
            "`{name}` is reserved for a future version of Khora and cannot be a package name: the \
             package would stop compiling on the day the word is used"
        ));
    }
    if crate::RESERVED_NAMES.contains(&name) {
        return Some(format!(
            "`{name}` is reserved and cannot be a package name: `std` is the standard library, \
             `khora` is held back for the toolchain, and no manifest may depend on either"
        ));
    }
    None
}

/// Why `pin` is not a version this toolchain can act on, if it is not.
///
/// **A pin that cannot be resolved must fail at the manifest and not at the
/// handover.** The version named here decides which binary runs, and that
/// decision is made before `clap` has parsed anything -- so a typo that reaches
/// it comes back as "0.2.O is not installed" listing the versions that are,
/// which reads as a missing toolchain rather than as a letter O in a number.
///
/// The rule is deliberately shallow: two channel names, or something shaped
/// like a version. It is not a semver parser, because this crate does not need
/// to *order* the value -- `khora-toolchain` does that, against the toolchains
/// it can see -- and a stricter rule here would reject a real release the day
/// the numbering scheme grows a part.
fn not_a_pin(pin: &str) -> Option<String> {
    if pin == "latest" || pin == "latest.rc" {
        return None;
    }
    let looks_like_a_version = pin
        .split(['.', '-', '+'])
        .next()
        .is_some_and(|first| !first.is_empty() && first.chars().all(|c| c.is_ascii_digit()));
    if looks_like_a_version {
        return None;
    }
    Some(format!(
        "`{pin}` is not a version or a channel. Write the version you want -- `0.2.0` -- or \
         `latest` for the newest release installed on this machine, or `latest.rc` to include \
         release candidates. There are no ranges: a pin exists so that two machines run the \
         same compiler"
    ))
}

/// Why there is no `edition` here any more.
///
/// **It answered a question `[toolchain]` answers better.** An edition was
/// going to be how a project said which Khora it was written for, and it was
/// bad at it in two directions: `2026` did not name a compiler anybody could
/// install, and it was inert -- nothing read it, so `edition = "1999"` built
/// silently until a validator was added for a field that still did nothing.
///
/// `[toolchain] version` names a compiler that exists, is required, and
/// actually selects the binary that runs. Two fields for one question meant
/// one of them was going to be wrong, and it was going to be the one nothing
/// enforced.
///
/// The key is not merely dropped from this schema. [`crate::audit`] keeps it
/// as [`crate::audit::Schema::Removed`], so a manifest that still has the line
/// is told what replaced it rather than that the key is unrecognized.
const _EDITION_IS_GONE: () = ();


impl RawManifest {
    /// Whether anything here says `workspace = true`.
    ///
    /// The question [`crate::Manifest::parse_at`] asks before going to the
    /// filesystem for a root, so that a manifest inheriting nothing never
    /// pays for the search.
    pub(crate) fn inherits_anything(&self) -> bool {
        let package = self.package.as_ref().is_some_and(|raw| {
            let fields = [
                matches!(raw.version, Maybe::FromWorkspace),
                matches!(raw.authors, Some(Maybe::FromWorkspace)),
                matches!(raw.publish, Some(Maybe::FromWorkspace)),
            ];
            fields.into_iter().any(|asked| asked)
        });
        package
            || self.permissions.workspace
            || self.lints.workspace
            || self.fmt.as_ref().is_some_and(|fmt| fmt.workspace)
    }

    /// Whether this manifest grants any capability at all.
    ///
    /// The question that decides whether `[workspace.policy]` has to be
    /// consulted. A package that grants nothing cannot exceed a cap.
    pub(crate) fn asks_for_anything(&self) -> bool {
        !self.permissions.is_only_the_flag() || self.permissions.workspace
    }

    /// Fills in every inherited field from `root`, or explains why it cannot.
    ///
    /// `root` is the `[workspace]` table of the manifest above this one, and
    /// `None` covers both "there is no workspace above" and "this was parsed
    /// from text with no path to look above". A manifest that inherits nothing
    /// does not care which.
    pub(crate) fn resolve(self, root: Option<&Workspace>) -> Result<Manifest, ManifestError> {
        let shared = root.and_then(|table| table.package.as_ref());

        let package = match self.package {
            None => None,
            Some(raw) => {
                let version =
                    Maybe::resolve(Some(raw.version), shared.and_then(|s| s.version.clone()));
                let authors = Maybe::resolve(raw.authors, shared.and_then(|s| s.authors.clone()));
                let publish = Maybe::resolve(raw.publish, shared.and_then(|s| s.publish));
                for (field, missing) in [
                    ("version", version.is_missing()),
                    ("authors", authors.is_missing()),
                    ("publish", publish.is_missing()),
                ] {
                    if missing {
                        return Err(inheritance_error(
                            root.is_some(),
                            &format!("package.{field}"),
                            &format!("`{field}` under `[workspace.package]`"),
                        ));
                    }
                }
                let (Resolved::Own(version) | Resolved::Inherited(version)) = version else {
                    // Unreachable: `Absent` needs an `Option` field and this
                    // one is not, and `Missing` was just returned above.
                    return Err(inheritance_error(
                        root.is_some(),
                        "package.version",
                        "`version` under `[workspace.package]`",
                    ));
                };
                if let Some(why) = package_name_problem(&raw.name) {
                    return Err(ManifestError::invalid_value("package.name", why));
                }

                Some(Package {
                    name: raw.name,
                    version,
                    authors: authors.into_option().unwrap_or_default(),
                    publish: publish.into_option(),
                })
            }
        };

        let permissions = if self.permissions.workspace {
            if !self.permissions.is_only_the_flag() {
                return Err(ManifestError::invalid_value(
                    "permissions",
                    "`workspace = true` takes the whole table from the root, so the grants \
                     beside it would be silently dropped"
                        .to_string(),
                ));
            }
            match root.and_then(|table| table.permissions.clone()) {
                Some(inherited) => inherited,
                None => {
                    return Err(inheritance_error(
                        root.is_some(),
                        "permissions",
                        "a `[workspace.permissions]` table",
                    ))
                }
            }
        } else {
            self.permissions
        };
        if let Some(why) = permissions.network.as_deref().and_then(empty_port) {
            return Err(ManifestError::invalid_value("permissions.network", why));
        }
        if let Some(why) = permissions.listen.as_deref().and_then(unreadable_listen_entry) {
            return Err(ManifestError::invalid_value("permissions.listen", why));
        }

        let fmt = match self.fmt {
            Some(own) if own.workspace => {
                if !own.is_only_the_flag() {
                    return Err(ManifestError::invalid_value(
                        "fmt",
                        "`workspace = true` takes the whole table from the root, so the \
                         settings beside it would be silently dropped"
                            .to_string(),
                    ));
                }
                match root.and_then(|table| table.fmt.clone()) {
                    Some(inherited) => Some(inherited),
                    None => {
                        return Err(inheritance_error(
                            root.is_some(),
                            "fmt",
                            "a `[workspace.fmt]` table",
                        ))
                    }
                }
            }
            other => other,
        };

        let (lints, lint_groups) = if self.lints.workspace {
            if !self.lints.entries.is_empty() {
                return Err(ManifestError::invalid_value(
                    "lints",
                    "`workspace = true` takes the whole table from the root, so the lints \
                     beside it would be silently dropped"
                        .to_string(),
                ));
            }
            // The groups go with the lints that switch them on. A member's own
            // `[lint-groups]` could only be named from its own `[lints]`, which
            // it just gave up, so it would configure nothing.
            if !self.lint_groups.is_empty() {
                return Err(ManifestError::invalid_value(
                    "lint-groups",
                    "`lints.workspace = true` takes `[workspace.lint-groups]` with the lints, \
                     so nothing could switch these groups on. Declare them in the root \
                     manifest's `[workspace.lint-groups]`"
                        .to_string(),
                ));
            }
            match root.map(|table| (table.lints.clone(), table.lint_groups.clone())) {
                Some(inherited) => inherited,
                None => {
                    return Err(inheritance_error(
                        root.is_some(),
                        "lints",
                        "a `[workspace.lints]` table",
                    ))
                }
            }
        } else {
            (self.lints, self.lint_groups)
        };

        Ok(Manifest {
            package,
            workspace: self.workspace,
            permissions,
            fmt,
            lints,
            lint_groups,
            dependencies: self.dependencies,
            toolchain: match self.toolchain {
                Some(toolchain) => {
                    if let Some(why) = not_a_pin(&toolchain.version) {
                        return Err(ManifestError::invalid_value("toolchain.version", why));
                    }
                    Some(toolchain)
                }
                None => None,
            },
            build: self.build,
            tasks: self.tasks,
        })
    }
}

/// Why `workspace = true` could not be honored.
///
/// Two different mistakes, and telling them apart is most of the value: a
/// missing `[workspace.package]` entry is a one-line fix in a file the reader
/// can open, and no workspace at all means the member is not where they think
/// it is.
fn inheritance_error(had_root: bool, key: &str, add: &str) -> ManifestError {
    let why = if had_root {
        format!(
            "says `workspace = true`, and the workspace root does not set it. Add {add} to \
             the root manifest, or write the value here"
        )
    } else {
        "says `workspace = true`, and there is no workspace root above this manifest \
         to take it from"
            .to_string()
    };
    ManifestError::invalid_value(key, why)
}

impl Manifest {
    /// The package this manifest declares.
    ///
    /// `None` for a workspace root, which is a real manifest describing no
    /// package. Every caller that needs one has to say what it wanted it *for*,
    /// which is why this returns an option rather than erroring here: "a
    /// workspace root is not a package" means nothing without the sentence
    /// about what was being attempted.
    pub fn package(&self) -> Option<&Package> {
        self.package.as_ref()
    }

    /// Whether this manifest is the root of a workspace.
    pub fn is_workspace_root(&self) -> bool {
        self.workspace.is_some()
    }
}

/// The `[workspace]` table.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct Workspace {
    /// Directories holding members, relative to this manifest.
    ///
    /// A trailing `*` matches every directory one level down, which is how
    /// `packages/*` and `examples/*` are written. Deliberately not a full glob
    /// language: `**` and character classes are a syntax to document and to get
    /// subtly wrong, and nothing has wanted one. A member that does not fit the
    /// pattern is listed by name, which is clearer anyway.
    #[serde(default)]
    pub members: Vec<String>,
    /// Members matched by `members` that should not be treated as such.
    ///
    /// For the directory inside `examples/*` that is a fixture rather than a
    /// package. Without it the only way to exclude one is to stop using a
    /// pattern and list the rest by hand.
    #[serde(default)]
    pub exclude: Vec<String>,
    /// `[workspace.package]`: the field values members may ask for.
    pub package: Option<WorkspacePackage>,
    /// `[workspace.permissions]`, for a member writing `workspace = true`.
    pub permissions: Option<Permissions>,
    /// `[workspace.fmt]`, for a member writing `workspace = true`.
    pub fmt: Option<Fmt>,
    /// `[workspace.lints]`, for a member writing `workspace = true`.
    #[serde(default)]
    pub lints: Lints,
    /// `[workspace.lint-groups]`: the group files `[workspace.lints]` may
    /// switch on, relative to the root.
    ///
    /// Taken along with the lints by a member that inherits them. Without it
    /// a root could enable a group its members have no file for.
    #[serde(default, rename = "lint-groups")]
    pub lint_groups: BTreeMap<String, PathBuf>,
    /// `[workspace.policy]`: a cap on what any member may ask for.
    pub policy: Option<Policy>,
}

/// The `[workspace.policy]` table: who is allowed to ask for what.
///
/// **Not the same thing as `[workspace.permissions]`**, and the difference is
/// the whole feature. `[workspace.permissions]` is a *default* a member opts
/// into with `workspace = true`; this is a *cap* a member cannot opt out of. A
/// root that says only the gateway may reach the network turns "we have a rule
/// about which services talk to the internet" from a code-review convention
/// into a build failure. `docs/design/permissions.md`.
///
/// Each field lists the **package names** allowed to grant that category. An
/// absent field caps nothing, because a workspace that has not thought about
/// the network should not be punished for it -- the same "tightening is
/// opt-in" rule the per-package table follows. `[]` is the interesting value:
/// nobody at all.
///
/// Names rather than the directory paths `members` uses. A path in a policy
/// stops matching the day somebody moves a directory, and stops matching
/// *silently* -- which for a cap means it quietly stops capping. A name that
/// matches no member is refused for the same reason.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct Policy {
    /// Members that may grant `network`.
    #[serde(default)]
    pub network: Option<Vec<String>>,
    /// Members that may grant `listen`.
    #[serde(default)]
    pub listen: Option<Vec<String>>,
    /// Members that may grant `fs`.
    #[serde(default)]
    pub fs: Option<Vec<String>>,
    /// Members that may grant `env`.
    #[serde(default)]
    pub env: Option<Vec<String>>,
    /// Members that may grant `process`.
    #[serde(default)]
    pub process: Option<Vec<String>>,
    /// Members that may declare `extern fn`, or allow a dependency to.
    #[serde(default, rename = "extern")]
    pub extern_: Option<Vec<String>>,
}

impl Policy {
    /// The members allowed to grant `category`, or `None` if it is uncapped.
    pub fn allowed(&self, category: Category) -> Option<&[String]> {
        match category {
            Category::Network => self.network.as_deref(),
            Category::Listen => self.listen.as_deref(),
            Category::Fs => self.fs.as_deref(),
            Category::Env => self.env.as_deref(),
            Category::Process => self.process.as_deref(),
        }
    }

    /// Every name the policy mentions, for checking them against the members.
    pub fn names(&self) -> impl Iterator<Item = &String> {
        [&self.network, &self.listen, &self.fs, &self.env, &self.process, &self.extern_]
            .into_iter()
            .flatten()
            .flatten()
    }
}

/// The `[workspace.package]` table.
///
/// Every field is optional, because a root supplies the ones its members
/// actually share. A member asking for one the root does not set is an error
/// naming both halves rather than a silent default.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct WorkspacePackage {
    /// The version members take with `version.workspace = true`.
    #[serde(default)]
    pub version: Option<String>,
    /// The authors members take with `authors.workspace = true`.
    #[serde(default)]
    pub authors: Option<Vec<String>>,
    /// What members take with `publish.workspace = true`.
    #[serde(default)]
    pub publish: Option<bool>,
}

/// The `[package]` table.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Package {
    /// Package name.
    pub name: String,
    /// Package version.
    pub version: String,
    /// Authors, in `Name <email>` form.
    #[serde(default)]
    pub authors: Vec<String>,
    /// Whether this package is offered for other people to depend on.
    ///
    /// **Absent means no**, and that is the opposite of Cargo's default for a
    /// reason. Publishing to crates.io is an act somebody performs, so opting
    /// *out* is the right shape there. Here a package is fetched from a git
    /// URL, so publishing is *passive* — push a repository and it is already
    /// installable. An active choice should be the one that is written down.
    ///
    /// It also matters for a repository that is not only a package. This one
    /// holds `std`, three examples, four benchmarks and `packages/postgres`,
    /// and exactly one of those is a library. Default-true would advertise the
    /// lot.
    ///
    /// **It is an intent marker and not a permission**, which is worth being
    /// plain about: anybody can set it, and anybody can write a `[dependencies]`
    /// entry by hand whatever it says. What it prevents is depending on
    /// somebody's application, or their half-finished experiment, by accident.
    /// A `path` dependency ignores it — that is your own working copy.
    #[serde(default)]
    pub publish: Option<bool>,
}

/// What an unmentioned category grants.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Default_ {
    /// Everything. A category nobody wrote down is not a category anybody is
    /// restricting, and a program that has never heard of permissions should
    /// compile.
    #[default]
    Allow,
    /// Nothing. The strict posture: one line, set once, and adding a capability
    /// becomes a deliberate edit.
    Deny,
}

/// The `[permissions]` table.
///
/// **The manifest decides what capabilities a program may hold; the capability
/// decides what may be done with it.** The first half is checked when the
/// program is compiled and is total; the second is checked where the access
/// happens, because a host read out of a config file cannot be checked any
/// earlier. `docs/design/permissions.md` is the argument.
///
/// A missing table grants everything, and each category is independent of the
/// others: naming `network` says nothing about `fs`. Tightening is opt-in, so
/// that the first step towards being careful is not also the most expensive
/// one.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct Permissions {
    /// `workspace = true`: take the whole table from `[workspace.permissions]`.
    ///
    /// Whole table, not field by field. A half-inherited permission set is a
    /// set nobody can read off either file, and the question a reader has is
    /// "what may this package do" — which wants one answer in one place.
    #[serde(default)]
    pub workspace: bool,
    /// What a category nobody mentioned grants.
    #[serde(default)]
    pub default: Default_,
    /// Hosts that may be reached, as `host:port`. `["*"]` is any.
    ///
    /// **Outbound only.** A port this program binds is not a host it reaches;
    /// [`Self::listen`] is that grant.
    #[serde(default)]
    pub network: Option<Vec<String>>,
    /// Addresses this program may bind and listen on.
    ///
    /// **What it prevents: a program under `default = "deny"` answering on
    /// any port it is handed.** `network` names destinations, and a bound
    /// port is not one, so without this key nothing in the table said
    /// anything about the server side.
    ///
    /// Entries are a port (`8080`), a range (`8000-8099`), an interface and
    /// either of those (`127.0.0.1:9000`, `[::1]:9000`), an interface and `*`
    /// (`0.0.0.0:*`), or `*`. Port `0`, which asks the operating system to
    /// choose, is covered by `0` or by a `*` and never by a number or a
    /// range: a grant of `8080` that also let the program take whatever port
    /// it was handed would not be a grant of `8080`. [`granted_listen`] is
    /// the matcher. An entry that is none of these is refused when the
    /// manifest loads.
    #[serde(default)]
    pub listen: Option<Vec<String>>,
    /// Paths that may be read and written.
    #[serde(default)]
    pub fs: Option<FsGrants>,
    /// Environment variables that may be read.
    #[serde(default)]
    pub env: Option<Vec<String>>,
    /// Programs that may be run, by name. `["*"]` is any.
    ///
    /// **Without this, `[permissions.fs]` was advisory.** In one program with
    /// `read = ["./data/**"]`, `read_text("/etc/hostname")` was refused and
    /// `checked_output("cat", ["/etc/hostname"])` returned the file -- so
    /// every path grant in the table was one `Process` away from meaning
    /// nothing. A subprocess is not a smaller hole than a file read; it is a
    /// bigger one.
    ///
    /// Names rather than paths, matched by `granted_name`, because that is
    /// what a caller writes: `run("git", ..)` names `git` and lets the
    /// operating system find it. `*` spans everything, so `git*` covers
    /// `git` and `gitk` both.
    #[serde(default)]
    pub process: Option<Vec<String>>,
    /// Packages that may declare `extern fn`. `std` is always among them.
    ///
    /// **This is the key the rest of the table rests on.** Every other grant
    /// here is a rule about Khora code, and `extern fn` is the door out of
    /// Khora: a foreign declaration's effect row is a promise the compiler
    /// takes on trust, so a dependency that simply declines to make the promise
    /// reaches the operating system with nothing in its signature and nothing
    /// in yours. `docs/design/permissions.md` calls it "the hole this does not
    /// close yet"; it is a rule about *which package* a declaration is in, and
    /// there were no packages until 10.2.
    ///
    /// **Absent takes `default`, like the rest of the table.** With no table,
    /// or `default = "allow"`, every package may: tightening is opt-in, and a
    /// project that has not thought about this is not punished for it. Under
    /// `default = "deny"` an absent key is `[]`, so only `std` may reach out
    /// and a program that wants its own `extern fn` lists itself. It was
    /// otherwise once, and that made the strict posture deny the disk, the
    /// network and the environment while leaving the door to all three open.
    #[serde(default, rename = "extern")]
    pub extern_: Option<Vec<String>>,
}

impl FsGrants {
    /// Why this table cannot be what its author means, if `read` or `write`
    /// names the directory the program runs in and nothing else.
    ///
    /// **For the package being built, and not part of loading a manifest.**
    /// Loading is how a dependency's manifest is read, and those of the other
    /// members of its workspace, and the pin of a project that an older Khora
    /// builds. None of those is the reader's to edit, and a grant that covers
    /// nothing harms nobody there: refused at load, one such line in an
    /// example stopped every project that took a package from this
    /// repository's earlier tags.
    pub fn grants_no_file(&self) -> Option<ManifestError> {
        [("read", &self.read), ("write", &self.write)].into_iter().find_map(|(key, grants)| {
            let why = only_the_working_directory(key, grants)?;
            Some(ManifestError::invalid_value(&format!("permissions.fs.{key}"), why))
        })
    }
}

/// `[permissions.fs]`: reading and writing are not the same grant.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct FsGrants {
    /// Paths the package may read.
    #[serde(default)]
    pub read: Vec<String>,
    /// Paths the package may write.
    #[serde(default)]
    pub write: Vec<String>,
}

impl Permissions {
    /// Whether nothing but `workspace = true` was written.
    ///
    /// A grant beside the flag would be silently dropped by inheritance, which
    /// is worth an error rather than a surprise.
    pub(crate) fn is_only_the_flag(&self) -> bool {
        matches!(self.default, Default_::Allow)
            && self.network.is_none()
            && self.listen.is_none()
            && self.fs.is_none()
            && self.env.is_none()
            && self.process.is_none()
            && self.extern_.is_none()
    }

    /// What a category nobody wrote down grants: `true` for everything,
    /// `false` for nothing.
    ///
    /// This is `default` on its own, separated from [`Self::grants`] because
    /// the build needs it for a category it is *rendering* rather than one it
    /// is answering about. Roadmap 16.1: `granted_source` used to hard-code
    /// the `true` answer, so `default = "deny"` was a key nothing read.
    pub fn grants_unmentioned(&self) -> bool {
        matches!(self.default, Default_::Allow)
    }

    /// Whether the manifest grants this category at all.
    ///
    /// The compile-time half of the decision, and the only half the compiler
    /// can keep: whether a program may *hold* the capability. What it may do
    /// with it is the capability's own business.
    pub fn grants(&self, category: Category) -> bool {
        let listed = match category {
            Category::Network => self.network.as_ref().map(|g| !g.is_empty()),
            Category::Listen => self.listen.as_ref().map(|g| !g.is_empty()),
            Category::Env => self.env.as_ref().map(|g| !g.is_empty()),
            Category::Process => self.process.as_ref().map(|g| !g.is_empty()),
            Category::Fs => {
                self.fs.as_ref().map(|g| !g.read.is_empty() || !g.write.is_empty())
            }
        };
        match listed {
            Some(any) => any,
            None => matches!(self.default, Default_::Allow),
        }
    }

    /// Whether `package` may declare `extern fn`.
    ///
    /// `std` always may, and that is the whole design rather than an exception
    /// to it: the point of the allow-list is that everything reaching outside
    /// Khora goes through functions whose signatures carry capability rows, and
    /// the standard library is where those live. A `std` that could not declare
    /// `fopen` could not offer `Fs`.
    ///
    /// An absent `extern` key answers with `default`, as every other category
    /// does: see the field.
    pub fn may_declare_extern(&self, package: &str) -> bool {
        if package == "std" {
            return true;
        }
        match &self.extern_ {
            Some(allowed) => allowed.iter().any(|a| a == package),
            None => self.grants_unmentioned(),
        }
    }
}

/// A kind of access to the outside world, as the manifest names it.
///
/// Short because the manifest names *kinds of access*, and there are not many.
/// A capability an application defines for itself is not here: it is a seam the
/// program chose to have, and nothing outside the program has an opinion about
/// it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Category {
    /// The file system.
    Fs,
    /// Outbound sockets: the hosts a program may dial.
    Network,
    /// Inbound sockets: the addresses a program may bind and listen on.
    Listen,
    /// The process environment.
    Env,
    /// Running another program.
    Process,
}

impl Category {
    /// Every category, for a check that has to cover all of them.
    ///
    /// **What it prevents: a check that walks a list of its own and misses
    /// one.** `[workspace.policy]` walked four and left `process` out, so a
    /// policy capping `process` capped nobody. One list beside the enum is
    /// the one place a new category has to be added; nothing makes the
    /// compiler insist on it, so a variant added to the enum must be added
    /// here too.
    pub const ALL: [Category; 5] =
        [Category::Fs, Category::Network, Category::Listen, Category::Env, Category::Process];

    /// The capability type this category governs.
    ///
    /// `Listen` shares `Net` with `Network`: there is one capability for the
    /// network and two keys for its two directions.
    pub fn capability(self) -> &'static str {
        match self {
            Category::Fs => "Fs",
            Category::Network => "Net",
            Category::Listen => "Net",
            Category::Env => "Env",
            Category::Process => "Process",
        }
    }

    /// The manifest key, for a diagnostic that tells the reader what to add.
    pub fn key(self) -> &'static str {
        match self {
            Category::Fs => "fs",
            Category::Network => "network",
            Category::Listen => "listen",
            Category::Env => "env",
            Category::Process => "process",
        }
    }

    /// The category governing a capability type, if any does.
    pub fn of_capability(name: &str) -> Option<Category> {
        match name {
            "Fs" => Some(Category::Fs),
            "Net" => Some(Category::Network),
            "Env" => Some(Category::Env),
            _ => None,
        }
    }
}

/// Whether any of `grants` covers the environment variable `name`.
///
/// `*` matches any run of characters, because a variable name has no structure
/// to respect. `DB_*` is the shape almost every grant takes.
pub fn granted_name(grants: &[String], name: &str) -> bool {
    grants.iter().any(|g| glob(g, name, None))
}

/// Whether any of `grants` covers `path`.
///
/// `*` matches within one path segment and `**` across them, which is the glob
/// dialect everyone already has in their fingers from `.gitignore`. Separators
/// are normalized, so a grant written with `/` covers a Windows path.
///
/// **A path with a `..` segment is refused, unless the grants are the whole
/// filesystem.** `granted` in `std/permissions.kh` answers this question for a
/// running program and the two have to agree; that one was changed first,
/// because `**` spans separators and so the `./logs/**` the capabilities guide
/// teaches matched `logs/../secret.txt` as text -- the `**` swallowed
/// `../secret.txt`, and a grant that reads like one directory covered the disk.
/// This matcher reads patterns out of a manifest rather than a path a program
/// built, so it was not the way in; it is the other half of an answer that has
/// to be one answer.
pub fn granted_path(grants: &[String], path: &str) -> bool {
    let wanted = normalized(path);
    if climbs(&wanted) && !unrestricted(grants) {
        return false;
    }
    grants.iter().any(|g| glob(&normalized(g), &wanted, Some('/')))
}

/// One spelling of a path, so a grant and a request can be compared.
///
/// **On Windows, `\\` becomes `/`**, so a grant written with forward slashes
/// covers a path spelled with back ones. Only there: on every other system a
/// backslash is an ordinary byte in a file name, so `granted\evil` is a
/// directory beside `granted`, and reading it as `granted/evil` let
/// `granted/**` cover a tree the manifest never named. A `.` segment is
/// dropped, so `./data/**` grants `data/foo.txt` and `data/**` grants
/// `./data/foo.txt`. A trailing `/` is dropped too, so `data/` is `data`:
/// the followed check sees the directory without it, and the text must not
/// answer differently from the place it names.
///
/// It answers for the system the compiler runs on. A cross-compiled
/// program's grants are matched by `std::permissions` on the system it
/// runs on, which is where an `fs` grant is enforced.
///
/// **`..` is neither resolved nor leveled here**; `granted_path` refuses the
/// path outright. Resolving `a/../b` to `b` is only correct where `a` is a real
/// directory: if it is a symlink then `a/..` is the parent of what `a` points
/// *at*, so the open lands beside the target while the check approved the `b`
/// beside `a`. Telling those apart needs the filesystem, and this function has
/// only the string.
///
/// A path that is nothing but `.` stays `.`: it names the current directory,
/// and the empty string would match nothing rather than what it says.
fn normalized(path: &str) -> String {
    let swapped = if cfg!(windows) { path.replace('\\', "/") } else { path.to_string() };
    let kept: Vec<&str> = swapped.split('/').filter(|piece| *piece != ".").collect();
    let joined = if kept.is_empty() { swapped } else { kept.join("/") };
    // A trailing separator names the same entry as none, so `data/` and
    // `data` are one answer; `/` stays itself.
    let trimmed = joined.trim_end_matches('/');
    if trimmed.is_empty() && joined.starts_with('/') { "/".to_string() } else { trimmed.to_string() }
}

/// Whether any segment of `path` is `..`.
///
/// By segment rather than by substring, so a file honestly named `..config` is
/// left alone. `path` has been through `normalized`, so on Windows `\\` is `/`
/// and there is one spelling of a boundary to split on.
fn climbs(path: &str) -> bool {
    path.split('/').any(|piece| piece == "..")
}

/// Whether the grants are the whole filesystem rather than a part of it.
///
/// **`..` is only dangerous against a grant narrower than everything.** A grant
/// of bare `**` covers the disk on purpose: there is no outside for a `..` to
/// reach, and refusing one would deny a read the manifest plainly allowed.
///
/// That case is the default rather than a corner: `default = "allow"`, and a
/// manifest with no `[permissions]` table at all, both compile to exactly this
/// list.
///
/// **Only `**` as written.** `./**` normalizes to the same text, and treating
/// it as the whole disk gave a reader who wrote "this directory", in the
/// `./data/**` spelling the capabilities guide teaches, every file on the
/// machine. `./**` is the working directory's tree, and a `..` against it is
/// refused like any other.
fn unrestricted(grants: &[String]) -> bool {
    grants.iter().any(|g| g == "**")
}

/// Whether any of `grants` covers `host`, which is `name` or `name:port`.
///
/// Two rules, and both are chosen to be the reading that costs a newcomer
/// least:
///
/// - **`*` in a host spans dots**, so `*.internal` covers `db.eu.internal` and
///   not only `db.internal`. This is what a Content-Security-Policy origin
///   means by it and what most people expect; the one-label reading belongs to
///   TLS certificates, and surprising somebody into a denied connection is a
///   worse failure than covering a subdomain they did not enumerate.
/// - **A grant with no port covers every port.** `api.example.com` grants the
///   host, which is the same thing Deno's `--allow-net=example.com` does.
pub fn granted_host(grants: &[String], host: &str) -> bool {
    let (name, port) = split_port(host);
    grants.iter().any(|g| {
        let (pattern, allowed) = split_port(g);
        let port_ok = match allowed {
            None | Some("*") => true,
            Some(p) => Some(p) == port,
        };
        port_ok && glob(pattern, name, None)
    })
}

/// Splits a trailing `:port` off, if there is one.
///
/// **An IPv6 literal is written in brackets, as in a URL**: `[::1]:5432`,
/// `[::1]:*`, or `[::1]` for every port. The brackets are the only way to
/// tell the address's own colons from the port's, and they are kept off the
/// name, so `[::1]` in a grant and `::1` handed to a connect are the same
/// host. An unbracketed name with a colon in it is split at the last colon,
/// which for a bare IPv6 literal gives a name nobody can mean: write the
/// brackets.
fn split_port(text: &str) -> (&str, Option<&str>) {
    if let Some(inner) = text.strip_prefix('[') {
        if let Some((name, after)) = inner.split_once(']') {
            return match after.strip_prefix(':') {
                Some(port) => (name, Some(port)),
                None if after.is_empty() => (name, None),
                // `[::1]x`: not a host and a port. A port nobody grants
                // keeps it from matching anything.
                None => (text, Some("]")),
            };
        }
    }
    match text.rsplit_once(':') {
        Some((name, port)) => (name, Some(port)),
        None => (text, None),
    }
}

/// Why a `[permissions.fs]` list cannot be accepted, if all it names is the
/// directory the program runs in. `key` is `read` or `write`.
///
/// **What it prevents: a grant that reads like a whole directory and covers
/// no file in it.** An entry with no glob names one path, so `.` covers
/// listing the working directory and nothing inside it. `read = ["."]`
/// passed `khora check`, and had every file refused as the program ran.
///
/// **Refused rather than read as `./**`**, because `.` beside another entry
/// already means something: `[".", "data/**"]` lists the working directory
/// and reads `data`. Reading its `.` as everything below would widen a grant
/// somebody wrote narrowly, without a word. That is why `.` is refused only
/// alone.
///
/// What it costs: a program that lists its working directory and opens
/// nothing in it cannot say only that, and has to grant the files too.
fn only_the_working_directory(key: &str, grants: &[String]) -> Option<String> {
    let names_it = |grant: &String| {
        !normalized(grant).starts_with('/') && normalized(grant).split('/').all(|piece| piece.is_empty() || piece == ".")
    };
    if !grants.iter().all(names_it) {
        return None;
    }
    grants.first().map(|grant| {
        format!(
            "`{grant}` names the directory the program runs in and none of the files in it, so \
             this grants no file. Write `{key} = [\"./**\"]` for every file below it, or \
             `{key} = [\".\", \"./**\"]` if the program also lists that directory"
        )
    })
}

/// Why a `network` grant cannot be accepted, if one of them ends in a `:`
/// with no port after it.
///
/// **What it prevents: one grant read two ways.** `example.com:` and
/// `[::1]:` say neither "every port" nor a port, and the two matchers read
/// them differently: `std` took the empty port for none written, so every
/// port, and this crate took it for the port `""`, so none. Refusing the
/// spelling at load means no grant reaches either matcher that they could
/// disagree about.
fn empty_port(grants: &[String]) -> Option<String> {
    grants.iter().find(|g| matches!(split_port(g), (_, Some("")))).map(|g| {
        let host = &g[..g.len() - 1];
        format!(
            "`{g}` ends in `:` with no port after it, which names no port. Write `{host}` for \
             every port (`{host}:*` says the same explicitly), or `{host}:<port>` for one"
        )
    })
}

/// Whether any of `grants` lets a program bind `address`, which is
/// `<interface>:<port>` as the program binds it: `127.0.0.1:8080`,
/// `0.0.0.0:8080`, or `[::1]:9000` for an IPv6 interface, with port `0` for
/// one the operating system chooses.
///
/// **Matched as bound, not as meant.**
/// `std::net::socket::listen_on("0.0.0.0", 8080)` binds every IPv4
/// interface, so it asks about `0.0.0.0:8080`.
///
/// **An entry with no interface covers every address; one with an
/// interface covers that address and no other**, compared as an address
/// ([`interface_of`]) and never as text: `[::1]` and `[0:0::1]` are one
/// address, and `127.0.0.1.nip.io`, `127.`, a padded ` 127.0.0.1` and
/// `0.0.0.00` are none. **A wildcard is its own address**: a grant for
/// `127.0.0.1` does not cover `0.0.0.0`, `0.0.0.0` and `::` do not cover each
/// other, and `[::ffff:127.0.0.1]` is not `127.0.0.1`.
///
/// **Port `0` is covered by `0` or a `*` alone.** Not by `8080`, and not by
/// `1-65535`: the port the operating system picks can be any of them, so a
/// grant of one port that also covered port 0 would let the program listen
/// wherever it was handed.
///
/// An entry that is not a port, a range, an interface and ports, or `*`
/// covers nothing, so a list that reached this some other way than a
/// manifest is not read more widely than it says. **`*` covers any
/// address, even one that is not a port on an interface** -- `0.0.0.0:70000`
/// -- so a program with no table binds exactly what it did without one.
///
/// `granted_listen` in `std::permissions` answers the same question for the
/// running program; the shared agreement table holds the two to one answer.
pub fn granted_listen(grants: &[String], address: &str) -> bool {
    let bound = bound_address(address);
    grants.iter().any(|grant| match (listen_entry(grant), bound) {
        (Some(ListenEntry::Anything), _) => true,
        (Some(ListenEntry::On { interface: wanted, ports }), Some((interface, port))) => {
            wanted.is_none_or(|w| w == interface) && ports.covers(port)
        }
        (Some(ListenEntry::On { .. }), None) | (None, _) => false,
    })
}

/// One `listen` entry, read.
enum ListenEntry {
    /// `*`: any interface, any port, port 0 included.
    Anything,
    /// A port or ports, on one interface or (`None`) on any.
    On { interface: Option<std::net::IpAddr>, ports: ListenPorts },
}

/// The ports half of a `listen` entry.
enum ListenPorts {
    /// `*` after an interface: every port, and port 0.
    Every,
    /// One port. `0` is the operating system's choice, and only this covers it.
    One(u32),
    /// `low-high`, both included. `low` is at least 1, so no range covers port 0.
    Between(u32, u32),
}

impl ListenPorts {
    fn covers(&self, port: u32) -> bool {
        match *self {
            ListenPorts::Every => true,
            ListenPorts::One(only) => only == port,
            ListenPorts::Between(low, high) => low <= port && port <= high,
        }
    }
}

/// A `listen` entry read, or `None` for one that is none of the shapes.
fn listen_entry(text: &str) -> Option<ListenEntry> {
    if text == "*" {
        return Some(ListenEntry::Anything);
    }
    let (interface, ports) = match split_interface(text) {
        Some((interface, ports)) => (Some(interface_of(interface)?), ports),
        None if text.contains([':', '[', ']']) => return None,
        None => (None, text),
    };
    let ports = if ports == "*" && interface.is_some() {
        ListenPorts::Every
    } else if let Some((low, high)) = ports.split_once('-') {
        let (low, high) = (port_number(low)?, port_number(high)?);
        if low == 0 || low > high {
            return None;
        }
        ListenPorts::Between(low, high)
    } else {
        ListenPorts::One(port_number(ports)?)
    };
    Some(ListenEntry::On { interface, ports })
}

/// `address` as `(interface, port)`, if it is `<interface>:<port>`.
fn bound_address(address: &str) -> Option<(std::net::IpAddr, u32)> {
    let (interface, port) = split_interface(address)?;
    Some((interface_of(interface)?, port_number(port)?))
}

/// `text` split into the interface before its port and what follows the
/// colon: after the `]` of a bracketed IPv6 address, or at the last colon.
fn split_interface(text: &str) -> Option<(&str, &str)> {
    if text.starts_with('[') {
        let close = text.find(']')?;
        let ports = text[close + 1..].strip_prefix(':')?;
        Some((&text[..=close], ports))
    } else {
        text.rsplit_once(':')
    }
}

/// The address an interface names: an IPv4 address as written, or an IPv6
/// address in brackets. `None` for anything else, a name included: a
/// listener binds an address, and what a name resolves to is a question for
/// whoever answers it.
///
/// Read by `std::net`'s own parsers, whose grammar `std::net::address` in
/// the standard library copies: no leading zero in an IPv4 part, no zone,
/// nothing trimmed. **The brackets decide the family**, so `[1.2.3.4]` is
/// not an interface and no spelling is read as both.
fn interface_of(text: &str) -> Option<std::net::IpAddr> {
    match text.strip_prefix('[').and_then(|rest| rest.strip_suffix(']')) {
        Some(inner) => inner.parse::<std::net::Ipv6Addr>().ok().map(std::net::IpAddr::V6),
        None => text.parse::<std::net::Ipv4Addr>().ok().map(std::net::IpAddr::V4),
    }
}

/// A port, 0 to 65535, written in decimal with no sign and no leading zero.
fn port_number(text: &str) -> Option<u32> {
    decimal(text).filter(|port| *port <= 65535)
}

/// `text` as a number if it is decimal digits with no leading zero, short
/// enough that no port-sized question can overflow it.
fn decimal(text: &str) -> Option<u32> {
    let digits = !text.is_empty() && text.len() <= 5 && text.bytes().all(|b| b.is_ascii_digit());
    if !digits || (text.len() > 1 && text.starts_with('0')) {
        return None;
    }
    text.parse().ok()
}

/// Why a `listen` entry cannot be accepted, if one of them is not a port, a
/// range, `0` or `*`, alone or after an interface.
///
/// **What it prevents: a grant that grants nothing, silently.** `8000-80`
/// and `70000` say a port nobody has; `localhost:8080` names an interface
/// by a name, which no bind is ever asked about, since a listener binds an
/// address (`listen_on("localhost", ..)` binds `127.0.0.1`); `0.0.0.00:8080`
/// is not an address at all. Each would load, pass `khora check` and match
/// nothing the program does.
///
/// Refused when the manifest loads, under `allow` as under `deny`, naming the
/// entry and the shapes that work, the same way a `network` grant with an
/// empty port is.
///
/// **An IPv4-mapped interface (`[::ffff:127.0.0.1]`) is refused too**, though
/// [`granted_listen`] reads it: a listener on an IPv6 address other than `::`
/// is bound IPv6 only, so no bind of the mapped address ever reaches anything,
/// and the entry the operator meant is the IPv4 one, which the refusal names.
fn unreadable_listen_entry(grants: &[String]) -> Option<String> {
    const SHAPES: &str = "Write a port (`8080`), a range (`8000-8099`), `0` for a port the operating \
                          system chooses, or `*` for any port, alone for every address or after one \
                          address (`127.0.0.1:8080`, `[::1]:*`). A port is 0 to 65535, and a range \
                          starts at 1";
    grants.iter().find_map(|g| {
        if let Some((v4, ports)) = mapped_interface(g) {
            return Some(format!(
                "`{g}` names an IPv4-mapped address, which a listener never binds: a socket on an \
                 IPv6 address is IPv6 only, so the entry could never be used. Write `{v4}:{ports}` \
                 to listen on {v4}"
            ));
        }
        if listen_entry(g).is_some() {
            return None;
        }
        match split_interface(g) {
            Some((interface, _)) if interface_of(interface).is_none() => Some(format!(
                "`{g}` does not name its interface as an address. A listening socket binds an \
                 address, written as one: `127.0.0.1`, `0.0.0.0`, or an IPv6 address in brackets \
                 (`[::1]`). {SHAPES}"
            )),
            Some(_) | None => Some(format!("`{g}` is not a port this program may listen on. {SHAPES}")),
        }
    })
}

/// The IPv4 address an entry's IPv4-mapped interface stands for, with the
/// entry's ports, or `None` for every other entry.
fn mapped_interface(entry: &str) -> Option<(std::net::Ipv4Addr, &str)> {
    let (interface, ports) = split_interface(entry)?;
    match interface_of(interface)? {
        std::net::IpAddr::V6(v6) => v6.to_ipv4_mapped().map(|v4| (v4, ports)),
        std::net::IpAddr::V4(_) => None,
    }
}

/// Matches `pattern` against `value`.
///
/// `**` matches any run of characters. `*` matches any run that does not cross
/// `boundary`, or any run at all when there is no boundary. Everything else is
/// literal.
///
/// Backtracking, and exponential on a pathological pattern — which a grant in a
/// manifest is not, being a handful of characters written by hand.
fn glob(pattern: &str, value: &str, boundary: Option<char>) -> bool {
    if let Some(rest) = pattern.strip_prefix("**") {
        return splits(value, value.len()).any(|at| glob(rest, &value[at..], boundary));
    }
    if let Some(rest) = pattern.strip_prefix('*') {
        let limit = boundary.and_then(|b| value.find(b)).unwrap_or(value.len());
        return splits(value, limit).any(|at| glob(rest, &value[at..], boundary));
    }
    match (pattern.chars().next(), value.chars().next()) {
        (None, None) => true,
        (None, Some(_)) | (Some(_), None) => false,
        (Some(p), Some(v)) => {
            p == v && glob(&pattern[p.len_utf8()..], &value[v.len_utf8()..], boundary)
        }
    }
}

/// Every character boundary in `value` up to and including `limit`.
fn splits(value: &str, limit: usize) -> impl Iterator<Item = usize> + '_ {
    (0..=limit).filter(|at| value.is_char_boundary(*at))
}

/// The `[fmt]` table.
///
/// Every setting is optional so that a manifest can override one knob without
/// having to restate the formatter's defaults, which live in the formatter.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct Fmt {
    /// `workspace = true`: take the whole table from `[workspace.fmt]`.
    #[serde(default)]
    pub workspace: bool,
    /// Whether indentation is spaces or tabs.
    #[serde(rename = "indent-style")]
    pub indent_style: Option<IndentStyle>,
    /// Columns per indentation level.
    ///
    /// Ignored when `indent_style` is `Tab`: the width of a tab is the
    /// reader's setting, which is the entire reason somebody picks tabs.
    #[serde(rename = "indent-width")]
    pub indent_width: Option<u8>,
}

// There was an `explicit-semicolons` here. It was never a setting: semicolons
// are required by the grammar, so `false` was not a value a project could
// choose, and a knob whose only legal position is the one it is already in
// misleads about what the formatter can be asked to do. Removed in 14.20b; the
// key still warns, with a sentence, from `audit::SEMICOLONS`.

impl Fmt {
    /// Whether nothing but `workspace = true` was written.
    pub(crate) fn is_only_the_flag(&self) -> bool {
        self.indent_style.is_none() && self.indent_width.is_none()
    }
}

/// What `indent-style` may say.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IndentStyle {
    /// `"space"`.
    Space,
    /// `"tab"`.
    Tab,
}

impl IndentStyle {
    /// The spelling used in the manifest.
    pub fn as_str(self) -> &'static str {
        match self {
            IndentStyle::Space => "space",
            IndentStyle::Tab => "tab",
        }
    }

    /// Parses a manifest spelling.
    pub fn from_name(name: &str) -> Option<IndentStyle> {
        match name {
            "space" => Some(IndentStyle::Space),
            "tab" => Some(IndentStyle::Tab),
            _ => None,
        }
    }
}

// Hand-written rather than `rename_all`, so that `from_name` is the single place
// the accepted spellings are listed and the rejection message can name them.
impl<'de> Deserialize<'de> for IndentStyle {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<IndentStyle, D::Error> {
        let name = String::deserialize(deserializer)?;
        IndentStyle::from_name(&name)
            .ok_or_else(|| de::Error::invalid_value(Unexpected::Str(&name), &"`space` or `tab`"))
    }
}

/// How loud a lint is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LintLevel {
    /// Do not report.
    Allow,
    /// Report, keep compiling.
    Warn,
    /// Report, fail the build.
    Deny,
}

impl LintLevel {
    /// The spelling used in the manifest.
    pub fn as_str(self) -> &'static str {
        match self {
            LintLevel::Allow => "allow",
            LintLevel::Warn => "warn",
            LintLevel::Deny => "deny",
        }
    }

    /// Parses a manifest spelling.
    pub fn from_name(name: &str) -> Option<LintLevel> {
        match name {
            "allow" => Some(LintLevel::Allow),
            "warn" => Some(LintLevel::Warn),
            "deny" => Some(LintLevel::Deny),
            _ => None,
        }
    }
}

impl fmt::Display for LintLevel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for LintLevel {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<LintLevel, D::Error> {
        let name = String::deserialize(deserializer)?;
        LintLevel::from_name(&name).ok_or_else(|| {
            de::Error::invalid_value(Unexpected::Str(&name), &"`allow`, `warn` or `deny`")
        })
    }
}

/// The `[lints]` table.
///
/// A map of lint name to configuration, plus the one key that is not a lint:
/// `workspace = true`, which takes the root's table whole.
///
/// **`workspace` is therefore not available as a lint name.** Cargo has the
/// same collision and resolves it the same way. A lint called `workspace`
/// would be a lint about workspaces, and it can be called something else.
///
/// Derefs to the map, so `manifest.lints["unused-capabilities"]` and iterating
/// read exactly as they did before the key existed.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Lints {
    /// `workspace = true`: take the whole table from `[workspace.lints]`.
    pub workspace: bool,
    /// The lints themselves, keyed by name.
    pub entries: BTreeMap<String, Lint>,
}

impl Deref for Lints {
    type Target = BTreeMap<String, Lint>;

    fn deref(&self) -> &BTreeMap<String, Lint> {
        &self.entries
    }
}

impl<'a> IntoIterator for &'a Lints {
    type Item = (&'a String, &'a Lint);
    type IntoIter = std::collections::btree_map::Iter<'a, String, Lint>;

    fn into_iter(self) -> Self::IntoIter {
        self.entries.iter()
    }
}

impl FromIterator<(String, Lint)> for Lints {
    fn from_iter<I: IntoIterator<Item = (String, Lint)>>(entries: I) -> Lints {
        Lints { workspace: false, entries: entries.into_iter().collect() }
    }
}

impl<'de> Deserialize<'de> for Lints {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Lints, D::Error> {
        deserializer.deserialize_map(LintsVisitor)
    }
}

struct LintsVisitor;

impl<'de> Visitor<'de> for LintsVisitor {
    type Value = Lints;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a table of lint names, optionally with `workspace = true`")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Lints, A::Error> {
        let mut out = Lints::default();
        while let Some(key) = map.next_key::<String>()? {
            if key == "workspace" {
                out.workspace = map.next_value::<bool>()?;
            } else {
                out.entries.insert(key, map.next_value::<Lint>()?);
            }
        }
        Ok(out)
    }
}

/// One entry of the `[lints]` table.
///
/// Written either as a bare level (`unused-capabilities = "deny"`) or as a table
/// carrying the level plus knobs the lint itself defines
/// (`cyclomatic-complexity = { level = "warn", max = 15 }`).
///
/// **The same key can name a lint group**, and a group is always a table whose
/// `level` is optional (`[lints.idiomatic]` alone switches it on). This crate
/// cannot tell the two apart: the groups are files found beside `std` or named
/// under `[lint-groups]`, and reading them is `khora-lint`'s job. So `level` is
/// optional here, [`Lint::bare`] records which spelling was used, and
/// `khora_lint` refuses a lint table with no `level` and a group written as a
/// bare string. Checking either here would mean guessing which one the key is.
#[derive(Debug, Clone, PartialEq)]
pub struct Lint {
    /// How loud the lint is, or every member of the group, when written.
    pub level: Option<LintLevel>,
    /// Whether this was the bare-string form, `name = "warn"`.
    ///
    /// A group refuses it and a lint accepts it, so the difference has to
    /// survive parsing.
    pub bare: bool,
    /// Everything in the table other than `level`.
    ///
    /// Deliberately untyped and unvalidated: the set of knobs belongs to
    /// whichever lint pass reads them, and this crate has no register of lints.
    /// That is also why the unknown-key audit leaves lint tables alone.
    pub options: BTreeMap<String, toml::Value>,
}

impl Lint {
    /// A lint set to `level` with no options, as the bare-string form produces.
    pub fn new(level: LintLevel) -> Lint {
        Lint { level: Some(level), bare: true, options: BTreeMap::new() }
    }

    /// Looks up one lint-defined option, such as `max`.
    pub fn option(&self, name: &str) -> Option<&toml::Value> {
        self.options.get(name)
    }
}

impl<'de> Deserialize<'de> for Lint {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Lint, D::Error> {
        // `deserialize_any` rather than an untagged enum: TOML is self-describing,
        // and untagged would buffer the value first, which costs the spans that
        // make a bad `level` reportable at its own line.
        deserializer.deserialize_any(LintVisitor)
    }
}

struct LintVisitor;

impl<'de> Visitor<'de> for LintVisitor {
    type Value = Lint;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a lint level string, or a table with a `level` key")
    }

    fn visit_str<E: de::Error>(self, value: &str) -> Result<Lint, E> {
        LintLevel::from_name(value).map(Lint::new).ok_or_else(|| {
            de::Error::invalid_value(Unexpected::Str(value), &"`allow`, `warn` or `deny`")
        })
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Lint, A::Error> {
        let mut level = None;
        let mut options = BTreeMap::new();
        while let Some(key) = map.next_key::<String>()? {
            if key == "level" {
                if level.is_some() {
                    return Err(de::Error::duplicate_field("level"));
                }
                level = Some(map.next_value::<LintLevel>()?);
            } else {
                options.insert(key, map.next_value::<toml::Value>()?);
            }
        }
        Ok(Lint { level, bare: false, options })
    }
}

/// The `[toolchain]` table: which Khora builds this project.
///
/// ```toml
/// [toolchain]
/// version = "0.1.0"
/// ```
///
/// **In this file rather than one of its own.** Rust and Node both keep the
/// toolchain apart -- `rust-toolchain.toml`, `.nvmrc` -- on the argument that a
/// compiler version is not a property of the package. It is a good argument and
/// it loses to a simpler one: a project with two files describing how to build
/// it has two files that must both be found and both be committed, and only one
/// that anybody remembers. One file that says everything is easier to keep true.
///
/// A version named here and not installed is an error, never a fallback. See
/// `khora-toolchain`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Toolchain {
    /// Which Khora builds this project: an exact version, or a channel.
    ///
    /// **Required, because the table exists to answer one question and a
    /// `[toolchain]` that does not answer it is furniture.** It is not an
    /// `Option`, so an empty table is serde's "missing field `version`"
    /// reported at the table's own span rather than a pin that silently is not
    /// one.
    ///
    /// **An exact version is the one to commit.** `0.2.0` means every machine
    /// runs the same compiler, which is the whole reason a pin exists. There
    /// are no *ranges*: a range needs a resolver, and a resolver reintroduces
    /// exactly what the pin removes -- two machines agreeing on the constraint
    /// and disagreeing on the compiler.
    ///
    /// **`latest` and `latest.rc` are channels, and are deliberately not
    /// reproducible.** They mean "the newest toolchain installed on this
    /// machine" -- stable only, or release candidates too -- so the same commit
    /// builds under different compilers on different machines, and under a new
    /// one on this machine the moment anything installs it. That is a real cost
    /// and they exist anyway, because the project that most needs to build
    /// against the newest compiler is the one developing the compiler. Use them
    /// while testing; write a version when the answer has to be the same twice.
    ///
    /// **Resolved against what is installed, never over the network.** A
    /// channel that asked GitHub what the newest release was would put an HTTP
    /// request in front of every `khora` invocation, including the ones an
    /// editor makes on every keystroke, and would make the compiler unusable on
    /// a train. `khora update` is how a new toolchain arrives; a channel only
    /// decides which of the ones already here to run.
    pub version: String,
}

/// One entry of the `[dependencies]` table.
///
/// Either `path`, a directory relative to the manifest, or `git` with one of
/// `rev` (a commit, tag or branch) or `version` (a requirement resolved
/// against the repository's version tags).
///
/// **`std` is not among these.** The standard library is found beside the
/// compiler, the way `rustc` finds its sysroot, so a program that has never
/// written a manifest still has one. Declaring it would be a line every
/// package repeats and no package can get wrong.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Dependency {
    /// A version requirement on a `git` dependency, resolved against the
    /// repository's `v<semver>` tags (`<subdir>/v<semver>` for a package in a
    /// subdirectory). Checked when the manifest is read: see
    /// [`crate::Requirement`].
    #[serde(default)]
    pub version: Option<String>,
    /// Reserved: a dependency named differently from the package it is.
    ///
    /// Read only to be refused. Two majors of one package under two names
    /// would need the compiler to mount a package's module tree under a root
    /// other than its own name, which it cannot; a manifest that wrote it
    /// and had it ignored would build the other name's package.
    #[serde(default)]
    pub package: Option<String>,
    /// Where the package is, relative to this manifest.
    #[serde(default)]
    pub path: Option<String>,
    /// Where in the repository the package is, for a git dependency.
    ///
    /// **A git URL names a repository and not a package**, and the two are the
    /// same thing only in the simplest layout. `packages/postgres` lives inside
    /// a repository that is mostly a compiler, and without this there is no way
    /// to say so — the resolver looked for `khora.toml` at the root, found the
    /// wrong one or none, and the package was simply unreachable.
    #[serde(default, rename = "subdir")]
    pub subdir: Option<String>,
    /// A git repository to fetch the package from.
    ///
    /// **Added in phase 10.2, ahead of the registry**, because a `path`
    /// dependency does not exercise any of what a package manager is for:
    /// nothing is fetched, so nothing is hashed, pinned or cached, and a
    /// lockfile over paths alone records almost nothing. A git source is the
    /// smallest one that is really a source.
    #[serde(default)]
    pub git: Option<String>,
    /// The revision to take from `git` -- a commit id, a tag or a branch.
    ///
    /// Resolved to a full commit id before it reaches `khora.lock`, so a
    /// locked build cannot change under a moved tag.
    #[serde(default)]
    pub rev: Option<String>,
    /// A tag to take from `git`. Spelled separately from `rev` because that is
    /// how people think about it; they mean the same thing here.
    #[serde(default)]
    pub tag: Option<String>,
}

impl Dependency {
    /// Whether this says where the package comes from at all.
    ///
    /// A dependency with neither is the mistake worth naming: it parses, and
    /// then resolves to nothing.
    pub fn is_located(&self) -> bool {
        self.version.is_some() || self.path.is_some() || self.git.is_some()
    }
}

/// The `[build]` table.
///
/// Build steps run as sandboxed WASM plugins instead of arbitrary host code, so
/// `plugin` names a plugin and version rather than pointing at a script.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct Build {
    /// Target triple, such as `x86_64-unknown-linux-musl`.
    pub target: Option<String>,
    /// Build plugin, such as `protobuf-compiler@2.1`.
    pub plugin: Option<String>,
    /// Native libraries to link, named as the linker names them: `link =
    /// ["pq"]` becomes `-lpq`.
    ///
    /// **Only the root package's list is read.** A dependency may ship an
    /// archive and declare `extern fn` against it, but it cannot put a flag on
    /// your link line -- a transitive package quietly linking a native library
    /// into your program is a supply-chain hole with no signal. The package
    /// does the work and documents one line for you to add, so every native
    /// library a program links can be read off its own manifest.
    #[serde(default)]
    pub link: Vec<String>,
    /// Directories to search for the libraries named in `link`, relative to the
    /// manifest.
    #[serde(default, rename = "link-search")]
    pub link_search: Vec<String>,
}

/// One entry of the `[tasks]` table.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct Task {
    /// One-line summary, shown when tasks are listed.
    pub description: Option<String>,
    /// The command line to run, handed to the platform shell.
    ///
    /// **This is not `build.rs` coming back.** `docs/project.md` §4.1 replaces
    /// arbitrary build-time host code with sandboxed WASM plugins, and the
    /// argument there is about a *dependency* running code on your machine
    /// because you fetched it. A task runs only when somebody types
    /// `khora run <name>` in a manifest they are standing in; nothing reaches
    /// it during resolution, fetching or building, and a dependency's tasks
    /// are never even read. `docs/design/tasks.md`.
    ///
    /// A task with no `run` is a grouping -- `ci` exists to depend on three
    /// other things -- unless its name is one of the toolchain's own verbs, in
    /// which case it runs that.
    pub run: Option<String>,
    /// Tasks that must finish first.
    ///
    /// Not resolved here. §4.1's own example depends on `lint`, `test` and
    /// `build`, none of which it declares, so a name may well refer to a
    /// built-in; only the runner knows the full set and can find a cycle.
    #[serde(default)]
    pub depends_on: Vec<String>,
}

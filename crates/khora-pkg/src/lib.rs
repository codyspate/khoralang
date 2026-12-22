//! Dependency resolution, the lockfile, the package store and the task runner.
//!
//! What turns a directory of `.kh` files into a package somebody else can
//! depend on. Roadmap phase 10.2.
//!
//! The shape is conventional on purpose — a manifest names dependencies, a
//! resolver turns those into exact sources, a lockfile records what it decided,
//! and a content-addressed store holds the results. Two things are worth
//! knowing before reading further:
//!
//! - **Versions are chosen by Minimal Version Selection.** A `rev` names one
//!   commit and a `path` one directory; a `version` requirement is resolved
//!   against the repository's version tags, taking for each package the
//!   highest minimum anybody asked for, never the newest release. `resolve`
//!   explains it, `versions` has the tags.
//! - **A git package is pinned twice**, to a commit id and to the SHA-256 of
//!   what that commit produced. The second is not redundant with the first;
//!   `lock` explains why.
//!
//! Nothing here compiles anything. It answers "which directories", and the
//! compiler is handed the answer.

#![deny(missing_docs)]

mod compilation;
mod fetch;
pub mod git;
mod hash;
pub mod index;
mod install;
mod links;
mod lock;
mod offered;
pub mod reach;
mod resolve;
pub mod sbom;
mod source;
mod store;
pub mod tasks;
pub mod versions;

pub use compilation::{compilation, module_belongs_to, Compilation, SourceMode};
pub use hash::{tree as hash_tree, ContentHash};
pub use install::{install, update, Asked, Before, Installed, OtherLine, Outcome, Pinned, Raised, Updated};
pub use lock::{Lockfile, LockedPackage, FORMAT_VERSION, LOCKFILE};
pub use offered::{export, offered_files, unimportable};
pub use resolve::{lock_path_for, resolve, resolve_at, resolve_cached, resolve_moving, Moving, Resolution, Resolved};
pub use sbom::cyclonedx;
pub use source::Source;
pub use store::Store;
pub use versions::set_offline;

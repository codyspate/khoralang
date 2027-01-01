//! The build cache.
//!
//! `khora build` over inputs it has already built returns the artifact it
//! produced last time instead of producing it again. Roadmap 14.17.
//!
//! # Why this one is a proof and most are a bet
//!
//! Every build cache is a bet that the key captures everything that could
//! change the output. Turborepo hashes inputs and hopes; the usual way it
//! loses is a toolchain difference nobody hashed. 13.10 made
//! `KHORA_PROFILE=release` bit-for-bit reproducible — measured, not assumed —
//! so for that profile the bet is settleable: **the same key provably produces
//! the same bytes**, and the test that builds twice and compares proves it
//! rather than asserting it.
//!
//! So the key has to be honest, and the interesting part is what is in it
//! beyond the source:
//!
//! - **The compiler binary itself**, hashed, not `khora --version`. A version
//!   string is constant across every dev build out of `target/debug`, and a
//!   cache that served an artifact from the compiler you had ten minutes ago
//!   would be worse than no cache in exactly the repository that has to trust
//!   it most.
//! - **The linker binary.** Khora emits an object and a C driver links it, so
//!   the driver's bytes are in the output's. This is the difference the
//!   roadmap says other caches lose to.
//! - **The runtime archive.** Every executable links `khora-rt` statically.
//! - **The target triple, the profile, and whether debug information is on**,
//!   because `KHORA_DEBUG` overrides the profile in both directions.
//!
//! Hashing two large binaries on every build would cost more than it saves, so
//! a file's digest is memoized against its size and modification time. The
//! first build after a compiler changes pays for the hash; every one after it
//! pays for a `stat`.
//!
//! **A stat is not a content hash, and pretending otherwise is how a cache
//! goes wrong.** Two writes inside one filesystem timestamp tick are
//! indistinguishable, so a memo trusted on size and mtime alone can describe
//! contents that are no longer there. Git has the same problem and calls those
//! entries *racily clean*; the answer here is the same shape. The memo is only
//! believed when it was recorded **strictly after** the file it describes was
//! last written — the memo file's own mtime is the record of when the hash was
//! taken, and a subject that is not older than its record may have changed
//! since. In the steady state the compiler was built minutes ago and every
//! build pays for a `stat`; right after a rebuild, which is exactly when it
//! matters, the memo is distrusted and the file is read.
//!
//! A unit test in this module writes two different three-byte files in
//! microseconds, which is the degenerate case a size-and-mtime memo gets
//! wrong. It was written to check the claim and it failed, which is why the
//! rule above exists.
//!
//! # Debug information puts paths in the key
//!
//! A debug build embeds each source file's absolute path in DWARF or a PDB, so
//! two checkouts of identical content do not produce identical artifacts.
//! When debug information is on, the paths go into the key; when it is off
//! they do not, and two checkouts share an entry. That is not a special case
//! bolted on — it is the same rule as everything else here, which is that the
//! key holds exactly what the output depends on.
//!
//! Note the honest limit that follows: **`debug` is not bit-for-bit
//! reproducible on Windows** — 12.9 measured it, and what varies is inside
//! lld-link's PDB emission. A debug hit therefore returns *an* artifact built
//! from these inputs by this toolchain, which is what a fresh build would also
//! have given you, but not necessarily the same bytes as one run right now.
//! The release claim is the strong one.
//!
//! # A file that has just been linked is not always readable yet
//!
//! On Windows an executable the linker finished writing a moment ago is
//! routinely held open by something else — a virus scanner, the search
//! indexer — for long enough that opening it to read fails. Under a parallel
//! test run that stops being rare, and the symptom is the worst kind: a build
//! that silently does not go into the cache, and a next build that silently
//! misses.
//!
//! Every read of a freshly written artifact therefore retries for a fraction
//! of a second before giving up. That is an accommodation for one platform's
//! behavior and not a workaround for a race of our own: nothing here writes a
//! file another part of this process is reading.
//!
//! # A cache never fails a build
//!
//! An unwritable directory, a corrupt entry, a linker that cannot be found:
//! every one of those is a miss and at most a warning. The moment a cache can
//! break a build is the moment people start passing `--no-cache` by reflex,
//! and then it may as well not exist.

use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use anyhow::{Context, Result};
use khora_codegen_llvm::staging::{is_staging, retrying, Staging};
use sha2::{Digest, Sha256};

/// What a build is, for the purpose of naming its output.
///
/// **In the key, so that one package's program and its test binary are two
/// entries.** All three are built from the same sources by the same toolchain
/// and differ only in the entry point, so a key without this would hand
/// `khora test` the program and `khora build` the test runner.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// An executable.
    Executable,
    /// A shared library, which also has a C header beside it.
    Library,
    /// The executable `khora test` builds, which runs the `test` blocks.
    Tests,
    /// The executable `khora bench` builds, which times the `bench` blocks.
    Benches,
}

impl Kind {
    fn name(self) -> &'static str {
        match self {
            Kind::Executable => "exe",
            Kind::Library => "lib",
            Kind::Tests => "tests",
            Kind::Benches => "benches",
        }
    }
}

/// Everything a build's output depends on.
pub struct Inputs<'a> {
    /// Every source file the build compiles, with its path.
    pub sources: &'a [(PathBuf, String)],
    /// `debug` or `release`.
    pub profile: &'static str,
    /// Whether debug information is emitted.
    pub debug_info: bool,
    /// Executable or library.
    pub kind: Kind,
    /// What `[build]` asks the linker for.
    pub natives: Natives,
    /// For a test or bench harness, the sources whose blocks it runs, by
    /// content: the package's own, and no dependency's. Empty otherwise.
    ///
    /// **In the key because the sources do not decide it.** Which files are
    /// the package's is a question of where the package boundary falls, and a
    /// path joins the key only with debug information on. Without this, two
    /// packages with the same source texts and a different boundary -- an app
    /// with a library beside it as a dependency, and one package holding both
    /// files -- share a release harness, and the second runs the first's set
    /// of tests. (A harness from a compiler before this field existed is
    /// already a miss: the compiler binary is in the key.)
    pub own: Vec<String>,
}

/// The native libraries a build links, as the key needs to see them.
///
/// **What this prevents: a cached artifact served after `[build] link`
/// changed.** Only an archive found under `link-search` can be hashed, so a
/// name the linker satisfies from a system directory (`link = ["z"]` for
/// zlib) was in no part of the key: removing it reused the artifact that had
/// linked it, and the next uncached build failed with an undefined
/// `zlibVersion`. The names and the search directories are part of what the
/// linker is told, so they are part of the key, whether or not anything was
/// found for them.
///
/// What it costs: a system library that changes on disk is still not seen.
/// The key holds its name, not its bytes, because which file the system
/// linker would pick is the linker's question and not answered here.
#[derive(Debug, Clone, Default)]
pub struct Natives {
    /// The archives found under `link-search`, resolved to real paths and
    /// hashed by content: a changed archive is a changed program even when
    /// every source is identical.
    pub archives: Vec<PathBuf>,
    /// `build.link`, in the order written.
    pub link: Vec<String>,
    /// `build.link-search` as written, in the order written. As written
    /// rather than resolved, so two checkouts of one package share a key, as
    /// they do for sources; what was found there is in `archives` by content.
    pub search: Vec<String>,
}

/// The cache directory, and the questions asked of it.
pub struct Cache {
    root: PathBuf,
}

/// Why a lookup did not answer.
///
/// **A cache that cannot say why it missed is a cache nobody can maintain.**
/// Set `KHORA_CACHE_EXPLAIN=1` and `khora build` prints the key and this. It
/// exists because a flaky test said "built" where it expected "reused" and
/// there was nothing else to read.
#[derive(Debug)]
pub enum Miss {
    /// Nothing has been built with this key, and nothing has been built at all.
    ///
    /// The ordinary first build, and the only miss worth staying quiet about.
    ///
    /// **This target, not this machine.** The first version asked whether the
    /// *cache* was empty, which is a question about everything anybody has ever
    /// built here. A second project on the same machine therefore reported its
    /// first build as a key that had moved, and every word of that message was
    /// false: nothing had moved, no input had changed, and the three keys it
    /// listed belonged to somebody else. It was found by depending on
    /// `packages/postgres` from outside the repository -- the first thing a new
    /// user does, and the first thing they would have seen.
    NoEntry,
    /// This target built before under a different key.
    ///
    /// **The interesting failure**, and the reason the variant exists: a tree
    /// that has not changed should produce the key it produced last time, so a
    /// key that moved anyway means an input moved that nobody meant to move.
    /// The previous key is carried rather than a sample of unrelated ones,
    /// because "yours was X and is now Y" is a question `KHORA_CACHE_EXPLAIN`
    /// can answer and "somebody has built 1751 other things" is not.
    KeyMoved {
        /// What this target built under last time.
        previous: String,
    },
    /// This target built before under this same key, and the entry is gone.
    ///
    /// Not an anomaly -- `khora cache --clear`, or a pruned or moved cache
    /// directory -- but worth saying, because the alternative is a rebuild that
    /// looks unexplained to somebody who expected a hit.
    Evicted,
    /// The entry is there and does not record what it holds.
    NoRecord,
    /// The entry records an artifact it does not have.
    NoArtifact,
    /// The artifact could not be read.
    Unreadable(String),
    /// The artifact is not the one the entry recorded.
    Mismatch,
}

impl std::fmt::Display for Miss {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Miss::NoEntry => f.write_str("nothing has been built with this key"),
            Miss::KeyMoved { previous } => write!(
                f,
                "the key moved. This target last built under {}, and nothing is \
                 stored under the key it has now. `KHORA_CACHE_EXPLAIN=1` names \
                 the input that changed",
                &previous[..12.min(previous.len())]
            ),
            Miss::Evicted => f.write_str(
                "the entry for this key is gone, though this target built under it before",
            ),
            Miss::NoRecord => f.write_str("the entry does not say what it holds"),
            Miss::NoArtifact => f.write_str("the entry has no artifact"),
            Miss::Unreadable(why) => write!(f, "the artifact could not be read: {why}"),
            Miss::Mismatch => f.write_str("the artifact is not what the entry recorded"),
        }
    }
}

/// One entry, found.
pub struct Hit {
    /// The artifact itself.
    pub artifact: PathBuf,
    /// The C header, for a library build.
    pub header: Option<PathBuf>,
    /// The key, for a message.
    pub key: String,
}

impl Cache {
    /// The cache under `$KHORA_HOME/cache`, or `~/.khora/cache`.
    pub fn open() -> Result<Cache> {
        // `home` already reads `KHORA_HOME`, which is how the tests point
        // every part of the toolchain at one scratch directory at once.
        let root = khora_toolchain::home()?.join("cache");
        std::fs::create_dir_all(root.join("build"))
            .with_context(|| format!("creating the build cache at {}", root.display()))?;
        std::fs::create_dir_all(root.join("ids"))?;
        Ok(Cache { root })
    }

    /// Where the cache lives, for `khora cache`.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The key for a build, or `None` if the toolchain cannot be identified.
    ///
    /// `None` rather than an error: a build with no linker is about to fail
    /// for a reason the cache is not, and a cache that turns "no linker found"
    /// into "could not compute a cache key" has buried the message that
    /// matters.
    pub fn key(&self, inputs: &Inputs<'_>) -> Option<String> {
        let compiler = self.identity(&std::env::current_exe().ok()?)?;
        let linker = self.identity(&khora_codegen_llvm::toolchain::linker()?)?;
        // A library links the runtime too, so it is in both keys. A build that
        // cannot find the archive is about to fail; miss, and let it say so.
        let runtime = self.identity(&khora_codegen_llvm::toolchain::runtime_archive()?)?;

        let mut hasher = Sha256::new();
        let mut field = |bytes: &[u8]| {
            // Length-prefixed, so that two adjacent fields cannot be slid into
            // each other -- the same reason `khora_pkg::hash` does it.
            hasher.update((bytes.len() as u64).to_le_bytes());
            hasher.update(bytes);
        };

        if Cache::explaining() {
            eprintln!(
                "khora: key from compiler {} linker {} runtime {} target {:?} profile {} \
                 debug {} kind {}",
                &compiler[..12],
                &linker[..12],
                &runtime[..12],
                khora_db::target_triple(),
                inputs.profile,
                inputs.debug_info,
                inputs.kind.name()
            );
        }
        field(b"khora-build-cache/1");
        field(compiler.as_bytes());
        field(linker.as_bytes());
        field(runtime.as_bytes());
        field(khora_db::target_triple().unwrap_or_default().as_bytes());
        field(inputs.profile.as_bytes());
        field(&[u8::from(inputs.debug_info)]);
        field(inputs.kind.name().as_bytes());
        // **Native libraries by content, for the same reason as the runtime.**
        // A `-l` archive is linked into the artifact, so an archive that
        // changed produces a different program from identical sources -- and a
        // key that ignored it would serve the previous build's behavior with
        // no way to tell. Rebuilding the C library and getting the old answer
        // is the exact failure this prevents.
        for archive in inputs.natives.archives.iter() {
            // `?` rather than a match: an archive that is named and not found
            // means the link is about to fail, so miss and let the linker
            // explain rather than caching a key built from a hole.
            let digest = self.identity(archive)?;
            field(digest.as_bytes());
        }
        // **And what the linker is told, by name**, which is the only part of
        // a system library this can see. `Natives` has the failure. Counted,
        // so that a name cannot slide from one list into the other.
        field(&(inputs.natives.link.len() as u64).to_le_bytes());
        for name in &inputs.natives.link {
            field(name.as_bytes());
        }
        field(&(inputs.natives.search.len() as u64).to_le_bytes());
        for dir in &inputs.natives.search {
            field(dir.as_bytes());
        }
        // **The representation, because it is not in the sources.**
        // `KHORA_UNBOXED` decides whether a small record is a heap object or a
        // machine word, which changes every object file the compiler emits and
        // nothing the key would otherwise see. Without it, a build with the
        // switch flipped is handed the artifact built the other way --
        // silently, and reported as reused, which is a confusing way to
        // measure nothing. `docs/errata.md` 85.
        //
        // The *answer* rather than the variable, so that unset and `1` -- two
        // spellings of the same build -- share a key instead of each paying
        // for the other's miss. Any staging switch of this kind belongs here.
        field(&[u8::from(khora_codegen_llvm::unboxing_enabled())]);
        // `KHORA_RC_LOCAL` for the same reason: it decides whether a local
        // object's count is a locked read-modify-write or a plain add in
        // every function emitted, and nothing in the sources says which.
        field(&[u8::from(khora_codegen_llvm::local_counts_enabled())]);
        // **Whether the build is timed.** Not because the artifact differs --
        // it does not -- but because a build answered from the cache prints no
        // phase, so `KHORA_TIMINGS=1` after an untimed build said `reused` and
        // nothing about where the time went. Keyed rather than bypassed, so a
        // second timed build with nothing changed is still reused: the cost
        // of a build with nothing to do is a thing worth timing too.
        field(&[u8::from(khora_codegen_llvm::timings_wanted())]);
        // Sorted, so the order files were walked in is not part of it.
        let mut own: Vec<&String> = inputs.own.iter().collect();
        own.sort();
        field(&(own.len() as u64).to_le_bytes());
        for text in own {
            field(text.as_bytes());
        }

        // Sorted by content rather than by path, so the order does not depend
        // on where the checkout is. Paths join the key only when debug
        // information is on, because that is the only thing that puts them in
        // the output.
        let mut sources: Vec<&(PathBuf, String)> = inputs.sources.iter().collect();
        sources.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.cmp(&b.0)));
        field(&(sources.len() as u64).to_le_bytes());
        for (path, text) in sources {
            if Cache::explaining() {
                let mut one = Sha256::new();
                one.update(text.as_bytes());
                eprintln!(
                    "khora:   source {} {:x}",
                    absolute(path).display(),
                    one.finalize()
                );
            }
            if inputs.debug_info {
                // **Absolute.** `khora build .` hands the compiler relative
                // paths -- `.\src\main.kh` -- and a relative path is the same
                // string in every project, so hashing it would have made this
                // whole clause do nothing: two checkouts with identical
                // content would share a debug entry, and one would get the
                // other's paths inside its debug information. Found by two
                // separate tests reporting the same key.
                field(absolute(path).to_string_lossy().as_bytes());
            }
            field(text.as_bytes());
        }

        Some(format!("{:x}", hasher.finalize()))
    }

    /// The entry for `key`, if there is a sound one, and why not if not.
    ///
    /// The entry for `key`, if there is a sound one.
    ///
    /// The artifact is hashed and compared against what the entry recorded. A
    /// rename is atomic so a half-written entry should not exist, but "should
    /// not" is what a cache says right before it hands somebody a truncated
    /// binary, and the check costs milliseconds against a build.
    pub fn lookup(&self, key: &str, target: &Path) -> Result<Hit, Miss> {
        let entry = self.root.join("build").join(key);
        if !entry.is_dir() {
            // Which of the three it is decides whether anything is wrong, so it
            // is worked out here rather than left to the reader.
            return Err(match self.last_key(target) {
                None => Miss::NoEntry,
                Some(previous) if previous == key => Miss::Evicted,
                Some(previous) => Miss::KeyMoved { previous },
            });
        }
        let artifact = entry.join("artifact");
        let Ok(recorded) = std::fs::read_to_string(entry.join("artifact.sha256")) else {
            return Err(Miss::NoRecord);
        };
        if !artifact.is_file() {
            return Err(Miss::NoArtifact);
        }
        match hash_file(&artifact) {
            Err(why) => return Err(Miss::Unreadable(format!("{why:#}"))),
            Ok(found) if found != recorded.trim() => return Err(Miss::Mismatch),
            Ok(_) => {}
        }
        let header = entry.join("header.h");
        Ok(Hit {
            artifact,
            header: header.is_file().then_some(header),
            key: key.to_string(),
        })
    }

    /// Whether `KHORA_CACHE_EXPLAIN` asked for the key and the verdict.
    pub fn explaining() -> bool {
        std::env::var_os("KHORA_CACHE_EXPLAIN").is_some_and(|value| value != "0")
    }

    /// Where this target's last key is recorded.
    ///
    /// **Absolute, always.** A relative `build/app.exe` means a different file
    /// in every directory it is typed in, and two projects sharing that spelling
    /// would share a marker -- which is the collision this whole marker exists
    /// to stop, reintroduced one level down. `std::path::absolute` does not
    /// require the file to exist, which matters because on a first build it
    /// does not.
    fn marker(&self, target: &Path) -> PathBuf {
        let full = std::path::absolute(target).unwrap_or_else(|_| target.to_path_buf());
        let mut hasher = Sha256::new();
        hasher.update(full.to_string_lossy().as_bytes());
        self.root.join("targets").join(format!("{:x}", hasher.finalize()))
    }

    /// The key this target last built under, if it has built before.
    ///
    /// An unreadable or absent marker is `None`, which reports a first build.
    /// Being wrong in that direction costs a message nobody sees; being wrong
    /// in the other prints an alarm about a machine that is working.
    fn last_key(&self, target: &Path) -> Option<String> {
        let text = std::fs::read_to_string(self.marker(target)).ok()?;
        let key = text.trim().to_string();
        if key.is_empty() { None } else { Some(key) }
    }

    /// Records that `target` built under `key`.
    ///
    /// Best-effort: a marker that cannot be written costs the *next* build a
    /// message, and nothing else. It is not worth failing a build that
    /// succeeded.
    pub fn remember(&self, target: &Path, key: &str) {
        let marker = self.marker(target);
        if let Some(parent) = marker.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = std::fs::write(marker, key);
    }

    /// What a build's lints depend on, or `None` if the compiler cannot be
    /// identified: the compiler, which lints are denied, and every source with
    /// its path, which decides what `misplaced-main` says of it, and with
    /// whether it is `linted`.
    ///
    /// **That last one because neither the paths nor the texts say it.** A
    /// dependency kept inside the package becomes part of it when its manifest
    /// is deleted, with every file where it was, and a mistake in it was then
    /// built on the answer from when nobody asked.
    ///
    /// Not the profile, the target or the linker, so a debug and a release
    /// build share an answer.
    pub fn lint_digest(
        &self,
        sources: &[(PathBuf, String)],
        linted: impl Fn(&Path) -> bool,
        denied: &[&str],
    ) -> Option<String> {
        let mut hasher = Sha256::new();
        let mut field = |bytes: &[u8]| {
            hasher.update((bytes.len() as u64).to_le_bytes());
            hasher.update(bytes);
        };
        field(b"khora-lints/1");
        field(self.identity(&std::env::current_exe().ok()?)?.as_bytes());
        field(&(denied.len() as u64).to_le_bytes());
        for lint in denied {
            field(lint.as_bytes());
        }
        // In the order given, which is by path.
        for (path, text) in sources {
            field(absolute(path).to_string_lossy().as_bytes());
            field(&[u8::from(linted(path))]);
            field(text.as_bytes());
        }
        Some(format!("{:x}", hasher.finalize()))
    }

    /// Whether the denied lints found nothing in `asked` when its files were
    /// what `digest` says.
    ///
    /// **What it saves: type-checking a program to hand back the one already
    /// built.** Only a clean answer is kept, so a refusal is worked out and
    /// printed every time.
    pub fn lints_were_clean(&self, asked: &Path, digest: &str) -> bool {
        std::fs::read_to_string(self.lint_marker(asked)).is_ok_and(|kept| kept.trim() == digest)
    }

    /// Records that they found nothing. Best-effort, as [`Cache::remember`].
    pub fn remember_clean_lints(&self, asked: &Path, digest: &str) {
        let marker = self.lint_marker(asked);
        if let Some(parent) = marker.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = std::fs::write(marker, digest);
    }

    /// One per path asked about, written over by the next answer, so what is
    /// kept does not grow with every edit.
    fn lint_marker(&self, asked: &Path) -> PathBuf {
        self.root.join("lints").join(self.marker(asked).file_name().unwrap_or_default())
    }

    /// Where a program goes that cannot be built to `target`, because a file
    /// somebody wrote is there.
    ///
    /// **One place per target, kept until `khora cache --clear`**, so that a
    /// test binary can still be started again under a debugger. Absolute,
    /// because `khora run --cwd` and `khora publish` start it from another
    /// directory.
    pub fn aside(&self, target: &Path) -> Result<PathBuf> {
        let name = target.file_name().unwrap_or_default();
        let place = self.root.join("aside").join(self.marker(target).file_name().unwrap_or_default());
        std::fs::create_dir_all(&place).with_context(|| format!("creating {}", place.display()))?;
        Ok(std::path::absolute(&place).unwrap_or(place).join(name))
    }

    /// Records a freshly built artifact under `key`.
    ///
    /// Built in a [`Staging`] directory and renamed, so an interrupted store
    /// leaves a stray directory, which the next one removes, rather than an
    /// entry a later build trusts. Two processes racing both succeed: the
    /// loser's rename fails and the answer it wanted is what the winner put
    /// there.
    pub fn store(&self, key: &str, artifact: &Path, header: Option<&Path>) -> Result<()> {
        let destination = self.root.join("build").join(key);
        if destination.is_dir() {
            return Ok(());
        }
        let staging = Staging::within(&self.root.join("build"))?;
        let staged = staging.path("entry");
        std::fs::create_dir(&staged)?;

        let stored = staged.join("artifact");
        copy(artifact, &stored)
            .with_context(|| format!("copying {} into the cache", artifact.display()))?;
        // **The copy is hashed, not the original.** Hashing the source and
        // storing the destination records a digest for bytes that are only
        // assumed to be the same ones, and a later lookup that compares them
        // and disagrees becomes a silent miss with nothing to read.
        std::fs::write(staged.join("artifact.sha256"), hash_file(&stored)?)?;
        if let Some(header) = header {
            if header.is_file() {
                copy(header, &staged.join("header.h"))?;
            }
        }

        // Retried, because **renaming a directory on Windows fails while
        // anything inside it is open** and the artifact was written seconds
        // ago -- see the module comment. Swallowed only when the destination
        // is now there, which is the lost-race case and the only one where
        // there is nothing to say; anything else is a cache that quietly
        // stopped working, which is how a build cache dies.
        if staging.publish("entry", &destination).is_err() && !destination.is_dir() {
            anyhow::bail!("could not move the entry into {}", destination.display());
        }
        drop(staging);
        // **Trimmed on the way out of a write, not on the way into a read.** A
        // hit should cost nothing beyond the copy, and this is the only moment
        // the cache is known to have grown.
        self.evict();
        Ok(())
    }

    /// Puts a hit where the build was going to put its output.
    ///
    /// **A new file at the path, never the old one rewritten.** macOS kills a
    /// process at start, with `SIGKILL` and nothing written, when its signed
    /// executable was rewritten in place: the kernel keeps what it validated
    /// for that vnode, and a file rewritten under it is refused -- seen in CI
    /// with the very same bytes written back. A
    /// reuse that copied over the executable the last run had started died
    /// that way. So the hit is copied into a [`Staging`] directory beside the
    /// target and renamed over it, which is atomic and leaves a new vnode at
    /// the path; a process still running the old file keeps the old one.
    ///
    /// It costs a rename per reuse, and a second copy of the artifact for as
    /// long as the copying takes.
    pub fn place(hit: &Hit, target: &Path) -> Result<()> {
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)?;
        }
        // Copied rather than linked: the output belongs to whoever asked for
        // it, and a hard link would let `strip` reach into the cache.
        if let Some(header) = &hit.header {
            replace(header, &target.with_extension("h"))?;
        }
        replace(&hit.artifact, target).with_context(|| format!("writing {}", target.display()))
    }

    /// How large the build cache may get before entries are evicted.
    ///
    /// **Two gigabytes, chosen against the machine rather than the workload.**
    /// A cache exists to make the second build fast, and the entries that do
    /// that are the recent ones; the rest is a record of every key that has
    /// ever been built. Small enough that a modest disk cannot be filled by
    /// leaving a build loop running, large enough to hold many builds of a
    /// large project. `KHORA_CACHE_BUDGET`, in bytes, for a machine where that
    /// is the wrong trade.
    pub const BUDGET: u64 = 2 * 1024 * 1024 * 1024;

    /// The budget in force, which `KHORA_CACHE_BUDGET` may override.
    fn budget() -> u64 {
        std::env::var("KHORA_CACHE_BUDGET")
            .ok()
            .and_then(|set| set.parse().ok())
            .unwrap_or(Self::BUDGET)
    }

    /// Removes the least recently used entries until the cache is under
    /// [`Cache::BUDGET`].
    ///
    /// **A build cache with no ceiling is a disk-filling bug on a timer.** Every
    /// distinct key writes a new directory and nothing ever removed one, so a
    /// cache grows without bound by design: a day of ordinary work changes the
    /// compiler, the profile and the sources many times over, and each
    /// combination is kept forever. Measured on a development machine, it
    /// reached 12 GB and filled a 20 GB filesystem.
    ///
    /// Least-recently-used by the marker each entry's directory carries, which
    /// [`Cache::store`] touches on write and [`Cache::reuse`] touches on a hit
    /// -- so an entry stays exactly as long as it is still being asked for.
    /// Eviction is best-effort: a cache that cannot be trimmed is a slow build,
    /// never a failed one.
    pub fn evict(&self) {
        let (_, bytes) = self.size();
        let budget = Self::budget();
        if bytes <= budget {
            return;
        }

        let build = self.root.join("build");
        let Ok(read) = std::fs::read_dir(&build) else {
            return;
        };
        // (last used, size, path), oldest first.
        let mut entries: Vec<(std::time::SystemTime, u64, PathBuf)> = read
            .flatten()
            .filter(|entry| is_entry(&entry.path()))
            .map(|entry| {
                let path = entry.path();
                let mut size = 0;
                let mut used = std::time::SystemTime::UNIX_EPOCH;
                if let Ok(inner) = std::fs::read_dir(&path) {
                    for file in inner.flatten() {
                        if let Ok(meta) = file.metadata() {
                            size += meta.len();
                            if let Ok(at) = meta.accessed().or_else(|_| meta.modified()) {
                                used = used.max(at);
                            }
                        }
                    }
                }
                (used, size, path)
            })
            .collect();
        entries.sort_by_key(|(used, _, _)| *used);

        // Down to half the budget rather than to the line, so that the next
        // build does not evict again immediately -- trimming one entry per
        // build would spend the time and keep none of the benefit.
        let mut held = bytes;
        for (_, size, path) in entries {
            if held <= budget / 2 {
                break;
            }
            if std::fs::remove_dir_all(&path).is_ok() {
                held = held.saturating_sub(size);
            }
        }
    }

    /// How many entries there are and what they occupy.
    pub fn size(&self) -> (usize, u64) {
        let mut entries = 0;
        let mut bytes = 0;
        let Ok(read) = std::fs::read_dir(self.root.join("build")) else { return (0, 0) };
        for entry in read.flatten() {
            if !is_entry(&entry.path()) {
                continue;
            }
            entries += 1;
            if let Ok(inner) = std::fs::read_dir(entry.path()) {
                for file in inner.flatten() {
                    bytes += file.metadata().map(|m| m.len()).unwrap_or(0);
                }
            }
        }
        (entries, bytes)
    }

    /// The keys the cache holds, for a diagnostic.
    pub fn keys(&self) -> Vec<String> {
        let Ok(read) = std::fs::read_dir(self.root.join("build")) else { return Vec::new() };
        let mut out: Vec<String> = read
            .flatten()
            .filter(|entry| is_entry(&entry.path()))
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect();
        out.sort();
        out
    }

    /// Removes every entry, the memoized digests with them, and the programs
    /// [`Cache::aside`] found a place for.
    pub fn clear(&self) -> Result<()> {
        let aside = self.root.join("aside");
        if aside.is_dir() {
            std::fs::remove_dir_all(&aside).with_context(|| format!("clearing {}", aside.display()))?;
        }
        for name in ["build", "ids", "lints"] {
            let directory = self.root.join(name);
            if directory.is_dir() {
                std::fs::remove_dir_all(&directory)
                    .with_context(|| format!("clearing {}", directory.display()))?;
            }
            std::fs::create_dir_all(&directory)?;
        }
        Ok(())
    }

    /// A file's digest, remembered against its size and modification time.
    ///
    /// See the module comment for why the memo is only believed when it was
    /// written strictly after the file it describes.
    fn identity(&self, path: &Path) -> Option<String> {
        let meta = std::fs::metadata(path).ok()?;
        let written = modified(&meta);

        let mut naming = Sha256::new();
        naming.update(path.to_string_lossy().as_bytes());
        naming.update(meta.len().to_le_bytes());
        naming.update(written.to_le_bytes());
        let memo = self.root.join("ids").join(format!("{:x}", naming.finalize()));

        // Recorded *after* the subject was last written, or not believed. A
        // memo whose own mtime is not strictly greater describes a file that
        // may have changed inside the same tick.
        let recorded = std::fs::metadata(&memo).ok().map(|meta| modified(&meta));
        if let (Some(recorded), Ok(known)) = (recorded, std::fs::read_to_string(&memo)) {
            let known = known.trim();
            // **Checked before it is believed, because a memo is the file's
            // identity and a wrong one is a wrong cache key.** Anything that is
            // not a whole digest is treated as absent and recomputed, so a memo
            // that was truncated -- by a full disk, an interrupted write, or the
            // race the write below now avoids -- costs a re-read instead of a
            // build that never hits again.
            if recorded > written && looks_like_a_digest(known) {
                return Some(known.to_string());
            }
        }

        let digest = hash_file(path).ok()?;
        // **Staged and renamed, not written in place.** `fs::write` truncates
        // and then writes, so a second `khora` sharing this `KHORA_HOME` -- two
        // packages of a workspace at once, a CI matrix on one runner -- could
        // read the memo in between and take an empty or half-written string as
        // the file's identity. A rename is atomic, so a reader sees the old
        // memo or the new one and never a partial one.
        if let Ok(staging) = Staging::beside(&memo) {
            if std::fs::write(staging.path("memo"), &digest).is_ok() {
                let _ = staging.publish("memo", &memo);
            }
        }
        Some(digest)
    }
}

/// Whether `path`, in the directory of entries, is one, and not one that is
/// still being written: evicting that would take it from under another build.
fn is_entry(path: &Path) -> bool {
    path.is_dir() && !is_staging(path)
}

/// Whether a memo holds a whole SHA-256, rather than part of one.
///
/// The digests this cache writes are 64 hexadecimal characters. Nothing else
/// is a file's identity, and treating a short string as one produces a key no
/// entry will ever match.
fn looks_like_a_digest(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|b| b.is_ascii_hexdigit())
}

/// A path as the filesystem knows it, for a key that must not depend on where
/// the command was run.
///
/// Canonicalized where possible, and joined onto the working directory when
/// not -- a file that cannot be canonicalized is one the build is about to
/// fail on, and the spelling is the clue.
fn absolute(path: &Path) -> PathBuf {
    if let Ok(found) = path.canonicalize() {
        return khora_manifest::readable(found);
    }
    match std::env::current_dir() {
        Ok(here) => here.join(path),
        Err(_) => path.to_path_buf(),
    }
}

/// When a file was last written, in nanoseconds since the epoch.
///
/// Zero for a filesystem that does not answer, which makes every memo about
/// that file untrusted -- the safe direction, and the one that costs only
/// time.
fn modified(meta: &std::fs::Metadata) -> u128 {
    meta.modified()
        .ok()
        .and_then(|when| when.duration_since(UNIX_EPOCH).ok())
        .map(|since| since.as_nanos())
        .unwrap_or(0)
}

/// The SHA-256 of a file, streamed rather than read whole.
fn hash_file(path: &Path) -> Result<String> {
    let mut file = retrying(|| std::fs::File::open(path))
        .with_context(|| format!("reading {}", path.display()))?;
    let mut hasher = Sha256::new();
    std::io::copy(&mut file, &mut hasher)
        .with_context(|| format!("hashing {}", path.display()))?;
    Ok(format!("{:x}", hasher.finalize()))
}

/// `std::fs::copy`, patient about a file somebody else has open.
fn copy(from: &Path, to: &Path) -> Result<()> {
    retrying(|| std::fs::copy(from, to))
        .with_context(|| format!("copying {} to {}", from.display(), to.display()))?;
    Ok(())
}

/// `from` copied beside `to`, then renamed over it: `to` ends up a new file,
/// never the old one rewritten ([`Cache::place`] says why).
fn replace(from: &Path, to: &Path) -> Result<()> {
    let name = to.file_name().unwrap_or_default();
    let staging = Staging::beside(to)?;
    copy(from, &staging.path(name))?;
    staging.publish(name, to).with_context(|| format!("replacing {}", to.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> Cache {
        let root = std::env::temp_dir().join("khora-cache-unit").join(name);
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("build")).expect("a cache directory");
        std::fs::create_dir_all(root.join("ids")).expect("a memo directory");
        Cache { root }
    }

    /// The memo decides whether to *re-read* a file, never what is in it.
    ///
    /// This is the whole of why hashing the compiler against its size and
    /// modification time is not the shortcut it looks like, so it is worth a
    /// test rather than a paragraph.
    #[test]
    fn a_memoized_digest_follows_the_contents_and_not_the_stat() {
        let cache = scratch("memo");
        let file = cache.root.join("subject");
        std::fs::write(&file, b"one").expect("a file");

        let first = cache.identity(&file).expect("a digest");
        let again = cache.identity(&file).expect("a digest");
        assert_eq!(first, again, "an unchanged file keeps its digest");

        std::fs::write(&file, b"two").expect("a change");
        let changed = cache.identity(&file).expect("a digest");
        assert_ne!(first, changed, "changed contents must change the digest");

        std::fs::write(&file, b"one").expect("undone");
        assert_eq!(cache.identity(&file).expect("a digest"), first, "and change back");
    }

    /// A memo that is not a whole digest is not believed either.
    ///
    /// `fs::write` truncates and then writes, so a second `khora` sharing this
    /// `KHORA_HOME` could read a memo in between and take the empty string, or
    /// half a digest, as a file's identity. That produces a cache key no entry
    /// will ever match -- a cache that has silently stopped working, with the
    /// build succeeding every time and nothing to read.
    ///
    /// The write is a rename now, so the window is gone; this pins the other
    /// half, which is that a memo left short by anything at all -- a full disk,
    /// an interrupted write, an older version of this code -- costs a re-read
    /// rather than becoming the answer.
    #[test]
    fn a_memo_that_is_not_a_whole_digest_is_ignored() {
        let cache = scratch("partial_memo");
        let file = cache.root.join("subject");
        std::fs::write(&file, b"one").expect("a file");

        let honest = cache.identity(&file).expect("a digest");
        assert!(looks_like_a_digest(&honest), "a digest is 64 hex characters: {honest}");

        // Find the memo this subject writes, and damage it the way a reader
        // catching the old `fs::write` mid-flight would have seen it.
        let ids = cache.root.join("ids");
        let memo = std::fs::read_dir(&ids)
            .expect("the memo directory")
            .flatten()
            .map(|entry| entry.path())
            .find(|path| path.is_file())
            .expect("a memo was written");

        for damage in ["", &honest[..40]] {
            // Strictly newer than the subject, or the mtime rule below rejects
            // it before the contents are ever looked at -- which would leave
            // this passing without testing anything.
            std::thread::sleep(std::time::Duration::from_millis(50));
            std::fs::write(&memo, damage).expect("a short memo");
            assert_eq!(
                cache.identity(&file).as_deref(),
                Some(honest.as_str()),
                "a memo of {} character(s) must be recomputed, not believed",
                damage.len()
            );
        }
    }

    /// A memo written before its subject is not believed.
    ///
    /// The record has to be newer than the thing it records, or it describes
    /// contents that may have been replaced inside one timestamp tick.
    #[test]
    fn a_memo_older_than_its_subject_is_ignored() {
        let cache = scratch("stale_memo");
        let file = cache.root.join("subject");
        std::fs::write(&file, b"first").expect("a file");
        let recorded = cache.identity(&file).expect("a digest");

        // Same length, so the memo's name is unchanged if the clock does not
        // move; the guard is what has to catch this.
        std::fs::write(&file, b"secnd").expect("a replacement");
        assert_ne!(cache.identity(&file).expect("a digest"), recorded);
    }

    #[test]
    fn a_file_that_is_not_there_has_no_identity() {
        let cache = scratch("missing");
        assert!(cache.identity(&cache.root.join("nothing")).is_none());
    }

    /// **The cache has a ceiling, and the oldest entries go first.**
    ///
    /// It had none: every distinct key wrote a directory holding a linked
    /// executable and nothing ever removed one, so the cache grew for as long
    /// as the machine was used. Because the key includes the compiler binary,
    /// a day of compiler work mints a fresh generation of entries per rebuild
    /// — measured at 32 MB each, reaching 12 GB and filling a 20 GB disk.
    ///
    /// Asserted on both halves: that it stops growing, and that what survives
    /// is what was used most recently.
    #[test]
    fn the_cache_evicts_its_oldest_entries_when_it_is_too_large() {
        let cache = scratch("evicts");
        let budget = Cache::budget();

        // Four entries of a third of the budget each: over the line, and
        // enough that trimming to half leaves a clear survivor.
        let each = (budget / 3) as usize;
        let mut written = Vec::new();
        for name in ["oldest", "older", "newer", "newest"] {
            let entry = cache.root.join("build").join(name);
            std::fs::create_dir_all(&entry).expect("an entry");
            std::fs::write(entry.join("program"), vec![0u8; each]).expect("an artifact");
            // Distinct, increasing mtimes: the filesystem's resolution is not
            // fine enough to separate four writes in a loop.
            written.push(entry);
            std::thread::sleep(std::time::Duration::from_millis(1100));
        }

        let (count, before) = cache.size();
        assert_eq!(count, 4, "four entries were written");
        assert!(before > budget, "the fixture must exceed the budget");

        cache.evict();

        let (_, after) = cache.size();
        assert!(
            after <= budget,
            "eviction should bring the cache under {budget}, left {after}"
        );
        assert!(
            !written[0].exists(),
            "the least recently used entry should be the first to go"
        );
        assert!(
            written[3].exists(),
            "the most recently used entry should survive"
        );
    }

    /// **What another build is still writing is not an entry**: counted, it
    /// would be listed, and evicting it would take it from under that build.
    #[test]
    fn an_entry_being_written_is_none_yet() {
        let cache = scratch("being_written");
        let staging = Staging::within(&cache.root.join("build")).expect("a staging directory");
        std::fs::write(staging.path("artifact"), b"half").expect("half an artifact");
        assert_eq!(cache.size(), (0, 0));
        assert!(cache.keys().is_empty(), "{:?}", cache.keys());

        let built = cache.root.join("program");
        std::fs::write(&built, b"whole").expect("an artifact");
        cache.store("key", &built, None).expect("a store");
        assert_eq!(cache.keys(), ["key"]);
        assert!(staging.path("artifact").is_file(), "a store beside it removed it");
        drop(staging);
        let left = std::fs::read_dir(cache.root.join("build")).expect("the entries").count();
        assert_eq!(left, 1, "a store leaves its entry and nothing else");
    }

    /// A cache inside its budget is left alone.
    ///
    /// Without this, an `evict` that removed something every time would pass
    /// the test above and quietly make every build a cold one.
    #[test]
    fn a_cache_within_its_budget_is_not_touched() {
        let cache = scratch("keeps");
        let entry = cache.root.join("build").join("small");
        std::fs::create_dir_all(&entry).expect("an entry");
        std::fs::write(entry.join("program"), b"tiny").expect("an artifact");

        cache.evict();

        assert!(entry.exists(), "an entry under budget must be kept");
    }
}

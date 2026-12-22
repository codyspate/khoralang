//! The package index: a git repository of one TOML file per package, read to
//! find packages by name and by what they are for.
//!
//! **Builds never read it.** `khora install <name>` turns a name into the
//! same `git` + `subdir` + `version` entry `khora install <url>` writes, so a
//! manifest always names the repository and never the index. What that buys:
//! an index that is down, or rewritten by somebody hostile, cannot change
//! what an existing project builds. Only finding a package, and adding one,
//! go through here.
//!
//! **Versions are not in it.** An entry says where a package lives; its
//! releases are its version tags, listed from the repository itself, so a
//! release needs no change to the index.
//!
//! The index is cloned once into `$KHORA_HOME/index`, refreshed when the copy
//! is a day old (or when asked), and read from that copy when offline or when
//! the server cannot be reached -- saying how old the copy is, because a stale
//! answer that admits it is better than none.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use anyhow::{bail, Context, Result};
use khora_manifest::address;
use serde::Deserialize;
use sha2::{Digest, Sha256};

/// Where the index is, unless `KHORA_INDEX` says otherwise.
pub const DEFAULT_INDEX: &str = "https://github.com/codyspate/khora-index";

/// How old a copy of the index may get before reading it fetches a new one.
pub const STALE_AFTER: Duration = Duration::from_secs(24 * 60 * 60);

/// The index's location: `KHORA_INDEX` (a git URL, or a local path to a
/// repository) or [`DEFAULT_INDEX`].
pub fn location() -> String {
    std::env::var("KHORA_INDEX").ok().filter(|value| !value.is_empty()).unwrap_or_else(|| DEFAULT_INDEX.to_string())
}

/// One package, as its entry in the index describes it.
///
/// **Unknown keys are ignored, not refused**: the index's own checks are what
/// hold an entry to its schema, and a toolchain should keep reading an index
/// that has grown a field it does not know.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Entry {
    /// The package's name: its `[package] name`, the key a dependency is
    /// written under, and the root its modules are imported from.
    pub name: String,
    /// The repository holding it.
    pub git: String,
    /// Where in the repository, if not at its root.
    #[serde(default)]
    pub subdir: Option<String>,
    /// One line on what it is for.
    #[serde(default)]
    pub description: String,
    /// Its license, as an SPDX expression.
    #[serde(default)]
    pub license: Option<String>,
    /// Words to find it by.
    #[serde(default)]
    pub keywords: Vec<String>,
    /// Who may change the entry.
    #[serde(default)]
    pub owners: Vec<String>,
}

impl Entry {
    /// Why this entry cannot be used as written, if it cannot.
    ///
    /// **The index's own checks are not the only line.** What `git` and
    /// `subdir` say ends up on a `git` command line and joined to a path in
    /// the store, and an index somebody else names with `KHORA_INDEX`, or one
    /// a hostile change got into, has had no checks this toolchain can see.
    /// Both are held to [`khora_manifest::address`], as a manifest's are, and
    /// the description is printed to a terminal, which obeys control
    /// characters.
    ///
    /// **`git` has to be `<scheme>://...`**, which a manifest's does not: a
    /// path names a directory of whoever reads the index, and is somebody
    /// else's repository or nothing on every machine but one.
    pub fn problem(&self) -> Option<String> {
        let why = address::git_problem(&self.git).or_else(|| {
            let whole = address::scheme(&self.git).is_some() && !self.git.contains(char::is_whitespace);
            (!whole).then(|| "is not a repository address (`<scheme>://...`)".to_string())
        });
        if let Some(why) = why {
            return Some(format!("`git = \"{}\"` {why}", address::escaped(&self.git)));
        }
        if let Some(subdir) = &self.subdir {
            if let Some(why) = address::subdir_problem(subdir) {
                return Some(format!("`subdir = \"{}\"` {why}", address::escaped(subdir)));
            }
        }
        let mut shown = std::iter::once(&self.name).chain(std::iter::once(&self.description)).chain(&self.keywords);
        if shown.any(|text| text.chars().any(address::unprintable)) {
            return Some("it has a control or bidirectional-override character in its text".to_string());
        }
        None
    }
}

/// When a read of the index fetches a new copy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refresh {
    /// When there is no copy, or it is older than [`STALE_AFTER`].
    IfStale,
    /// Every time: `--refresh`.
    Always,
}

/// The index, as read.
#[derive(Debug, Clone)]
pub struct Index {
    /// Every entry that could be read, by name.
    pub entries: Vec<Entry>,
    /// Where it was read from.
    pub location: String,
    /// How long ago the copy read was fetched.
    pub age: Duration,
    /// Whether this read fetched it.
    pub fetched: bool,
    /// What a person should be told: a copy used because the server could
    /// not be reached, an entry that could not be read.
    pub notes: Vec<String>,
}

impl Index {
    /// The entry called `name`.
    pub fn find(&self, name: &str) -> Option<&Entry> {
        self.entries.iter().find(|entry| entry.name == name)
    }

    /// The entries `words` match, best first.
    ///
    /// **The name outranks everything else**: an entry whose name is a word
    /// asked for comes first, then one whose name contains it, then a
    /// keyword, then the description. Somebody who types `postgres` wants the
    /// package called that before the three that mention it. Ties go by
    /// name, so the order is the same on every run.
    pub fn search(&self, words: &[String]) -> Vec<&Entry> {
        let words: Vec<String> = words.iter().map(|w| w.to_lowercase()).filter(|w| !w.is_empty()).collect();
        let mut scored: Vec<(u32, &Entry)> = self
            .entries
            .iter()
            .map(|entry| (words.iter().map(|word| score(entry, word)).sum(), entry))
            .filter(|(score, _)| *score > 0)
            .collect();
        scored.sort_by(|(a, left), (b, right)| b.cmp(a).then_with(|| left.name.cmp(&right.name)));
        scored.into_iter().map(|(_, entry)| entry).collect()
    }

    /// Names in the index close to `name`, for a name that is not there.
    pub fn near(&self, name: &str) -> Vec<&str> {
        let wanted = name.to_lowercase();
        self.entries
            .iter()
            .filter(|entry| {
                let have = entry.name.to_lowercase();
                have.contains(&wanted) || wanted.contains(&have) || edit_distance(&have, &wanted) <= 2
            })
            .map(|entry| entry.name.as_str())
            .collect()
    }
}

/// How well one word matches one entry. The weights only have to keep the
/// tiers apart: one name hit beats any number of description hits for a
/// handful of words.
fn score(entry: &Entry, word: &str) -> u32 {
    let name = entry.name.to_lowercase();
    if name == *word {
        return 1000;
    }
    if name.contains(word) {
        return 300;
    }
    if entry.keywords.iter().any(|k| k.to_lowercase() == *word) {
        return 60;
    }
    if entry.keywords.iter().any(|k| k.to_lowercase().contains(word)) {
        return 20;
    }
    if entry.description.to_lowercase().contains(word) {
        return 5;
    }
    0
}

/// Levenshtein distance, for suggesting a name somebody nearly typed.
fn edit_distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut previous: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.chars().enumerate() {
        let mut current = vec![i + 1];
        for (j, cb) in b.iter().enumerate() {
            let substitution = previous[j] + usize::from(ca != *cb);
            current.push(substitution.min(previous[j + 1] + 1).min(current[j] + 1));
        }
        previous = current;
    }
    previous[b.len()]
}

/// Reads the index, fetching a new copy into `cache_root` (normally
/// `$KHORA_HOME/index`) when `refresh` says to and the network is allowed.
///
/// Offline ([`crate::versions::offline`]) it reads the copy and nothing
/// else, and refuses when there is none. Online, a fetch that fails falls
/// back on the copy, with a note saying so and how old it is.
pub fn open(cache_root: &Path, refresh: Refresh) -> Result<Index> {
    let location = location();
    if let Some(why) = address::git_problem(&location) {
        bail!("`KHORA_INDEX`: `{}` {why}", address::escaped(&location));
    }
    let directory = cache_root.join(cache_key(&location));
    let copy = directory.join("repository");
    let stamp = directory.join("fetched");
    let age = || {
        std::fs::metadata(&stamp)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|at| SystemTime::now().duration_since(at).ok())
    };

    let mut notes = Vec::new();
    let mut fetched = false;
    let have_copy = copy.is_dir() && age().is_some();
    if crate::versions::offline() {
        if !have_copy {
            bail!(
                "the package index has not been fetched on this machine, and an offline run \
                 fetches nothing. Run `khora search` once with the network to keep a copy of {location}"
            );
        }
    } else if !have_copy || refresh == Refresh::Always || age().is_some_and(|a| a > STALE_AFTER) {
        match fetch(&location, &directory) {
            Ok(()) => fetched = true,
            Err(why) if have_copy => notes.push(format!(
                "could not fetch the package index from {location} ({why:#}); using the copy fetched {}",
                described_age(age().unwrap_or_default())
            )),
            Err(why) => return Err(why.context(format!("fetching the package index from {location}"))),
        }
    }

    let mut entries = Vec::new();
    let packages = copy.join("packages");
    let mut files: Vec<PathBuf> = match std::fs::read_dir(&packages) {
        Ok(listing) => listing
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.extension().is_some_and(|x| x == "toml"))
            .collect(),
        // An index with no packages yet has no directory for them.
        Err(_) => Vec::new(),
    };
    files.sort();
    for file in files {
        let read = std::fs::read_to_string(&file)
            .map_err(anyhow::Error::from)
            .and_then(|text| toml::from_str::<Entry>(&text).map_err(anyhow::Error::from))
            .and_then(|entry| match entry.problem() {
                Some(why) => Err(anyhow::anyhow!("{why}")),
                None => Ok(entry),
            });
        match read {
            Ok(entry) => entries.push(entry),
            // One broken entry should not hide the rest.
            Err(why) => notes.push(format!(
                "skipped {} in the package index: {}",
                address::escaped(&file.file_name().unwrap_or_default().to_string_lossy()),
                address::escaped_lines(&why.to_string())
            )),
        }
    }
    Ok(Index { entries, location, age: age().unwrap_or_default(), fetched, notes })
}

/// Clones `location` into `directory/repository`, replacing the copy there
/// only once the clone is complete, so a fetch that fails halfway leaves the
/// old copy readable.
fn fetch(location: &str, directory: &Path) -> Result<()> {
    std::fs::create_dir_all(directory).with_context(|| format!("creating {}", directory.display()))?;
    let staging = directory.join("repository.new");
    if staging.exists() {
        std::fs::remove_dir_all(&staging).with_context(|| format!("removing {}", staging.display()))?;
    }
    let output = crate::git::command()
        .args(["clone", "--quiet", "--depth", "1", "--", location])
        .arg(&staging)
        .output()
        .map_err(|e| anyhow::anyhow!("could not run `git`: {e}. It has to be on the path"))?;
    if !output.status.success() {
        let _ = std::fs::remove_dir_all(&staging);
        bail!("`git clone` failed: {}", address::escaped_lines(String::from_utf8_lossy(&output.stderr).trim()));
    }
    let copy = directory.join("repository");
    if copy.exists() {
        std::fs::remove_dir_all(&copy).with_context(|| format!("removing the old copy at {}", copy.display()))?;
    }
    std::fs::rename(&staging, &copy).with_context(|| format!("moving the new copy into {}", copy.display()))?;
    std::fs::write(directory.join("fetched"), location).with_context(|| format!("writing {}", directory.display()))?;
    Ok(())
}

/// One directory per index location, so pointing `KHORA_INDEX` somewhere
/// else for a while never mixes two indexes' entries.
fn cache_key(location: &str) -> String {
    let digest = Sha256::digest(location.as_bytes());
    digest.iter().take(8).map(|b| format!("{b:02x}")).collect()
}

/// `3 hours ago`, for saying how stale a copy is.
pub fn described_age(age: Duration) -> String {
    let seconds = age.as_secs();
    match seconds {
        0..=119 => "just now".to_string(),
        120..=7199 => format!("{} minutes ago", seconds / 60),
        7200..=172_799 => format!("{} hours ago", seconds / 3600),
        _ => format!("{} days ago", seconds / 86_400),
    }
}

/// The index entry for a package, as the text of `packages/<name>.toml`:
/// what `khora publish` prints for a package the index does not list yet, with
/// the license and the owners as placeholders the index's checks refuse until
/// somebody fills them in, because neither is anything a toolchain can know.
pub fn entry_text(name: &str, git: &str, subdir: Option<&str>, description: &str) -> String {
    let mut text = format!("name = \"{name}\"\ngit = \"{git}\"\n");
    if let Some(subdir) = subdir {
        text.push_str(&format!("subdir = \"{subdir}\"\n"));
    }
    text.push_str(&format!(
        "description = \"{description}\"\nlicense = \"<SPDX expression>\"\nkeywords = []\n\
         owners = [\"<your GitHub handle>\"]\n"
    ));
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(name: &str, description: &str, keywords: &[&str]) -> Entry {
        Entry {
            name: name.to_string(),
            git: format!("https://example.com/{name}"),
            subdir: None,
            description: description.to_string(),
            license: None,
            keywords: keywords.iter().map(|k| k.to_string()).collect(),
            owners: Vec::new(),
        }
    }

    fn index(entries: Vec<Entry>) -> Index {
        Index { entries, location: String::new(), age: Duration::ZERO, fetched: false, notes: Vec::new() }
    }

    /// A name hit outranks a keyword hit, which outranks a description hit,
    /// whatever order the entries are in.
    #[test]
    fn the_name_ranks_before_keywords_and_keywords_before_the_description() {
        let index = index(vec![
            entry("aaa_pool", "a connection pool for postgres", &[]),
            entry("sqlkit", "query builder", &["postgres"]),
            entry("postgres_extra", "helpers", &[]),
            entry("postgres", "PostgreSQL driver", &[]),
            entry("unrelated", "nothing to do with it", &[]),
        ]);
        let names: Vec<&str> = index.search(&["postgres".to_string()]).iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, ["postgres", "postgres_extra", "sqlkit", "aaa_pool"]);
    }

    /// What reaches a command line, a path or a terminal is held to what it
    /// can safely be there; an ordinary entry passes.
    #[test]
    fn an_entry_that_could_escape_where_it_is_used_has_a_problem() {
        let fine = Entry { subdir: Some("packages/colors".to_string()), ..entry("colors", "terminal colors", &["tty"]) };
        assert_eq!(fine.problem(), None);
        let with = |change: &dyn Fn(&mut Entry)| {
            let mut e = fine.clone();
            change(&mut e);
            e.problem()
        };
        for git in ["--upload-pack=touch x;", "git@github.com:a/b", "https://a/b --x", "://x", "https://"] {
            assert!(with(&|e| e.git = git.to_string()).is_some(), "{git}");
        }
        for subdir in ["../x", "/etc", "a//b", "a/./b", "packages\\..\\..\\x", "C:/x", "-x", ""] {
            assert!(with(&|e| e.subdir = Some(subdir.to_string())).is_some(), "{subdir:?}");
        }
        assert!(with(&|e| e.description = "ok \u{1b}]0;title\u{7}".to_string()).is_some());
        assert!(with(&|e| e.description = "abc \u{202e} cba".to_string()).is_some());
        assert!(with(&|e| e.keywords = vec!["\u{1b}[31mred".to_string()]).is_some());
    }

    /// **For the location the check upstream misses**: git answers that there
    /// is no repository by that name, quoting the whole of it, where an
    /// option it does not know is quoted without its dashes.
    #[test]
    fn a_location_that_is_an_option_is_not_one_to_git() {
        let tmp = tempfile::tempdir().expect("a temporary directory");
        let why = fetch("--no-such-option", &tmp.path().join("index")).expect_err("no such repository");
        assert!(why.to_string().contains("'--no-such-option'"), "{why:#}");
    }

    #[test]
    fn a_near_miss_is_suggested() {
        let index = index(vec![entry("postgres", "", &[]), entry("otlp", "", &[])]);
        assert_eq!(index.near("postgre"), ["postgres"]);
        assert_eq!(index.near("postgers"), ["postgres"]);
        assert!(index.near("zzz").is_empty());
    }
}

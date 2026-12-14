//! The permission questions both matchers have to answer the same way.
//!
//! `std/permissions.kh` decides what a *running program* may touch;
//! `khora_manifest`'s `granted_path`, `granted_name` and `granted_host` decide
//! the same thing for the *compiler*. Two matchers, one contract, written
//! twice in two languages -- and they have diverged twice, on `..` and on `.`,
//! both times found by somebody reading the two files side by side rather than
//! by a test.
//!
//! So the cases live here, once, and both sides are driven from this list:
//!
//! - `crates/khora-manifest/tests/permissions_agree.rs` calls the Rust
//!   functions directly.
//! - `crates/khora-codegen-llvm/tests/agreement.rs` compiles a Khora program
//!   generated from this same list, runs it, and compares its transcript to
//!   what the Rust side said.
//!
//! **A case cannot be added to one side only**, which is the entire point: the
//! file is `#[path]`-included by both, so the two suites cannot drift apart in
//! coverage the way the two matchers drifted apart in behavior.
//!
//! Adding a case is one entry in [`CASES`]. Adding a *pair* -- another
//! contract with two implementations -- is described in
//! `scripts/check-agreement.sh`.

/// Which of the four matchers a case is about.
///
/// They are not variations of one function: `Path` stops a single `*` at a
/// separator and refuses a `..` segment, `Name` lets `*` span everything,
/// `Host` splits a trailing port off first, and `Listen` reads ports and
/// ranges rather than globs. A case names the one it means, so
/// nothing can be silently checked against the wrong matcher.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    /// `granted_path` in `khora-manifest`, `granted` in `std::permissions`.
    Path,
    /// `granted_name` on both sides: an environment variable, a command.
    Name,
    /// `granted_host` on both sides: `name` or `name:port`.
    Host,
    /// `granted_listen` on both sides: `<interface>:<port>` as a program
    /// binds it, against `[permissions] listen` entries.
    Listen,
}

/// One question, and the answer both implementations owe.
pub struct Case {
    pub kind: Kind,
    /// The grants, as a manifest would list them.
    pub grants: &'static [&'static str],
    /// The path, name or host being asked about.
    pub subject: &'static str,
    /// What both sides must say.
    pub granted: bool,
    /// Why this case is here. Printed when it fails, so a failure names the
    /// rule that broke rather than a row number.
    pub why: &'static str,
}

use Kind::{Host, Listen, Name, Path};

/// Whether `\` separates path segments on the platform the tests run on.
///
/// Both matchers answer for the platform they run on, so the rows about `\`
/// have one answer on Windows and another everywhere else, and the table
/// says which rather than holding only the Windows half.
const WINDOWS: bool = cfg!(windows);

/// The table.
///
/// Ordinary cases are here to pin the behavior everything relies on; the rest
/// are the corners where the two matchers have actually disagreed, or where
/// agreeing is not obvious from either file alone.
pub const CASES: &[Case] = &[
    // -- `*` against `**`, and the separator between them ---------------------
    Case {
        kind: Path,
        grants: &["data/*"],
        subject: "data/a.txt",
        granted: true,
        why: "a single `*` covers a whole segment",
    },
    Case {
        kind: Path,
        grants: &["data/*"],
        subject: "data/nested/a.txt",
        granted: false,
        why: "a single `*` stops at a separator",
    },
    Case {
        kind: Path,
        grants: &["data/**"],
        subject: "data/nested/a.txt",
        granted: true,
        why: "`**` crosses separators",
    },
    Case {
        kind: Path,
        grants: &["data/**"],
        subject: "data",
        granted: false,
        why: "`data/**` is what is inside `data`, not `data` itself -- \
              `.gitignore`'s reading, and the reason the separator after a `**` \
              is not eaten",
    },
    Case {
        kind: Path,
        grants: &["**"],
        subject: "anywhere/at/all.txt",
        granted: true,
        why: "bare `**` is the whole filesystem",
    },
    Case {
        kind: Path,
        grants: &["logs/**", "data/*"],
        subject: "data/a.txt",
        granted: true,
        why: "several grants, any one of which may answer yes",
    },
    Case {
        kind: Path,
        grants: &[],
        subject: "data/a.txt",
        granted: false,
        why: "no grants is no",
    },
    // -- `..`, which is where the two diverged the first time -----------------
    Case {
        kind: Path,
        grants: &["./logs/**"],
        subject: "logs/../secret.txt",
        granted: false,
        why: "the escape the probe package reproduced: `**` spans separators, so \
              a grant that reads like one directory would otherwise cover the disk",
    },
    Case {
        kind: Path,
        grants: &["./logs/**"],
        subject: "logs/deep/../../secret.txt",
        granted: false,
        why: "buried, so this is not only a test of the first segment",
    },
    Case {
        kind: Path,
        grants: &["**"],
        subject: "../secret.txt",
        granted: true,
        why: "bare `**` is the absence of a restriction rather than a wide one -- \
              it is what `default = \"allow\"` and a missing `[permissions]` table \
              both compile to, and there is no outside for a `..` to reach",
    },
    Case {
        kind: Path,
        grants: &["**"],
        subject: "a/../../b",
        granted: true,
        why: "the same, doubled and not leading",
    },
    Case {
        kind: Path,
        grants: &["logs/**", "**"],
        subject: "../secret.txt",
        granted: true,
        why: "`unrestricted` asks whether *any* grant is bare `**`, not the first",
    },
    Case {
        kind: Path,
        grants: &["./**"],
        subject: "../secret.txt",
        granted: false,
        why: "only `**` as written is the whole disk. `./**` is the working \
              directory's tree, the `./data/**` spelling the guide teaches, and \
              a `..` against it is refused as against any other narrow grant",
    },
    Case {
        kind: Path,
        grants: &["./**"],
        subject: "data/a.txt",
        granted: true,
        why: "and it still covers what is below the working directory",
    },
    // -- a trailing `/`, which names the entry it follows -------------------
    Case {
        kind: Path,
        grants: &["data/**"],
        subject: "data/",
        granted: false,
        why: "`data/` is `data`, which `data/**` does not cover; the trailing \
              `/` must not make the text answer differently from the place",
    },
    Case {
        kind: Path,
        grants: &["data"],
        subject: "data/",
        granted: true,
        why: "and a grant naming `data` covers `data/`",
    },
    Case {
        kind: Path,
        grants: &["data/"],
        subject: "data",
        granted: true,
        why: "and the same with the slash on the grant",
    },
    Case {
        kind: Path,
        grants: &["./logs"],
        subject: "logs/../secret.txt",
        granted: false,
        why: "a literal grant refused this before the fix and still does",
    },
    Case {
        kind: Path,
        grants: &["./logs/**"],
        subject: "logs/..config",
        granted: true,
        why: "a segment and not a substring: `..config` is an honest filename",
    },
    Case {
        kind: Path,
        grants: &["./logs/**"],
        subject: "logs/..",
        granted: false,
        why: "a trailing `..` is still a segment",
    },
    // -- `.` segments, which is where they diverged the second time -----------
    Case {
        kind: Path,
        grants: &["./data/**"],
        subject: "data/foo.txt",
        granted: true,
        why: "the `./data/**` the capabilities guide teaches has to cover the \
              path a program actually opens -- two readers wrote it into a \
              manifest and were refused by a grant that looks like it says yes",
    },
    Case {
        kind: Path,
        grants: &["data/**"],
        subject: "./data/foo.txt",
        granted: true,
        why: "and the same the other way round",
    },
    Case {
        kind: Path,
        grants: &["data/**"],
        subject: "data/./a/./b.txt",
        granted: true,
        why: "rebuilt from its pieces rather than by replacing `/./`, which \
              leaves `a/././b` half done",
    },
    Case {
        kind: Path,
        grants: &["."],
        subject: ".",
        granted: true,
        why: "a path that is nothing but `.` names the current directory and \
              stays `.`; the empty string would match nothing",
    },
    // -- separators: `\` is one only where the operating system says so ------
    Case {
        kind: Path,
        grants: &["data/**"],
        subject: "data\\nested\\a.txt",
        granted: WINDOWS,
        why: "on Windows, a grant written with `/` covers a path spelled with \
              `\\`; elsewhere `data\\nested\\a.txt` is one file name in the \
              working directory, not inside `data`",
    },
    Case {
        kind: Path,
        grants: &["data\\**"],
        subject: "data/nested/a.txt",
        granted: WINDOWS,
        why: "and a grant spelled the Windows way covers a POSIX path -- on \
              Windows, where the two spellings are one",
    },
    Case {
        kind: Path,
        grants: &["granted/**"],
        subject: "granted\\evil/f.txt",
        granted: WINDOWS,
        why: "off Windows `granted\\evil` is a sibling directory of `granted`, \
              not a child of it: reading `\\` as a separator there granted a \
              tree the manifest never named",
    },
    Case {
        kind: Path,
        grants: &["./logs/**"],
        subject: "logs\\..\\secret.txt",
        granted: false,
        why: "on Windows separators are leveled before the `..` is looked for, \
              so this is the escape again in another spelling; elsewhere it is \
              one file name beside `logs`, which the grant does not cover either",
    },
    // -- names: a `*` with nothing to stop at ---------------------------------
    Case {
        kind: Name,
        grants: &["DATABASE_*"],
        subject: "DATABASE_URL",
        granted: true,
        why: "the shape almost every env grant takes",
    },
    Case {
        kind: Name,
        grants: &["*"],
        subject: "ANYTHING",
        granted: true,
        why: "`*` in a name covers all of them",
    },
    Case {
        kind: Name,
        grants: &["DATABASE_*"],
        subject: "DB_URL",
        granted: false,
        why: "and does not cover what it does not name",
    },
    Case {
        kind: Name,
        grants: &["*"],
        subject: "PATH/WITH/SLASHES",
        granted: true,
        why: "**a name has no segments**, so `*` spans a `/` here where it would \
              stop at one in a path. That is the difference between the two \
              matchers, so it is asserted rather than assumed",
    },
    Case {
        kind: Name,
        grants: &[],
        subject: "HOME",
        granted: false,
        why: "no grants is no",
    },
    Case {
        kind: Name,
        grants: &["ls"],
        subject: "ls",
        granted: true,
        why: "a literal command grant",
    },
    // -- hosts: `*` spans dots, and a missing port means every port -----------
    Case {
        kind: Host,
        grants: &["*.internal"],
        subject: "db.eu.internal",
        granted: true,
        why: "`*` in a host spans dots, which is what a Content-Security-Policy \
              origin means by it; the one-label reading belongs to TLS \
              certificates",
    },
    Case {
        kind: Host,
        grants: &["api.example.com"],
        subject: "api.example.com:443",
        granted: true,
        why: "a grant with no port covers every port -- what Deno's \
              `--allow-net=example.com` does",
    },
    Case {
        kind: Host,
        grants: &["api.example.com:443"],
        subject: "api.example.com:8443",
        granted: false,
        why: "a grant that names a port means that port",
    },
    Case {
        kind: Host,
        grants: &["api.example.com:*"],
        subject: "api.example.com:8443",
        granted: true,
        why: "`:*` says explicitly what a bare host says implicitly",
    },
    Case {
        kind: Host,
        grants: &["api.example.com:443"],
        subject: "api.example.com",
        granted: false,
        why: "the host asked about has no port, so it is not the one named",
    },
    Case {
        kind: Host,
        grants: &["*.internal:5432"],
        subject: "db.eu.internal:5432",
        granted: true,
        why: "a wildcard name and an exact port together",
    },
    Case {
        kind: Host,
        grants: &["example.com"],
        subject: "evil-example.com",
        granted: false,
        why: "a literal grant is anchored at both ends",
    },
    Case {
        kind: Host,
        grants: &[],
        subject: "example.com",
        granted: false,
        why: "no grants is no",
    },
    // -- IPv6 literals, which are bracketed so their colons are not the port's
    Case {
        kind: Host,
        grants: &["[::1]:5432"],
        subject: "[::1]:5432",
        granted: true,
        why: "a bracketed IPv6 literal with a port, as a URL writes it",
    },
    Case {
        kind: Host,
        grants: &["[::1]:*"],
        subject: "[::1]:8443",
        granted: true,
        why: "and `:*` after the brackets is every port",
    },
    Case {
        kind: Host,
        grants: &["[::1]"],
        subject: "[::1]:5432",
        granted: true,
        why: "brackets with no port after them cover every port, as a bare name does",
    },
    Case {
        kind: Host,
        grants: &["[::1]:5432"],
        subject: "[::1]:5433",
        granted: false,
        why: "a bracketed grant that names a port means that port",
    },
    Case {
        kind: Host,
        grants: &["[::1]:5432"],
        subject: "[::2]:5432",
        granted: false,
        why: "and that address",
    },
    Case {
        kind: Host,
        grants: &["::1"],
        subject: "[::1]:5432",
        granted: false,
        why: "an unbracketed IPv6 literal is split at its last colon, into a \
              host nobody means -- so it grants nothing rather than the wrong thing",
    },
    Case {
        kind: Host,
        grants: &["*"],
        subject: "[::1]:5432",
        granted: true,
        why: "`*` covers an IPv6 host as it covers any other",
    },
    Case {
        kind: Host,
        grants: &["[::1]:5432"],
        subject: "[::1]x:5432",
        granted: false,
        why: "something after the closing bracket other than a port is not a host",
    },
    // -- a grant ending in `:`, which the manifest refuses at load -----------
    Case {
        kind: Host,
        grants: &["example.com:"],
        subject: "example.com:443",
        granted: false,
        why: "an empty port is no port anybody dials. A manifest refuses the \
              spelling; a grant list that reaches either matcher another way \
              still grants nothing with it, rather than every port",
    },
    Case {
        kind: Host,
        grants: &["[::1]:"],
        subject: "[::1]:5432",
        granted: false,
        why: "the same after brackets",
    },
    Case {
        kind: Host,
        grants: &["[::1]:"],
        subject: "::1:22",
        granted: false,
        why: "and for the unbracketed subject a connect builds",
    },
    // -- listening: an address as bound, against `[permissions] listen` ----
    Case {
        kind: Listen,
        grants: &["8080"],
        subject: "0.0.0.0:8080",
        granted: true,
        why: "a bare port covers it on any interface, and `listen_on(\"0.0.0.0\", 8080)` \
              binds every IPv4 interface",
    },
    Case {
        kind: Listen,
        grants: &["8080"],
        subject: "0.0.0.0:8081",
        granted: false,
        why: "and only that port",
    },
    Case {
        kind: Listen,
        grants: &["8000-8099"],
        subject: "0.0.0.0:8000",
        granted: true,
        why: "a range includes its low end",
    },
    Case {
        kind: Listen,
        grants: &["8000-8099"],
        subject: "0.0.0.0:8099",
        granted: true,
        why: "and its high end",
    },
    Case {
        kind: Listen,
        grants: &["8000-8099"],
        subject: "0.0.0.0:8100",
        granted: false,
        why: "and nothing past it",
    },
    Case {
        kind: Listen,
        grants: &["127.0.0.1:9000"],
        subject: "0.0.0.0:9000",
        granted: false,
        why: "matched as bound: an interface entry does not cover a bind to every \
              interface, which is what the program asked for",
    },
    Case {
        kind: Listen,
        grants: &["127.0.0.1:9000"],
        subject: "127.0.0.1:9000",
        granted: true,
        why: "and covers its own interface",
    },
    Case {
        kind: Listen,
        grants: &["[::1]:9000"],
        subject: "[::1]:9000",
        granted: true,
        why: "an IPv6 interface is written in brackets, as in a URL",
    },
    Case {
        kind: Listen,
        grants: &["0.0.0.0:*"],
        subject: "0.0.0.0:443",
        granted: true,
        why: "`*` after an interface is every port on it",
    },
    Case {
        kind: Listen,
        grants: &["0.0.0.0:*"],
        subject: "127.0.0.1:443",
        granted: false,
        why: "and only on it",
    },
    Case {
        kind: Listen,
        grants: &["0"],
        subject: "0.0.0.0:0",
        granted: true,
        why: "`0` grants the port the operating system chooses",
    },
    Case {
        kind: Listen,
        grants: &["0"],
        subject: "0.0.0.0:8080",
        granted: false,
        why: "and is not a wildcard for a port the program names",
    },
    Case {
        kind: Listen,
        grants: &["8080", "1-65535"],
        subject: "0.0.0.0:0",
        granted: false,
        why: "no port and no range grants port 0: the chosen port can be anything, \
              so a grant of `8080` that covered it would be a grant of every port",
    },
    Case {
        kind: Listen,
        grants: &["0.0.0.0:*"],
        subject: "0.0.0.0:0",
        granted: true,
        why: "an interface's `*` covers port 0 on it",
    },
    Case {
        kind: Listen,
        grants: &["*"],
        subject: "0.0.0.0:0",
        granted: true,
        why: "and `*` alone covers anything",
    },
    Case {
        kind: Listen,
        grants: &[],
        subject: "0.0.0.0:8080",
        granted: false,
        why: "no grants is no",
    },
    Case {
        kind: Listen,
        grants: &["localhost:8080", "70000", "9000-8000", "*:8080"],
        subject: "0.0.0.0:8080",
        granted: false,
        why: "entries a manifest refuses at load cover nothing if they reach either \
              matcher another way: a name for an interface, a port past 65535, a \
              backwards range, `*` for an interface",
    },
    Case {
        kind: Listen,
        grants: &["08080"],
        subject: "0.0.0.0:8080",
        granted: false,
        why: "a leading zero is refused, so the two matchers cannot read one entry \
              as two different numbers",
    },
    Case {
        kind: Listen,
        grants: &["*"],
        subject: "0.0.0.0:70000",
        granted: true,
        why: "`*` covers even an address that is not a port, so a program with no \
              table binds what it did without one",
    },
    Case {
        kind: Listen,
        grants: &["0.0.0.0:*", "1-65535"],
        subject: "0.0.0.0:70000",
        granted: false,
        why: "and nothing narrower than `*` covers it",
    },
    Case {
        kind: Listen,
        grants: &["[::1]:*"],
        subject: "[::1]:9000",
        granted: true,
        why: "an IPv6 interface with `*` for its ports",
    },
    Case {
        kind: Listen,
        grants: &["0-100"],
        subject: "0.0.0.0:0",
        granted: false,
        why: "a range that starts at 0 is refused at load, and would otherwise be a \
              grant of the OS's choice dressed as a list of ports",
    },
    Case {
        kind: Listen,
        grants: &["0-100"],
        subject: "0.0.0.0:50",
        granted: false,
        why: "and it covers nothing, not even the ports it does name",
    },
    // -- an interface is an address, compared as one -------------------------
    Case {
        kind: Listen,
        grants: &["8080"],
        subject: "[::1]:8080",
        granted: true,
        why: "an entry with no interface covers every address, IPv6 included",
    },
    Case {
        kind: Listen,
        grants: &["127.0.0.1:8080"],
        subject: "0.0.0.0:8080",
        granted: false,
        why: "binding the wildcard needs a wildcard or a bare-port grant: a grant for one \
              address does not cover answering on every one",
    },
    Case {
        kind: Listen,
        grants: &["0.0.0.0:8080"],
        subject: "[::]:8080",
        granted: false,
        why: "the two wildcards are two addresses",
    },
    Case {
        kind: Listen,
        grants: &["[::]:8080"],
        subject: "0.0.0.0:8080",
        granted: false,
        why: "in both directions",
    },
    Case {
        kind: Listen,
        grants: &["[::]:8080"],
        subject: "[::]:8080",
        granted: true,
        why: "and each covers itself",
    },
    Case {
        kind: Listen,
        grants: &["[::1]:9000"],
        subject: "[0:0::1]:9000",
        granted: true,
        why: "two spellings of one address are one address",
    },
    Case {
        kind: Listen,
        grants: &["[0000:0000:0000:0000:0000:0000:0000:0001]:9000"],
        subject: "[::1]:9000",
        granted: true,
        why: "leading zeros in a group are allowed, and spell the same group",
    },
    Case {
        kind: Listen,
        grants: &["[FD00::AB]:80"],
        subject: "[fd00::ab]:80",
        granted: true,
        why: "hexadecimal in either case",
    },
    Case {
        kind: Listen,
        grants: &["[::1.2.3.4]:80"],
        subject: "[::102:304]:80",
        granted: true,
        why: "a dotted IPv4 tail is the last two groups",
    },
    Case {
        kind: Listen,
        grants: &["[1:2:3:4:5:6:7::]:80"],
        subject: "[1:2:3:4:5:6:7:0]:80",
        granted: true,
        why: "`::` may stand for one zero group at the end",
    },
    Case {
        kind: Listen,
        grants: &["[::2:3:4:5:6:7:8]:80"],
        subject: "[0:2:3:4:5:6:7:8]:80",
        granted: true,
        why: "and at the start",
    },
    Case {
        kind: Listen,
        grants: &["127.0.0.1:8080"],
        subject: "[::ffff:127.0.0.1]:8080",
        granted: false,
        why: "the IPv4-mapped form is an IPv6 address, not the IPv4 one it maps",
    },
    Case {
        kind: Listen,
        grants: &["[::ffff:127.0.0.1]:8080"],
        subject: "127.0.0.1:8080",
        granted: false,
        why: "in both directions",
    },
    Case {
        kind: Listen,
        grants: &["127.0.0.1.nip.io:8080", "127.:8080"],
        subject: "127.0.0.1:8080",
        granted: false,
        why: "look-alikes of loopback are names or fragments, not addresses, and cover \
              nothing: a prefix comparison would have read both as loopback",
    },
    Case {
        kind: Listen,
        grants: &["127.0.0.1:8080"],
        subject: "127.0.0.1.nip.io:8080",
        granted: false,
        why: "and a bind to one is not covered by the address it starts with",
    },
    Case {
        kind: Listen,
        grants: &["127.0.0.1:8080"],
        subject: " 127.0.0.1:8080",
        granted: false,
        why: "padding is not trimmed",
    },
    Case {
        kind: Listen,
        grants: &[" 127.0.0.1:8080", "127.0.0.1 :8080"],
        subject: "127.0.0.1:8080",
        granted: false,
        why: "in a grant either",
    },
    Case {
        kind: Listen,
        grants: &["0.0.0.00:8080"],
        subject: "0.0.0.0:8080",
        granted: false,
        why: "a part with a leading zero is no address (`inet_aton` reads it as octal)",
    },
    Case {
        kind: Listen,
        grants: &["0.0.0.0:8080"],
        subject: "0.0.0.00:8080",
        granted: false,
        why: "and a bind to one is not covered by the wildcard it resembles",
    },
    Case {
        kind: Listen,
        grants: &["[127.0.0.1]:80", "[::1%lo]:80", "[1::2::3]:80", "[12345::1]:80", "[1:2:3:4:5:6:7:8:9]:80"],
        subject: "127.0.0.1:80",
        granted: false,
        why: "brackets hold an IPv6 address and nothing else: not IPv4, not a zone, not two \
              `::`, not a five-digit group, not nine groups",
    },
    Case {
        kind: Listen,
        grants: &["[::1.2.3.4]:80"],
        subject: "[::1.2.3.04]:80",
        granted: false,
        why: "a dotted tail takes no leading zero either",
    },
    Case {
        kind: Listen,
        grants: &["127.0.0.1:*"],
        subject: "127.0.0.1:0",
        granted: true,
        why: "an address's `*` covers port 0 on it",
    },
    Case {
        kind: Listen,
        grants: &["127.0.0.1:8000-8099"],
        subject: "127.0.0.1:8050",
        granted: true,
        why: "a range after an address",
    },
    Case {
        kind: Listen,
        grants: &["127.0.0.1:8000-8099"],
        subject: "127.0.0.2:8050",
        granted: false,
        why: "on that address only",
    },
];

/// What `khora_manifest` says about one case.
///
/// The Rust half of the comparison, in the shared file rather than in the
/// `khora-manifest` test, because the Khora half needs the same answers to
/// compare its transcript against. One caller would have been enough reason to
/// leave it where it was used; two is the reason it is here.
pub fn rust_answer(case: &Case) -> bool {
    let grants: Vec<String> = case.grants.iter().map(|g| (*g).to_string()).collect();
    match case.kind {
        Kind::Path => khora_manifest::granted_path(&grants, case.subject),
        Kind::Name => khora_manifest::granted_name(&grants, case.subject),
        Kind::Host => khora_manifest::granted_host(&grants, case.subject),
        Kind::Listen => khora_manifest::granted_listen(&grants, case.subject),
    }
}

/// The `std::permissions` function that answers a case's question.
pub fn khora_function(kind: Kind) -> &'static str {
    match kind {
        Kind::Path => "granted",
        Kind::Name => "granted_name",
        Kind::Host => "granted_host",
        Kind::Listen => "granted_listen",
    }
}

/// A Khora string literal for `text`.
///
/// Only `\` and `"` need escaping, and every subject in the table is plain
/// ASCII -- but the backslash rows are the ones that matter most, so getting
/// this wrong would silently weaken exactly the cases it must not.
pub fn khora_literal(text: &str) -> String {
    let mut out = String::from("\"");
    for c in text.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            _ => out.push(c),
        }
    }
    out.push('"');
    out
}

/// `grants` as a Khora `List<String>` expression.
pub fn khora_list(grants: &[&str]) -> String {
    let mut out = String::from("List::Nil");
    for grant in grants.iter().rev() {
        out = format!("List::Cons({}, {out})", khora_literal(grant));
    }
    out
}

/// How one case's answer is written, on either side.
///
/// Numbered, because the interesting failure is a *disagreement* and a bare
/// list of `granted`/`refused` lines that has gone out of step by one reads as
/// though everything after the first divergence also broke.
pub fn transcript_line(index: usize, granted: bool) -> String {
    format!("{index} {}\n", if granted { "granted" } else { "refused" })
}

/// The whole transcript `khora_manifest` would produce.
pub fn rust_transcript() -> String {
    CASES
        .iter()
        .enumerate()
        .map(|(at, case)| transcript_line(at, rust_answer(case)))
        .collect()
}

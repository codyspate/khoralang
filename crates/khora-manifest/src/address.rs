//! Whether a git address, a `rev` and a `subdir` can be used as written.
//!
//! **What this prevents: a manifest choosing what git does, not only what it
//! fetches.** All three end up on a `git` command line or joined to a path in
//! the package store, and the manifest they come from is usually somebody
//! else's: a dependency's dependencies are fetched before anybody has read
//! them. A `git` of `--upload-pack=<command>` was an option, and git ran the
//! command, from `khora check`.
//!
//! The one place that decides. Manifests go through it as they are read,
//! which covers the root's, every member's and every dependency's; lockfiles,
//! the package index and the arguments of `khora install` ask it too, so that
//! no source is held to a rule of its own.
//!
//! **Not the only line, and not a promise about the repository.** The git
//! commands take these values after `--` and with the transports narrowed, so
//! a spelling this misses is still not an option; and an address that passes
//! may name a server nobody should trust. What is fetched is judged by its
//! hash and by what it reaches.
//!
//! Each check answers the end of a sentence whose beginning the caller has,
//! because only the caller knows which file and key the value came from:
//! `` `dependencies.x.git`: `-x` `` *is not a repository address: ...*

/// The transports a package may be fetched over, as git names them.
///
/// Everything else git can speak is a program on this machine that the
/// address picks (`ext::`, `fd::`, any `git-remote-*` on the path).
pub const TRANSPORTS: [&str; 5] = ["https", "ssh", "http", "git", "file"];

/// One of the checks here: the value, and what is wrong with it.
pub type Problem = fn(&str) -> Option<String>;

/// A character git allows in a scheme or in the name of a remote helper.
fn in_a_scheme(c: char) -> bool {
    c.is_ascii_alphanumeric() || "+.-".contains(c)
}

/// The `<scheme>` of an address written `<scheme>://...`, whichever it is.
pub fn scheme(address: &str) -> Option<&str> {
    let (scheme, _) = address.split_once("://")?;
    (!scheme.is_empty() && scheme.chars().all(in_a_scheme)).then_some(scheme)
}

/// Why `address` is not a repository git can be pointed at, if it is not.
///
/// Three forms pass: `<scheme>://` over one of [`TRANSPORTS`],
/// `user@host:path`, and a local path. A local path or a `file://` address
/// may hold a space, since a home directory may; one that crosses a network
/// may not.
pub fn git_problem(address: &str) -> Option<String> {
    why_not_an_address(address).map(|why| format!("is not a repository address: {why}"))
}

fn why_not_an_address(address: &str) -> Option<String> {
    if let Some(why) = unusable_text(address) {
        return Some(why);
    }

    // `<helper>::<anything>` runs `git-remote-<helper>`. Asked before the
    // scheme, as git asks it: `ext::sh -c x://` is a helper, not a URL.
    if let Some((helper, _)) = address.split_once("::") {
        if !helper.is_empty() && helper.chars().all(in_a_scheme) {
            return Some(format!("`{helper}::` names a program to run rather than a place to fetch from"));
        }
    }

    if let Some(scheme) = scheme(address) {
        let rest = &address[scheme.len() + "://".len()..];
        if !TRANSPORTS.contains(&scheme) {
            return Some(format!(
                "`{scheme}` is not a transport packages are fetched over ({})",
                TRANSPORTS.join(", ")
            ));
        }
        if scheme == "file" {
            return (rest.is_empty() || rest.starts_with(['-', '%'])).then(|| "it names no path".to_string());
        }
        let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
        return why_not_over_a_network(address).or_else(|| why_not_a_host(host));
    }

    if is_local(address) {
        return None;
    }
    // What is left is `user@host:path`, which git hands to ssh.
    let colon = host_ends_at(address)?;
    let (host, path) = (&address[..colon], &address[colon + 1..]);
    if path.is_empty() || path.starts_with('-') {
        return Some("it names no path on its host".to_string());
    }
    why_not_over_a_network(address).or_else(|| why_not_a_host(host))
}

/// What is wrong with any of the values here, whatever it is for.
fn unusable_text(value: &str) -> Option<String> {
    if value.is_empty() {
        return Some("it is empty".to_string());
    }
    if value.starts_with('-') {
        return Some("it starts with `-`, which git reads as an option".to_string());
    }
    value.chars().any(unprintable).then(|| "it has a control or bidirectional-override character in it".to_string())
}

/// **A percent-encoded control character is one.** git decodes the address
/// before it asks a credential helper about it, one line per field, and an
/// encoded newline has answered for a host other than the one contacted.
fn why_not_over_a_network(address: &str) -> Option<String> {
    if address.contains(char::is_whitespace) {
        return Some("it has a space in it".to_string());
    }
    let encoded = address.as_bytes().windows(3).any(|w| {
        w[0] == b'%'
            && std::str::from_utf8(&w[1..])
                .ok()
                .and_then(|hex| u8::from_str_radix(hex, 16).ok())
                .is_some_and(|byte| byte.is_ascii_control())
    });
    encoded.then(|| "it has an encoded control character in it".to_string())
}

/// **A host is an argument to ssh**, and one starting with `-` is an option
/// to it. Current gits refuse that themselves; the one on this machine may
/// not be current. `%` is refused in the same place because git decodes it.
fn why_not_a_host(authority: &str) -> Option<String> {
    let host = authority.rsplit('@').next().unwrap_or_default();
    let named = host.starts_with(|c: char| c.is_alphanumeric() || c == '[' || c == '_');
    (!named || authority.starts_with(['-', '%'])).then(|| "it names no host".to_string())
}

/// Whether git takes `address` for a path on this machine: no `:` before the
/// first `/`, or a Windows drive.
fn is_local(address: &str) -> bool {
    let bytes = address.as_bytes();
    let drive = bytes.len() > 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && matches!(bytes[2], b'/' | b'\\');
    let slash = address.find('/').unwrap_or(address.len());
    drive || host_ends_at(address).is_none_or(|colon| slash < colon)
}

/// Where the `:` of `user@host:path` is, past the ones in an IPv6 `[::1]`.
///
/// Brackets count only where they open before any `:`. In `host:x[y]` they
/// are the path's, and skipping past them read the whole as a local path,
/// whose host nothing looks at.
fn host_ends_at(address: &str) -> Option<usize> {
    let first = address.find(':')?;
    let from = match (address.find('['), address.find(']')) {
        (Some(open), Some(close)) if open < close && open < first => close,
        _ => 0,
    };
    address[from..].find(':').map(|at| from + at)
}

/// Why `rev` cannot name a branch, a tag or a commit, if it cannot.
///
/// The characters git itself refuses in a name, less the ones that read a
/// commit out of one. `:` is among them because `git fetch` takes
/// `<from>:<to>`, and `*` because `git ls-remote` takes a pattern and
/// answers with whichever name sorts first.
pub fn rev_problem(rev: &str) -> Option<String> {
    let why = unusable_text(rev).or_else(|| {
        let refused = |c: char| c.is_whitespace() || ":?*[\\".contains(c);
        match rev.chars().find(|c| refused(*c)) {
            Some(c) => Some(format!("`{c}` cannot be in the name of one")),
            None => rev.contains("..").then(|| "`..` cannot be in the name of one".to_string()),
        }
    })?;
    Some(format!("is not a branch, a tag or a commit: {why}"))
}

/// Why `subdir` is not a directory inside a repository, if it is not.
///
/// Only the spelling. A directory in the repository can be a link to one
/// that is not, which nobody can see before it is fetched; the resolver asks
/// that of the checkout.
pub fn subdir_problem(subdir: &str) -> Option<String> {
    // A trailing `/` is what a shell's completion leaves.
    let trimmed = subdir.strip_suffix('/').unwrap_or(subdir);
    let inside = trimmed == "."
        || (trimmed.split('/').all(|part| !part.is_empty() && part != "." && part != ".." && !part.starts_with('-'))
            && !trimmed.contains(['\\', ':'])
            && !trimmed.chars().any(unprintable));
    (!inside).then(|| "is not a relative path inside the repository".to_string())
}

/// A character that changes how a terminal shows what follows it rather
/// than showing itself: a control character (an escape sequence starts with
/// one) or a bidirectional override, which reorders the line.
pub fn unprintable(c: char) -> bool {
    c.is_control() || matches!(c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' | '\u{200E}' | '\u{200F}')
}

/// `value` for quoting in a message: one line, every [`unprintable`]
/// character written out.
///
/// **What this prevents: a refusal that the value refused gets to rewrite.**
/// The message goes to a terminal, and the value is somebody else's.
pub fn escaped(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for c in value.chars() {
        if unprintable(c) {
            out.extend(c.escape_debug());
        } else {
            out.push(c);
        }
    }
    out
}

/// [`escaped`] for text that has lines of its own, such as what git said: the
/// line breaks and tabs stay.
pub fn escaped_lines(text: &str) -> String {
    let line = |line: &str| line.split('\t').map(escaped).collect::<Vec<_>>().join("\t");
    text.lines().map(line).collect::<Vec<_>>().join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_addresses_people_write_pass() {
        for address in [
            "https://github.com/someone/colors",
            "https://user:p%40ss@example.com:8443/x.git",
            "http://localhost:3000/x",
            "git://example.com/x",
            "ssh://git@example.com:22/~someone/x.git",
            "ssh://git@[::1]/x",
            "git@github.com:someone/colors.git",
            "git@[::1]:x",
            "host:x",
            "git@host:x[y]",
            "file:///srv/git/x",
            "file:////tmp/a b/x",
            "file:///C:/Users/Jane Doe/x",
            "/srv/git/x",
            "/srv/odd:name/x",
            "../x",
            "./x",
            "x",
            "C:/Users/Jane Doe/x",
            "C:\\Users\\x",
        ] {
            assert_eq!(git_problem(address), None, "{address}");
        }
    }

    #[test]
    fn an_address_that_is_an_option_a_program_or_no_place_is_refused() {
        for address in [
            "",
            "-x",
            "--upload-pack=touch x;",
            "--upload-pack=touch x;#://y",
            "ext::sh -c touch% x",
            "ext::sh -c touch% x://y",
            "fd::3",
            "ftp://example.com/x",
            "ext://x",
            "HTTPS://example.com/x",
            "https://",
            "https:///x",
            "https://a/b --x",
            "https://a/b%0ahost=c",
            "https://a/\u{1b}[2Jx",
            "https://a/\u{202e}x",
            "ssh://-oProxyCommand=x/y",
            "ssh://%2DoProxyCommand=x/y",
            "ssh://git@-oProxyCommand=x/y",
            "ssh://-oProxyCommand=x@host/y",
            "git@-oProxyCommand=x:y",
            "git@host:-x",
            "git@host:",
            // Brackets after the first `:` are the path's, not an IPv6 host's.
            "git@-oProxyCommand=x:y[z]",
            "git@host:-x[y]",
            "file://",
            "file://-x",
        ] {
            assert!(git_problem(address).is_some(), "{address:?}");
        }
    }

    #[test]
    fn a_rev_is_a_name_and_not_an_option_a_pattern_or_a_pair() {
        for rev in ["main", "v1.2.0", "packages/x/v1", "feature/a-b", "v1^{}", "0123abc", "a@b", "+x"] {
            assert_eq!(rev_problem(rev), None, "{rev}");
        }
        for rev in ["", "-x", "--upload-pack=x", "a:b", "v*", "a b", "a..b", "a\nb", "a\u{202e}", "[ab]", "a?"] {
            assert!(rev_problem(rev).is_some(), "{rev:?}");
        }
    }

    #[test]
    fn a_subdir_is_spelled_inside_the_repository() {
        for subdir in [".", "packages/x", "packages/x/", "a..b", "x-y"] {
            assert_eq!(subdir_problem(subdir), None, "{subdir}");
        }
        for subdir in ["", "/", "..", "../x", "a/../../x", "/etc", "a//b", "a/./b", "a\\..\\b", "C:/x", "-x", "a/-x", "a\n"] {
            assert!(subdir_problem(subdir).is_some(), "{subdir:?}");
        }
    }

    #[test]
    fn what_is_quoted_cannot_drive_the_terminal() {
        assert_eq!(escaped("a\u{1b}[2J\n\u{202e}é"), "a\\u{1b}[2J\\n\\u{202e}é");
        assert_eq!(escaped_lines("fatal: \u{1b}x\r\n\ty\u{7}\n"), "fatal: \\u{1b}x\n\ty\\u{7}");
    }
}

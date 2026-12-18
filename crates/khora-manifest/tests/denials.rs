//! Which grants a manifest refuses outright, and the line that refuses each.
//!
//! **What this guards: a compiler that refuses more, or less, than the run
//! time does.** The checker refuses a real capability whose grant is empty,
//! because every use of it would be refused when the program runs; the
//! answer here has to be the same reading the build makes when it writes
//! the grants into the program, or a program whose grant is not empty is
//! refused, or one whose is passes.

use std::path::PathBuf;

use khora_manifest::{Grant, Manifest, Outright, Permissions};

fn permissions(table: &str) -> Permissions {
    let text = format!("[package]\nname = \"p\"\nversion = \"0.1.0\"\n\n{table}");
    Manifest::parse(&text).expect("a manifest").manifest.permissions
}

/// **Empty is the run-time grant the build writes, read the same way.** An
/// unwritten key takes `default`; a written one is what it says; a
/// `[permissions.fs]` that names only `write` grants no reads. One entry is
/// not a denial, and no table denies nothing.
#[test]
fn a_grant_is_denied_outright_exactly_when_its_run_time_list_is_empty() {
    let deny = "[permissions]\ndefault = \"deny\"\n";
    let read_only = "[permissions]\ndefault = \"deny\"\n\n[permissions.fs]\nread = [\"x\"]\n";
    let write_only = "[permissions.fs]\nwrite = [\"out/**\"]\n";
    for (table, grant, want) in [
        ("", Grant::FsRead, None),
        ("", Grant::Network, None),
        ("[permissions]\ndefault = \"allow\"\n", Grant::Network, None),
        (deny, Grant::FsRead, Some(Outright::ByDefault)),
        (deny, Grant::FsWrite, Some(Outright::ByDefault)),
        (deny, Grant::Network, Some(Outright::ByDefault)),
        (deny, Grant::Process, Some(Outright::ByDefault)),
        ("[permissions]\ndefault = \"deny\"\nnetwork = [\"a.example\"]\n", Grant::Network, None),
        ("[permissions]\nnetwork = []\n", Grant::Network, Some(Outright::Empty)),
        ("[permissions]\nprocess = []\n", Grant::Process, Some(Outright::Empty)),
        (write_only, Grant::FsRead, Some(Outright::Empty)),
        (write_only, Grant::FsWrite, None),
        (read_only, Grant::FsRead, None),
        (read_only, Grant::FsWrite, Some(Outright::Empty)),
    ] {
        assert_eq!(permissions(table).denies_outright(grant), want, "{grant:?} under {table:?}");
    }
}

/// A package directory under `CARGO_TARGET_TMPDIR` holding `manifest`.
fn fixture(name: &str, manifest: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("denials").join(name);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("a directory");
    std::fs::write(dir.join("khora.toml"), manifest).expect("a manifest");
    dir.join("khora.toml")
}

/// **Each denial names the line that decides it**: the key when it is
/// written, the `[permissions.fs]` table when it names no `read`, and
/// `default` when the key is not written.
#[test]
fn each_denial_names_the_line_that_decides_it() {
    let path = fixture(
        "lines",
        "[package]\nname = \"p\"\nversion = \"0.1.0\"\n\n[permissions]\ndefault = \"deny\"\nnetwork = []\n\
         process = [\"git\"]\n\n[permissions.fs]\nwrite = [\"out/**\"]\n",
    );
    let denials = Manifest::outright_denials(&path);
    let line = |grant: Grant| {
        let found = denials.iter().find(|d| d.grant == grant).unwrap_or_else(|| panic!("{grant:?}: {denials:#?}"));
        (found.line, found.says.clone())
    };
    assert_eq!(line(Grant::Network), (Some(7), Some("network = []".to_string())));
    assert_eq!(line(Grant::FsRead), (Some(10), Some("[permissions.fs]".to_string())));
    assert!(denials.iter().all(|d| d.grant != Grant::Process && d.grant != Grant::FsWrite), "{denials:#?}");

    let path = fixture("by-default", "[package]\nname = \"p\"\nversion = \"0.1.0\"\n\n[permissions]\ndefault = \"deny\"\n");
    let denials = Manifest::outright_denials(&path);
    assert_eq!(denials.len(), 4, "{denials:#?}");
    for denial in &denials {
        assert_eq!((denial.line, denial.says.as_deref()), (Some(6), Some("default = \"deny\"")), "{denial:#?}");
        let said = denial.explanation();
        assert!(said.contains(":6 says `default = \"deny\"`"), "{said}");
    }
}

/// **No table, no denial.** The manifest a project that never heard of
/// permissions has is refused nothing.
#[test]
fn no_permissions_table_denies_nothing() {
    let path = fixture("no-table", "[package]\nname = \"p\"\nversion = \"0.1.0\"\n");
    assert!(Manifest::outright_denials(&path).is_empty());
}

/// **An inherited table is named in the root**, where it is written, and the
/// explanation says whose table it is.
#[test]
fn an_inherited_denial_names_the_root_manifest() {
    let base = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("denials").join("inherited");
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(base.join("member")).expect("a member");
    std::fs::write(
        base.join("khora.toml"),
        "[workspace]\nmembers = [\"member\"]\n\n[workspace.permissions]\ndefault = \"deny\"\n",
    )
    .expect("a root");
    std::fs::write(
        base.join("member").join("khora.toml"),
        "[package]\nname = \"member\"\nversion = \"0.1.0\"\n\n[permissions]\nworkspace = true\n",
    )
    .expect("a member manifest");
    let denials = Manifest::outright_denials(&base.join("member").join("khora.toml"));
    assert_eq!(denials.len(), 4, "{denials:#?}");
    for denial in &denials {
        assert!(denial.inherited, "{denial:#?}");
        assert_eq!(denial.file.canonicalize().ok(), base.join("khora.toml").canonicalize().ok(), "{denial:#?}");
        assert_eq!(denial.line, Some(5), "{denial:#?}");
        assert!(denial.explanation().contains("[workspace.permissions]"), "{}", denial.explanation());
    }
}

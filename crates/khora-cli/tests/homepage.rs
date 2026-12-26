//! The example on the website's front page, and what it says when a line of it
//! is deleted.
//!
//! **The website quotes these messages, so they are compared whole**: text,
//! place and the count at the end. A change to one is a change to that page.

use std::process::Command;

const MAIN: &str = r#"module my_api::main;

import std::core::{assert};

pub type UserError =
  | NotFound(id: Int)
  | Unavailable(reason: String);

pub effect Users {
  find_name: Int -> String raises UserError,
}

pub fn display_name(id: Int) -> String
  with { users: Users }
{
  users.find_name(id)! catch {
    UserError::NotFound(_) => "guest",
    UserError::Unavailable(_) => "unknown",
  }
}

const no_users = handler for Users {
  find_name: fn id => raise UserError::NotFound(id),
};

test "missing users are guests" {
  let name = display_name(7) with { users: no_users };
  assert(name == "guest");
}

pub fn main() -> Int { 0 }
"#;

/// Runs `khora <command>` over `source`, and gives back what it printed with
/// the file called `main.kh`.
///
/// In the system's temporary directory and not under `target`: that can be
/// inside this checkout, and then the file is in the repository's package and
/// held to its lints.
fn run(command: &str, name: &str, source: &str) -> (bool, String) {
    let folder = tempfile::Builder::new().prefix(&format!("homepage_{command}_{name}")).tempdir().expect("could not make a folder");
    std::fs::write(folder.path().join("main.kh"), source).expect("could not write the example");
    let out = Command::new(env!("CARGO_BIN_EXE_khora"))
        .args([command, "main.kh"])
        .current_dir(folder.path())
        .output()
        .expect("could not run `khora`");
    let text = String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr);
    (out.status.success(), text)
}

/// `MAIN` without `line`, which it has to have.
fn without(line: &str) -> String {
    let broken = MAIN.replacen(line, "", 1);
    assert_ne!(broken, MAIN, "the example has no {line:?}");
    broken
}

/// Without `line`, `khora check` prints `expected` and a count of one, and
/// `khora build` says the same.
#[track_caller]
fn refused(name: &str, source: &str, expected: &str) {
    let (ok, output) = run("check", name, source);
    assert!(!ok, "{output}");
    let (error, count) = output.trim_end().rsplit_once("\n\n").expect("an error and a count");
    assert_eq!(error, expected.trim_end());
    assert!(count.starts_with("1 error(s) across "), "{count}");

    // A compiler without a backend refuses to build before it reads anything.
    #[cfg(feature = "llvm")]
    {
        let (ok, output) = run("build", name, source);
        assert!(!ok, "{output}");
        // `build` may first say that it is not using its cache, which depends
        // on what else was compiled beside this `khora`.
        let from = output.find("error: ").unwrap_or_default();
        assert_eq!(output[from..].trim_end(), format!("{}\n\n1 error(s)", expected.trim_end()), "{output}");
    }
}

#[test]
fn the_example_is_right_as_it_stands() {
    let (ok, output) = run("check", "whole", MAIN);
    assert!(ok, "{output}");
    assert!(output.contains("no errors"), "{output}");
}

/// The `with` line is what the page is about: the effect a function uses is
/// in its signature.
#[test]
fn without_the_with_line() {
    refused(
        "with",
        &without("  with { users: Users }\n"),
        "\
error: `display_name` calls `users.find_name`, but its signature does not ask for the effect `Users`. Add `with { users: Users }` after its return type
  --> main.kh:15:3
   |
15 |   users.find_name(id)! catch {
   |   ^^^^^
",
    );
}

#[test]
fn without_the_catch() {
    refused(
        "catch",
        &without(
            " catch {
    UserError::NotFound(_) => \"guest\",
    UserError::Unavailable(_) => \"unknown\",
  }",
        ),
        "\
error: `find_name` needs `UserError`, which this function does not raise. Declare `raises UserError` on `display_name`, or handle it here with `catch { .. }`
  --> main.kh:16:3
   |
16 |   users.find_name(id)!
   |   ^^^^^^^^^^^^^^^^^^^
",
    );
}

#[test]
fn without_one_case_of_the_catch() {
    refused(
        "case",
        &without("    UserError::Unavailable(_) => \"unknown\",\n"),
        "\
error: this `catch` is not exhaustive: pattern `UserError::Unavailable(_)` not covered
  --> main.kh:16:3
   |
16 |   users.find_name(id)! catch {
   |   ^^^^^^^^^^^^^^^^^^^^^^^^^^^^
",
    );
}

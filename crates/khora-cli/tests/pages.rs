//! A published program, taken off its page and run as a reader runs it.
//!
//! **What went wrong.** "Save a file safely" opens with a program whose
//! comment says that it counts from 0 on the first run. In a new project it
//! said `not counted: IoError::NotFound(data/visits.txt)`, because nothing
//! made `data`, and the page did not say to. Reading it over could not find
//! that; an empty directory does.

#![cfg(feature = "llvm")]

use std::path::Path;
use std::process::Command;

mod pinned;

/// The first block of `lang` on a page of the cookbook.
fn first_block(page: &str, lang: &str) -> String {
    let at = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../website/content/docs/cookbook").join(page);
    let text = std::fs::read_to_string(&at).expect("the page").replace("\r\n", "\n");
    let (_, rest) = text.split_once(&format!("```{lang}\n")).expect("a block");
    rest.split_once("```").expect("its end").0.to_string()
}

#[test]
fn saving_a_file_counts_from_its_first_run() {
    let tmp = tempfile::tempdir().expect("a temporary directory");
    let project = tmp.path().join("visits");
    std::fs::create_dir_all(project.join("src")).expect("a src directory");
    std::fs::write(project.join("src/main.kh"), first_block("saving-a-file.md", "khora")).expect("the program");
    let manifest = format!(
        "[package]\nname = \"visits\"\nversion = \"0.1.0\"\n\n[toolchain]\nversion = \"{}\"\n\n\
         [permissions]\ndefault = \"deny\"\n\n{}",
        khora_toolchain::RUNNING,
        first_block("saving-a-file.md", "toml")
    );
    std::fs::write(project.join("khora.toml"), manifest).expect("the manifest");

    for visit in ["visit 1", "visit 2"] {
        let mut command = Command::new(env!("CARGO_BIN_EXE_khora"));
        if let Some(pinned) = pinned::runtime() {
            command.env("KHORA_RT_LIB", pinned);
        }
        let out = command
            .args(["run", "."])
            .current_dir(&project)
            .env("KHORA_HOME", tmp.path().join("home"))
            .output()
            .expect("running khora");
        let (said, why) = (String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        assert!(out.status.success() && said.trim_end() == visit, "{visit}: {said}{why}");
    }
}

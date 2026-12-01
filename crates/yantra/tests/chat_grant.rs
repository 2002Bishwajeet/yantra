//! Where `yantra chat new --issue` gets its grant (Y-850): the built binary,
//! with a stand-in `gh` on its `PATH`. No workspace file is there, so each run
//! that passes the grant step stops at the workspace, before GitHub is asked.

// `expect` in a test is a deliberate abort with a message.
#![allow(clippy::expect_used)]

use std::os::unix::fs::PermissionsExt as _;
use std::path::PathBuf;
use std::process::{Command, Output};

const VALUE: &str = "gho_notarealtoken";

struct Shell {
    dir: PathBuf,
}

impl Shell {
    fn new(label: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("yantra-grant-{label}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for sub in ["bin", "home"] {
            std::fs::create_dir_all(dir.join(sub)).expect("a dir");
        }
        Self { dir }
    }

    fn gh(&self, body: &str) {
        let path = self.dir.join("bin/gh");
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).expect("a script");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))
            .expect("executable");
    }

    fn chat_new(&self, token: Option<&str>) -> (Option<i32>, String) {
        let mut yantra = Command::new(env!("CARGO_BIN_EXE_yantra"));
        yantra
            .args(["chat", "new", "nosuch", "--issue", "owner/repo#1"])
            .env_clear()
            .env("PATH", self.dir.join("bin"))
            .env("HOME", self.dir.join("home"))
            .env("XDG_CONFIG_HOME", self.dir.join("home/.config"));
        if let Some(token) = token {
            yantra.env("YANTRA_GITHUB_TOKEN", token);
        }
        let Output { status, stderr, .. } = yantra.output().expect("yantra runs");
        (status.code(), String::from_utf8_lossy(&stderr).into_owned())
    }
}

impl Drop for Shell {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn assert_names_both_fixes(shell: &Shell) {
    let (code, stderr) = shell.chat_new(None);

    assert_eq!(code, Some(1), "{stderr}");
    assert!(stderr.contains("YANTRA_GITHUB_TOKEN"), "{stderr}");
    assert!(stderr.contains("gh auth login"), "{stderr}");
    assert!(!stderr.contains("no workspace named"), "{stderr}");
}

#[test]
fn an_unset_variable_takes_the_token_from_gh_and_says_so() {
    let shell = Shell::new("gh");
    shell.gh(&format!("echo {VALUE}"));
    let (code, stderr) = shell.chat_new(None);

    assert!(stderr.contains("gh auth token"), "{stderr}");
    assert!(!stderr.contains("no GitHub grant"), "{stderr}");
    assert!(!stderr.contains(VALUE), "the value was printed: {stderr}");
    assert!(stderr.contains("no workspace named `nosuch`"), "{stderr}");
    assert_eq!(code, Some(1));
}

#[test]
fn a_gh_that_is_not_logged_in_names_both_fixes() {
    let shell = Shell::new("refused");
    shell.gh("exit 1");
    assert_names_both_fixes(&shell);
}

#[test]
fn no_gh_on_the_path_names_both_fixes() {
    assert_names_both_fixes(&Shell::new("absent"));
}

#[test]
fn a_set_variable_wins_and_gh_is_not_asked() {
    let shell = Shell::new("env");
    let marker = shell.dir.join("gh-ran");
    shell.gh(&format!(": > '{}'\necho {VALUE}", marker.display()));
    let (code, stderr) = shell.chat_new(Some("ghp_fromtheenvironment"));

    assert!(!marker.exists(), "gh ran: {stderr}");
    assert!(!stderr.contains("gh auth token"), "{stderr}");
    assert!(stderr.contains("no workspace named `nosuch`"), "{stderr}");
    assert_eq!(code, Some(1));
}

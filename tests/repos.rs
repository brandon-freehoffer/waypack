//! Two "computers" share repositories that are plain folders on this one.

use std::fs;
use std::path::PathBuf;
use std::process::{Command, Stdio};

use tempfile::TempDir;
use waypack::repos::web_address;

struct Setup {
    dir: TempDir,
}

impl Setup {
    fn new() -> Self {
        let setup = Self {
            dir: tempfile::tempdir().unwrap(),
        };
        setup.git(&["init", "--quiet", "--bare", "context.git"]);
        setup.git(&["init", "--quiet", "--bare", "work.git"]);
        setup
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    fn write(&self, name: &str, text: &str) {
        let path = self.path(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn read(&self, name: &str) -> String {
        // git on Windows may write other line endings.
        fs::read_to_string(self.path(name))
            .unwrap()
            .replace("\r\n", "\n")
    }

    fn git(&self, args: &[&str]) -> String {
        let output = Command::new("git")
            .current_dir(self.dir.path())
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        String::from_utf8(output.stdout).unwrap()
    }

    /// Runs Waypack as on the given computer. `Err` holds the error text.
    fn run(&self, computer: &str, args: &[&str]) -> Result<String, String> {
        let output = Command::new(env!("CARGO_BIN_EXE_waypack"))
            .current_dir(self.dir.path())
            .env("WAYPACK_HOME", self.path(computer))
            .env("GIT_CONFIG_GLOBAL", self.path("no-config"))
            .envs(["AUTHOR", "COMMITTER"].map(|who| (format!("GIT_{who}_NAME"), "Test")))
            .envs(
                ["AUTHOR", "COMMITTER"].map(|who| (format!("GIT_{who}_EMAIL"), "test@example.com")),
            )
            .args(args)
            .stdin(Stdio::null())
            .output()
            .unwrap();
        if output.status.success() {
            Ok(String::from_utf8_lossy(&output.stdout).into_owned())
        } else {
            Err(String::from_utf8_lossy(&output.stderr).into_owned())
        }
    }
}

#[test]
fn a_project_travels_between_computers() {
    let s = Setup::new();
    s.write("Shed/instructions.md", "Use metric units.\n");
    s.write("Shed/files/plan.md", "3 x 2\n");
    s.write("Shed/server.pem", "KEY");

    assert!(
        s.run("pc", &["save", "Shed"])
            .unwrap_err()
            .contains("Add a repository first")
    );
    s.run("pc", &["repo", "add", "context.git"]).unwrap();
    let saved = s.run("pc", &["save", "Shed"]).unwrap();
    assert!(
        saved.contains("server.pem (may hold passwords or keys)"),
        "{saved}"
    );
    assert!(
        s.run("pc", &["save", "Shed"])
            .unwrap_err()
            .contains("already has a project")
    );

    s.run("mac", &["repo", "add", "context.git"]).unwrap();
    assert_eq!(s.read("mac/context/Shed/files/plan.md"), "3 x 2\n");
    assert!(!s.path("mac/context/Shed/server.pem").exists());
    s.run("mac", &["shed", "-o", "out.md"]).unwrap();
    assert!(s.read("out.md").contains("Use metric units."));

    // Changes to different files on both sides come together.
    s.write("mac/context/Shed/notes.md", "Steel roof\n");
    s.write("pc/context/Shed/files/plan.md", "4 x 2\n");
    assert!(s.run("mac", &["sync"]).unwrap().contains("context: synced"));
    s.run("pc", &["sync"]).unwrap();
    s.run("mac", &["sync"]).unwrap();
    for computer in ["pc", "mac"] {
        assert_eq!(
            s.read(&format!("{computer}/context/Shed/notes.md")),
            "Steel roof\n"
        );
        assert_eq!(
            s.read(&format!("{computer}/context/Shed/files/plan.md")),
            "4 x 2\n"
        );
        assert!(s.run(computer, &["sync"]).unwrap().contains("up to date"));
    }
}

#[test]
fn a_conflict_loses_nothing() {
    let s = Setup::new();
    s.write("Shed/notes.md", "one\n");
    s.run("pc", &["repo", "add", "context.git"]).unwrap();
    s.run("pc", &["save", "Shed"]).unwrap();
    s.run("mac", &["repo", "add", "context.git"]).unwrap();
    s.write("pc/context/Shed/notes.md", "from pc\n");
    s.write("mac/context/Shed/notes.md", "from mac\n");
    s.run("pc", &["sync"]).unwrap();
    let error = s.run("mac", &["sync"]).unwrap_err();
    assert!(
        error.contains("changed here and on another computer"),
        "{error}"
    );
    assert_eq!(s.read("mac/context/Shed/notes.md"), "from mac\n");
    assert_eq!(
        s.git(&["-C", "context.git", "show", "HEAD:Shed/notes.md"]),
        "from pc\n"
    );
}

#[test]
fn secrets_are_not_sent() {
    let s = Setup::new();
    s.run("pc", &["repo", "add", "context.git"]).unwrap();
    s.write("pc/context/Shed/notes.md", "one\n");
    s.write("pc/context/Shed/.env", "TOKEN=1\n");
    let error = s.run("pc", &["sync"]).unwrap_err();
    assert!(error.contains("Shed/.env"), "{error}");
    assert!(s.git(&["ls-remote", "context.git"]).is_empty());

    s.write("pc/context/.gitignore", ".env\n");
    s.run("pc", &["sync"]).unwrap();
    let sent = s.git(&["-C", "context.git", "ls-tree", "-r", "--name-only", "HEAD"]);
    assert_eq!(sent, ".gitignore\nShed/notes.md\n");
}

#[test]
fn several_repositories_work_side_by_side() {
    let s = Setup::new();
    assert!(
        s.run("pc", &["repo", "list"])
            .unwrap()
            .contains("No repositories yet")
    );
    s.run("pc", &["repo", "add", "context.git"]).unwrap();
    assert!(
        s.run("pc", &["repo", "add", "context.git"])
            .unwrap_err()
            .contains("--name")
    );
    s.run("pc", &["repo", "add", "work.git", "--name", "job"])
        .unwrap();
    s.write("Shed/notes.md", "one\n");
    assert!(
        s.run("pc", &["save", "Shed"])
            .unwrap_err()
            .contains("--to NAME")
    );
    s.run("pc", &["save", "Shed", "--to", "job"]).unwrap();
    s.run("pc", &["save", "Shed", "--to", "context"]).unwrap();
    let list = s.run("pc", &["repo", "list"]).unwrap();
    assert_eq!(list.matches("  Shed").count(), 2, "{list}");

    fs::remove_dir_all(s.path("Shed")).unwrap();
    assert!(
        s.run("pc", &["Shed", "--list"])
            .unwrap_err()
            .contains("repository/project")
    );
    s.run("pc", &["job/Shed", "--list"]).unwrap();

    // One repository that fails does not hold up the other.
    fs::rename(s.path("context.git"), s.path("moved.git")).unwrap();
    s.write("pc/job/Shed/notes.md", "two\n");
    assert!(s.run("pc", &["sync"]).unwrap_err().contains("context: git"));
    assert_eq!(
        s.git(&["-C", "work.git", "show", "HEAD:Shed/notes.md"]),
        "two\n"
    );

    s.run("pc", &["repo", "remove", "context"]).unwrap();
    assert!(s.path("pc/context/Shed/notes.md").exists());
    s.run("pc", &["Shed", "--list"]).unwrap();
}

#[test]
fn addresses_are_understood() {
    for (address, web) in [
        (
            "https://github.com/a/b.git",
            Some("https://github.com/a/b.git"),
        ),
        (
            "https://user:token@github.com/a/b",
            Some("https://github.com/a/b"),
        ),
        ("git@github.com:a/b.git", Some("https://github.com/a/b.git")),
        (
            "ssh://git@example.com:2222/a/b",
            Some("https://example.com/a/b"),
        ),
        ("C:\\repos\\b", None),
        ("../b.git", None),
        ("/srv/b.git", None),
        ("file:///srv/b.git", None),
    ] {
        assert_eq!(web_address(address).as_deref(), web, "{address}");
    }
}

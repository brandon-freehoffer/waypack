use std::fs;
use std::path::Path;
use std::process::{Command, Output, Stdio};

use tempfile::TempDir;
use waypack::{Pack, Skip, dropped_path};

fn folder(files: &[(&str, &[u8])]) -> TempDir {
    let dir = tempfile::tempdir().unwrap();
    for (name, bytes) in files {
        let path = dir.path().join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    }
    dir
}

fn names(pack: &Pack) -> Vec<&str> {
    pack.all_files().map(|f| f.name.as_str()).collect()
}

fn waypack(current: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_waypack"))
        .current_dir(current)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

#[test]
fn context_is_ordered_and_complete() {
    let dir = folder(&[
        ("b/deep.txt", b"deep"),
        ("a.md", b"Before\n```\ncode\n```\n"),
        ("notes.md", b"Budget is 2000."),
        ("instructions.md", b"Be brief."),
    ]);
    let pack = Pack::read(dir.path()).unwrap();
    assert_eq!(
        names(&pack),
        ["instructions.md", "notes.md", "a.md", "b/deep.txt"]
    );

    let text = pack.to_markdown();
    let at = |part: &str| text.find(part).unwrap_or_else(|| panic!("missing {part}"));
    assert!(at("Be brief.") < at("Budget is 2000."));
    assert!(at("Budget is 2000.") < at("## a.md"));
    // The file has a ``` fence of its own, so it needs a longer one around it.
    assert!(text.contains("## a.md\n\n````\nBefore\n```\ncode\n```\n````\n"));
    assert!(text.contains("## b/deep.txt\n\n```\ndeep\n```\n"));
}

#[test]
fn private_and_generated_files_stay_out() {
    let dir = folder(&[
        ("main.rs", b"fn main() {}"),
        (".env", b"TOKEN=1"),
        (".git/config", b"x"),
        ("prod.env", b"TOKEN=1"),
        ("server.pem", b"KEY"),
        ("config/secrets.yaml", b"KEY"),
        ("secrets.rs", b"mod secrets;"),
        ("node_modules/a/index.js", b"x"),
        ("sub/target/out.txt", b"x"),
        ("build.log", b"x"),
        ("draft.txt", b"x"),
        (".gitignore", b"*.log\n"),
        (".waypackignore", b"draft.txt\n"),
    ]);
    let pack = Pack::read(dir.path()).unwrap();
    assert_eq!(names(&pack), ["main.rs", "secrets.rs"]);
    let secret = |name: &str| (name.to_owned(), Skip::MayHoldSecrets);
    assert_eq!(
        pack.skipped,
        [
            secret("config/secrets.yaml"),
            secret("prod.env"),
            secret("server.pem")
        ]
    );
}

#[test]
fn files_that_are_not_text_are_reported() {
    let big = vec![b'a'; 1024 * 1024 + 1];
    let dir = folder(&[
        ("photo.png", &[0x89, b'P', 0, 0xFF]),
        ("big.txt", &big),
        ("empty.txt", b""),
        ("notepad.txt", &[0xFF, 0xFE, b'h', 0, 0xE9, 0]),
        ("bom.txt", b"\xEF\xBB\xBFhello"),
    ]);
    let pack = Pack::read(dir.path()).unwrap();
    let texts: Vec<_> = pack.files.iter().map(|f| f.text.as_str()).collect();
    assert_eq!(texts, ["hello", "hé"]);
    assert_eq!(
        pack.skipped,
        [
            ("big.txt".to_owned(), Skip::TooBig),
            ("photo.png".to_owned(), Skip::NotText)
        ]
    );
}

#[test]
fn repeated_instructions_are_packed_once() {
    let dir = folder(&[("AGENTS.md", b"Same"), ("CLAUDE.md", b"Same")]);
    assert_eq!(names(&Pack::read(dir.path()).unwrap()), ["AGENTS.md"]);
    let dir = folder(&[("CLAUDE.md", b"Two"), ("instructions.md", b"One")]);
    let pack = Pack::read(dir.path()).unwrap();
    assert_eq!(names(&pack), ["instructions.md", "CLAUDE.md"]);
}

#[cfg(unix)]
#[test]
fn links_are_not_followed() {
    let outside = folder(&[("private.txt", b"private")]);
    let dir = folder(&[("a.txt", b"a")]);
    std::os::unix::fs::symlink(outside.path(), dir.path().join("link")).unwrap();
    let file = outside.path().join("private.txt");
    std::os::unix::fs::symlink(file, dir.path().join("link.txt")).unwrap();
    assert_eq!(names(&Pack::read(dir.path()).unwrap()), ["a.txt"]);
}

#[test]
fn new_project_can_be_exported_again_and_again() {
    let dir = tempfile::tempdir().unwrap();
    assert!(waypack(dir.path(), &["new", "My trip"]).status.success());
    assert!(!waypack(dir.path(), &["new", "My trip"]).status.success());

    // Exporting into the project itself must not pack the last export.
    let project = dir.path().join("My trip");
    let export = project.join("My trip.waypack.md");
    let mut sizes = Vec::new();
    for _ in 0..3 {
        let output = waypack(&project, &["-o", "."]);
        assert!(output.status.success(), "{output:?}");
        sizes.push(fs::read_to_string(&export).unwrap());
    }
    assert!(sizes[0].contains("# Project: My trip"));
    assert_eq!(sizes[0], sizes[2]);
}

#[test]
fn an_export_never_replaces_other_files() {
    let dir = folder(&[("p/instructions.md", b"Hi"), ("mine.md", b"precious")]);
    let output = waypack(dir.path(), &["p", "-o", "mine.md"]);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("not made by Waypack"));
    assert_eq!(fs::read(dir.path().join("mine.md")).unwrap(), b"precious");
}

#[test]
fn list_shows_files_without_their_contents() {
    let dir = folder(&[("a.txt", b"contents"), ("x.pdf", b"\0")]);
    let output = waypack(dir.path(), &["--list", "."]);
    let text = stdout(&output);
    assert!(output.status.success());
    assert!(text.contains("a.txt") && text.contains("x.pdf (not a text file)"));
    assert!(!text.contains("contents"));
}

#[test]
fn an_unprepared_folder_is_only_packed_when_named() {
    let dir = folder(&[("download.txt", b"x")]);
    let output = waypack(dir.path(), &[]);
    assert!(!output.status.success());
    assert!(!stdout(&output).contains("download.txt"));
}

#[test]
fn mistakes_are_explained() {
    let dir = folder(&[("a.txt", b"x")]);
    fs::create_dir(dir.path().join("empty")).unwrap();
    for (args, expected) in [
        (["--list", "missing"], "missing"),
        (["--list", "a.txt"], "is not a folder"),
        (["--list", "empty"], "no text files"),
    ] {
        let output = waypack(dir.path(), &args);
        assert!(!output.status.success());
        let error = String::from_utf8_lossy(&output.stderr);
        assert!(error.contains(expected), "{error}");
    }
}

#[test]
fn dragged_paths_are_understood() {
    let windows = |line| dropped_path(line, true).unwrap();
    assert_eq!(windows("C:\\a\r\n"), Path::new("C:\\a"));
    assert_eq!(windows("\"C:\\My trip\"\r\n"), Path::new("C:\\My trip"));
    let mac = |line| dropped_path(line, false).unwrap();
    assert_eq!(
        mac("/Users/b/My\\ trip\\ \\(1\\) \n"),
        Path::new("/Users/b/My trip (1)")
    );
    assert_eq!(mac("'/Users/b/My trip'\n"), Path::new("/Users/b/My trip"));
    assert_eq!(dropped_path("\n", false), None);
}

use std::fs::{self, File};
use std::io::Write;
use std::path::Path;

use waypack::bundle;
use waypack::project::{
    Chat, FileBody, Message, Project, is_portable_name, list_projects, portable_name,
};
use waypack::prompt;
use waypack::settings::{Accent, Settings, ThemeChoice};

fn sample(dir: &Path) -> Project {
    let mut project = Project::create(dir, "Trip: Norway?").unwrap();
    project.meta.description = "Plan a trip".into();
    project.instructions = "Answer briefly.".into();
    project.notes = "Budget is 2000.".into();
    project.save_context().unwrap();

    let source = dir.join("route.md");
    fs::write(&source, "Oslo\n```\nBergen\n```\n").unwrap();
    project.add_file(&source).unwrap();
    fs::write(&source, "second").unwrap();
    assert_eq!(project.add_file(&source).unwrap(), "route (2).md");
    fs::write(dir.join("photo.png"), [0x89, b'P', 0, 0xFF]).unwrap();
    project.add_file(&dir.join("photo.png")).unwrap();

    let id = project.new_chat().id.clone();
    let chat = project.chat_mut(&id).unwrap();
    chat.title = "Ferries".into();
    chat.messages.push(Message::user("Which ferry?"));
    chat.messages.push(Message::assistant(
        "The night one.",
        "DeepSeek",
        "deepseek-flash",
    ));
    project.save_chat(&id).unwrap();
    project
}

fn zip_with(path: &Path, entries: &[(&str, &str)]) {
    let mut zip = zip::ZipWriter::new(File::create(path).unwrap());
    for (name, text) in entries {
        zip.start_file(*name, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(text.as_bytes()).unwrap();
    }
    zip.finish().unwrap();
}

const META: (&str, &str) = ("project.toml", "format = 1\nname = \"Shared\"\n");

#[test]
fn bundle_round_trip_keeps_everything() {
    let dir = tempfile::tempdir().unwrap();
    let project = sample(dir.path());
    let zip = dir.path().join("trip.zip");
    bundle::export(&project, &zip, true).unwrap();

    let other = tempfile::tempdir().unwrap();
    let root = bundle::import(&zip, other.path()).unwrap();
    let copy = Project::open(&root).unwrap();
    let original = Project::open(&project.root).unwrap();
    assert_eq!(copy.meta, original.meta);
    assert_eq!(copy.instructions, "Answer briefly.");
    assert_eq!(copy.notes, "Budget is 2000.");
    assert_eq!(copy.files, original.files);
    assert_eq!(copy.files.len(), 3);
    assert_eq!(copy.chats, original.chats);
    assert_eq!(
        copy.chats[0].messages[1].model.as_deref(),
        Some("deepseek-flash")
    );

    // A second import does not touch the first one.
    let second = bundle::import(&zip, other.path()).unwrap();
    assert_ne!(second, root);
    assert_eq!(list_projects(other.path()).len(), 2);
}

#[test]
fn export_can_leave_chats_out() {
    let dir = tempfile::tempdir().unwrap();
    let project = sample(dir.path());
    let zip = dir.path().join("trip.zip");
    bundle::export(&project, &zip, false).unwrap();
    let root = bundle::import(&zip, &dir.path().join("in")).unwrap();
    assert!(Project::open(&root).unwrap().chats.is_empty());
}

#[test]
fn import_accepts_a_zipped_folder_and_ignores_other_files() {
    let dir = tempfile::tempdir().unwrap();
    let zip = dir.path().join("a.zip");
    zip_with(
        &zip,
        &[
            ("My trip/project.toml", META.1),
            ("My trip/notes.md", "hello"),
            ("My trip/.DS_Store", "junk"),
            ("__MACOSX/My trip/notes.md", "junk"),
        ],
    );
    let root = bundle::import(&zip, &dir.path().join("in")).unwrap();
    assert_eq!(Project::open(&root).unwrap().notes, "hello");
    assert!(!root.join(".DS_Store").exists());
}

#[test]
fn import_refuses_unsafe_or_foreign_zips_and_leaves_nothing_behind() {
    let dir = tempfile::tempdir().unwrap();
    let projects = dir.path().join("in");
    let zip = dir.path().join("bad.zip");
    for name in [
        "files/../../../evil.txt",
        "files/..\\..\\evil.txt",
        "files/C:/evil.txt",
        "files//evil.txt",
        "files/notes.txt:hidden",
        "files/CON.txt",
        "chats/../../evil.json",
    ] {
        zip_with(&zip, &[META, (name, "x")]);
        let error = bundle::import(&zip, &projects).unwrap_err().to_string();
        assert!(error.contains("unsafe path"), "{name}: {error}");
    }
    zip_with(&zip, &[("readme.txt", "x")]);
    assert!(bundle::import(&zip, &projects).is_err());
    zip_with(
        &zip,
        &[("project.toml", "format = 99\nname = \"Future\"\n")],
    );
    let error = bundle::import(&zip, &projects).unwrap_err().to_string();
    assert!(error.contains("Update Waypack"), "{error}");
    fs::write(&zip, "not a zip").unwrap();
    assert!(bundle::import(&zip, &projects).is_err());

    assert_eq!(fs::read_dir(&projects).unwrap().count(), 0);
    assert!(!dir.path().join("evil.txt").exists());
}

#[test]
fn import_refuses_symlinks() {
    let dir = tempfile::tempdir().unwrap();
    let zip = dir.path().join("link.zip");
    let mut writer = zip::ZipWriter::new(File::create(&zip).unwrap());
    let options = zip::write::SimpleFileOptions::default();
    writer.start_file(META.0, options).unwrap();
    writer.write_all(META.1.as_bytes()).unwrap();
    writer
        .add_symlink("files/link", "/etc/passwd", options)
        .unwrap();
    writer.finish().unwrap();
    assert!(bundle::import(&zip, &dir.path().join("in")).is_err());
}

#[test]
fn a_broken_chat_does_not_block_the_project() {
    let dir = tempfile::tempdir().unwrap();
    let project = sample(dir.path());
    fs::write(project.root.join("chats/broken.json"), "{").unwrap();
    let project = Project::open(&project.root).unwrap();
    assert_eq!(project.chats.len(), 1);
    assert_eq!(project.warnings.len(), 1);
    assert!(project.root.join("chats/broken.json").exists());
}

#[test]
fn prompt_holds_the_context_and_skips_what_is_not_sent() {
    let dir = tempfile::tempdir().unwrap();
    let mut project = sample(dir.path());
    let text = prompt::system_prompt(&project);
    for part in [
        "Trip: Norway?",
        "Plan a trip",
        "Answer briefly.",
        "Budget is 2000.",
    ] {
        assert!(text.contains(part), "{part}");
    }
    // The file has a ``` fence of its own, so it needs a longer one around it.
    assert!(text.contains("## route.md\n\n````\nOslo"));
    assert!(!text.contains("photo.png"));
    let photo = project
        .files
        .iter()
        .find(|f| f.name == "photo.png")
        .unwrap();
    assert!(matches!(photo.body, FileBody::NotSent(_)));

    project.meta.excluded_files.insert("route.md".into());
    assert!(!prompt::system_prompt(&project).contains("Bergen"));

    let pasted = prompt::paste_prompt(&project, project.chats.first());
    assert!(pasted.contains("**User:**\n\nWhich ferry?"));
    assert!(pasted.contains("**Assistant:**\n\nThe night one."));
}

#[test]
fn names_work_on_windows() {
    for bad in [
        "", ".", "..", "a/b", "a\\b", "a:b", "nul", "Com1.txt", "x.", "x ",
    ] {
        assert!(!is_portable_name(bad), "{bad:?}");
        assert!(is_portable_name(&portable_name(bad)), "{bad:?}");
    }
    for good in ["a.txt", "console.log", "com.txt", "日本.md", ".env"] {
        assert!(is_portable_name(good), "{good:?}");
    }
}

#[test]
fn project_names_become_usable_folders() {
    let dir = tempfile::tempdir().unwrap();
    for name in ["...", ".hidden", "CON", "a/b", "Trip", "Trip"] {
        let project = Project::create(dir.path(), name).unwrap();
        assert_eq!(project.root.parent(), Some(dir.path()), "{name}");
        assert_eq!(Project::open(&project.root).unwrap().meta.name, name);
    }
    assert_eq!(list_projects(dir.path()).len(), 6);
    assert!(Project::create(dir.path(), "  ").is_err());
}

#[test]
fn chat_titles_are_short() {
    assert_eq!(Chat::title_from("\n  Hello there \nmore"), "Hello there");
    assert!(Chat::title_from(&"é".repeat(200)).chars().count() <= 49);
}

#[test]
fn settings_keep_edits_and_gain_new_providers() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("deep/settings.json");
    let mut settings = Settings::load(&path).unwrap();
    settings.providers.retain(|p| p.id != "xai");
    settings.providers[0].model = "my-model".into();
    settings.provider = "gone".into();
    settings.save(&path).unwrap();
    let settings = Settings::load(&path).unwrap();
    assert!(settings.providers.iter().any(|p| p.id == "xai"));
    assert_eq!(settings.providers[0].model, "my-model");
    assert_eq!(settings.provider, "openai");
}

#[test]
fn appearance_is_dark_by_default_and_remembered() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    // Settings written before appearance existed still load.
    fs::write(&path, r#"{"projects_dir":"x"}"#).unwrap();
    let mut settings = Settings::load(&path).unwrap();
    assert_eq!(settings.appearance.theme, ThemeChoice::Dark);
    assert_eq!(settings.appearance.zoom(), 1.0);
    settings.appearance.theme = ThemeChoice::System;
    settings.appearance.accent = Accent::Violet;
    settings.appearance.size = 0;
    settings.save(&path).unwrap();
    let loaded = Settings::load(&path).unwrap();
    assert_eq!(loaded, settings);
    assert_eq!(loaded.appearance.zoom(), 0.5);
}

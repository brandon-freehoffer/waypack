//! All sample data here is made up.

use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use serde_json::{Value, json};
use waypack::Pack;
use waypack::export::{Export, Service, is_export, unused_folder, write_folder};

fn zip(path: &Path, files: &[(&str, &[u8])]) -> PathBuf {
    let mut zip = zip::ZipWriter::new(File::create(path).unwrap());
    for (name, bytes) in files {
        zip.start_file(*name, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(bytes).unwrap();
    }
    zip.finish().unwrap();
    path.to_owned()
}

fn bytes(value: &Value) -> Vec<u8> {
    serde_json::to_vec(value).unwrap()
}

fn claude_projects() -> Value {
    json!([
        {
            "uuid": "p1", "name": "Garden shed", "description": "Build a shed",
            "prompt_template": "Use metric units.", "is_private": true,
            "docs": [
                {"uuid": "d1", "filename": "../plan.md", "content": "3 x 2 metres"},
                {"uuid": "d2", "filename": "photo.jpg", "content": ""},
                {"uuid": "d3", "filename": ".env", "content": "shown"}
            ]
        },
        {"uuid": "p2", "name": "Garden", "description": null, "prompt_template": null, "docs": []}
    ])
}

fn claude_chats() -> Value {
    let message = |id: &str, parent: &str, sender: &str, time: u32, text: &str| {
        json!({
            "uuid": id, "parent_message_uuid": parent, "sender": sender, "text": "",
            "content": [{"type": "thinking", "thinking": "secret thoughts"}, {"type": "text", "text": text}],
            "created_at": format!("2026-12-01T10:00:{time:02}Z"), "attachments": [], "files": []
        })
    };
    let mut first = message("m1", "root", "human", 1, "Which roof?");
    first["attachments"] = json!([{"file_name": "paste.txt", "extracted_content": "Rain: 900 mm"}]);
    first["files"] = json!([{"file_name": "roof.png", "file_uuid": "f"}]);
    let mut last = message("m4", "m3", "assistant", 9, "Steel it is.");
    last["content"].as_array_mut().unwrap().extend([
        json!({"type": "tool_use", "name": "artifacts", "input":
            {"command": "create", "id": "a", "title": "Parts", "content": "10 screws"}}),
        json!({"type": "tool_use", "name": "artifacts", "input":
            {"command": "update", "id": "a", "old_str": "10", "new_str": "12"}}),
    ]);
    json!([
        {
            "uuid": "c1", "name": "Shed roof", "created_at": "2026-12-01T10:00:00Z",
            "chat_messages": [
                first,
                message("m2", "m1", "assistant", 2, "Abandoned answer"),
                message("m3", "m1", "assistant", 3, "Slate or steel?"),
                last
            ]
        },
        {},
        {"uuid": "c2", "name": "", "created_at": "2026-12-03T10:00:00Z",
         "chat_messages": [{"sender": "human", "text": "Old style"}]},
        {"uuid": "c3", "chat_messages": "not a list"}
    ])
}

fn chatgpt_chats() -> Value {
    let node = |parent: Value, role: &str, time: f64, content: Value| {
        json!({"parent": parent, "message": {
            "author": {"role": role}, "create_time": time, "content": content, "metadata": {}
        }})
    };
    let text = |text: &str| json!({"content_type": "text", "parts": [text]});
    let cited = "Try \u{e200}entity\u{e202}[\"city\",\"Oslo\"]\u{e201}.\u{e200}cite\u{e202}turn0search3\u{e201}";
    let mut canvas = node(
        json!("b"),
        "assistant",
        3.0,
        json!({"content_type": "code", "text": "{\"name\":\"route\",\"type\":\"document\",\"content\":\"Oslo first\"}"}),
    );
    canvas["message"]["recipient"] = json!("canmore.create_textdoc");
    let mut question = node(json!("root"), "user", 1.0, text("Where to?"));
    question["message"]["metadata"] = json!({"attachments": [{"id": "f", "name": "map.pdf"}]});
    json!([
        {
            "conversation_id": "g1", "title": "Trip", "create_time": 1_798_000_000.5,
            "gizmo_id": "g-p-abc", "current_node": "d",
            "mapping": {
                "root": {"parent": null, "message": null},
                "a": question,
                "b": node(json!("a"), "assistant", 2.0, json!({"content_type": "thoughts", "thoughts": []})),
                "c": canvas,
                "d": node(json!("c"), "assistant", 4.0, text(cited)),
                "x": node(json!("a"), "assistant", 9.0, text("Abandoned answer"))
            }
        },
        {
            "id": "g2", "title": "Recipe", "create_time": null, "gizmo_id": "g-custom",
            "current_node": "gone",
            "mapping": {
                "a": node(json!("b"), "user", 1.0, text("Soup?")),
                "b": node(json!("a"), "assistant", 2.0, text("Yes"))
            }
        }
    ])
}

fn waypack(current: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_waypack"))
        .current_dir(current)
        .env("WAYPACK_HOME", current.join("home"))
        .args(args)
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

#[test]
fn claude_projects_and_chats_are_read() {
    let dir = tempfile::tempdir().unwrap();
    // Newer exports are split over several zips, with a file for each project.
    let projects = claude_projects();
    let memories = json!([{"project_memories": {"p1": "Prefers steel."}}]);
    let zips = [
        zip(
            &dir.path().join("a.zip"),
            &[
                ("projects/p1.json", &bytes(&projects[0])),
                ("projects/p2.json", &bytes(&projects[1])),
                ("memories.json", &bytes(&memories)),
            ],
        ),
        zip(
            &dir.path().join("b.zip"),
            &[("export/conversations.json", &bytes(&claude_chats()))],
        ),
    ];
    let export = Export::read(&zips).unwrap();
    assert_eq!(export, Export::read(&[dir.path().to_owned()]).unwrap());
    assert_eq!(export.unreadable, 1);

    let shed = export.find_project("garden shed").unwrap();
    assert_eq!(shed.service, Service::Claude);
    assert_eq!(shed.memory, "Prefers steel.");
    assert_eq!(shed.missing_files, ["photo.jpg"]);
    assert_eq!(export.find_project("garden").unwrap().id, "p2");
    assert!(
        export
            .find_project("ard")
            .unwrap_err()
            .contains("More than one")
    );

    let titles: Vec<_> = export.chats.iter().map(|c| c.title.as_str()).collect();
    assert_eq!(titles, ["Untitled chat", "Shed roof"]);
    let roof = export.find_chats("ROOF shed")[0];
    assert_eq!(
        roof.transcript,
        "# Shed roof\n\nA chat with Claude from 2026-12-01.\n\
         \n**User:**\n\nWhich roof?\n\n\nAttached paste.txt:\n\n```\nRain: 900 mm\n```\n\
         \n[Attached roof.png, which is not included here]\n\
         \n**Assistant:**\n\nSlate or steel?\n\
         \n**Assistant:**\n\nSteel it is.\n\
         \n## Documents from this chat\n\nParts:\n\n```\n12 screws\n```\n"
    );
}

#[test]
fn chatgpt_projects_are_found_through_their_chats() {
    let dir = tempfile::tempdir().unwrap();
    let chats = chatgpt_chats();
    let export = zip(
        &dir.path().join("a.zip"),
        &[
            ("conversations-000.json", &bytes(&json!([chats[0]]))),
            ("conversations-001.json", &bytes(&json!([chats[1]]))),
            ("file-1.dat", b"\0"),
        ],
    );
    let export = Export::read(&[export]).unwrap();
    let [project] = &export.projects[..] else {
        panic!("{:?}", export.projects)
    };
    assert_eq!((project.id.as_str(), &project.name), ("g-p-abc", &None));
    let chats: Vec<_> = export.project_chats(project).collect();
    assert_eq!(chats.len(), 1);
    assert_eq!(
        chats[0].transcript,
        "# Trip\n\nA chat with ChatGPT from 2026-12-23.\n\
         \n**User:**\n\nWhere to?\n\n[Attached map.pdf, which is not included here]\n\
         \n**Assistant:**\n\nTry Oslo.\n\
         \n## Documents from this chat\n\nroute (first version):\n\n```\nOslo first\n```\n"
    );
    // Parents that go in a circle must not hang it.
    let soup = export.find_chats("recipe")[0];
    assert!(soup.transcript.contains("Soup?") && soup.date.is_empty());
}

#[test]
fn zips_inside_a_zip_are_read() {
    let dir = tempfile::tempdir().unwrap();
    let inner = zip(
        &dir.path().join("inner.zip"),
        &[("conversations.json", &bytes(&chatgpt_chats()))],
    );
    let inner = fs::read(inner).unwrap();
    let outer = zip(
        &dir.path().join("outer.zip"),
        &[("Conversations__1.zip", &inner)],
    );
    assert_eq!(Export::read(&[outer]).unwrap().chats.len(), 2);
}

#[test]
fn exports_are_told_apart_from_other_folders() {
    let dir = tempfile::tempdir().unwrap();
    let path = |name: &str| dir.path().join(name);
    for name in ["plain", "downloads", "unzipped", "project"] {
        fs::create_dir(path(name)).unwrap();
    }
    zip(&path("plain/photos.zip"), &[("a.jpg", b"x")]);
    zip(&path("downloads/photos.zip"), &[("a.jpg", b"x")]);
    zip(
        &path("downloads/data.zip"),
        &[("conversations.json", b"[]")],
    );
    fs::write(path("unzipped/conversations.json"), "[]").unwrap();
    zip(&path("project/data.zip"), &[("conversations.json", b"[]")]);
    fs::write(path("project/instructions.md"), "Hi").unwrap();
    assert!(!is_export(&path("plain")));
    assert!(is_export(&path("downloads")));
    assert!(is_export(&path("unzipped")));
    assert!(!is_export(&path("project")));

    let error = Export::read(&[path("plain/photos.zip")]).unwrap_err();
    assert!(error.to_string().contains("not a Claude or ChatGPT export"));
}

#[test]
fn a_project_folder_can_be_filled_from_both_services() {
    let dir = tempfile::tempdir().unwrap();
    let claude = zip(
        &dir.path().join("claude.zip"),
        &[
            ("projects.json", &bytes(&claude_projects())),
            ("conversations.json", &bytes(&claude_chats())),
        ],
    );
    let chatgpt = zip(
        &dir.path().join("chatgpt.zip"),
        &[("conversations.json", &bytes(&chatgpt_chats()))],
    );
    let export = Export::read(&[claude, chatgpt]).unwrap();
    let shed = export.find_project("p1").unwrap();
    let trip = export.find_project("g-p-abc").unwrap();
    let folder = dir.path().join("Mixed");
    fs::create_dir(&folder).unwrap();
    fs::write(folder.join("instructions.md"), "My own rule.\n").unwrap();
    // Doing it twice changes nothing the second time.
    for _ in 0..2 {
        write_folder(&folder, Some(shed), &export.find_chats("roof")).unwrap();
        let chats: Vec<_> = export.project_chats(trip).collect();
        write_folder(&folder, Some(trip), &chats).unwrap();
    }
    assert_eq!(
        fs::read_to_string(folder.join("instructions.md")).unwrap(),
        "My own rule.\n\nBuild a shed\n\nUse metric units.\n"
    );
    assert!(!folder.join("notes.md").exists());
    let pack = Pack::read(&folder).unwrap();
    let names: Vec<_> = pack.files.iter().map(|f| f.name.as_str()).collect();
    assert_eq!(
        names,
        [
            "chats/2026-12-01 Shed roof.md",
            "chats/2026-12-23 Trip.md",
            "files/_..-plan.md"
        ]
    );
    // A file whose name suggests secrets is kept, but never packed.
    assert_eq!(pack.skipped[0].0, "files/_.env");

    fs::write(folder.join("files/_..-plan.md"), "My edit").unwrap();
    write_folder(&folder, Some(shed), &[]).unwrap();
    assert_eq!(
        fs::read_to_string(folder.join("files/_..-plan.md")).unwrap(),
        "My edit"
    );
    assert!(folder.join("files/_..-plan (2).md").exists());
}

#[test]
fn names_from_an_export_stay_in_place() {
    let parent = Path::new("parent");
    for name in ["../../x", "/etc", "C:\\x", "..", "", "CON", "a/b"] {
        let folder = unused_folder(parent, name);
        assert_eq!(folder.parent(), Some(parent), "{name}");
        assert_ne!(folder.file_name().unwrap(), "..", "{name}");
    }
}

#[test]
fn the_command_imports_and_packs() {
    let dir = tempfile::tempdir().unwrap();
    zip(
        &dir.path().join("data.zip"),
        &[
            ("projects.json", &bytes(&claude_projects())),
            ("conversations.json", &bytes(&claude_chats())),
        ],
    );
    let list = waypack(dir.path(), &["data.zip", "--list"]);
    let text = String::from_utf8_lossy(&list.stdout).into_owned();
    assert!(
        text.contains("1. Garden shed [Claude, files: 2, id p1]"),
        "{text}"
    );
    assert!(text.contains("2026-12-01 Shed roof"), "{text}");

    let args = [
        "data.zip",
        "--project",
        "garden shed",
        "--chat",
        "roof",
        "-o",
        "out.md",
    ];
    for _ in 0..2 {
        let output = waypack(dir.path(), &args);
        assert!(output.status.success(), "{output:?}");
        assert!(String::from_utf8_lossy(&output.stdout).contains("photo.jpg"));
    }
    let packed = fs::read_to_string(dir.path().join("out.md")).unwrap();
    for part in ["Use metric units.", "3 x 2 metres", "Steel it is."] {
        assert!(packed.contains(part), "{part}");
    }
    // The second time went into a folder of its own.
    assert!(dir.path().join("Garden shed (2)").is_dir());

    let output = waypack(dir.path(), &["data.zip"]);
    assert!(String::from_utf8_lossy(&output.stderr).contains("Choose with --project"));
}

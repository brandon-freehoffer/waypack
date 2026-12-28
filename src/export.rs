//! Reads the data exports that Claude and ChatGPT give their users, and turns
//! one project from them into an ordinary project folder.
//!
//! Neither company documents its format, and both change it. Everything here is
//! optional on purpose: what is missing is left out and reported, and one odd
//! chat never stops the rest.

use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::fs::{self, File};
use std::io::{self, Read, Seek};
use std::path::{Path, PathBuf};

use serde::Deserialize;
use serde_json::Value;
use serde_json::value::RawValue;
use time::OffsetDateTime;
use zip::ZipArchive;

use crate::{INSTRUCTION_FILES, NOTES_FILE, fence_for, looks_like_project};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Service {
    Claude,
    ChatGpt,
}

impl Service {
    pub fn name(self) -> &'static str {
        match self {
            Self::Claude => "Claude",
            Self::ChatGpt => "ChatGPT",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Project {
    pub service: Service,
    pub id: String,
    /// ChatGPT's export leaves the name out.
    pub name: Option<String>,
    pub description: String,
    pub instructions: String,
    /// What Claude remembered about the project.
    pub memory: String,
    /// File name and text.
    pub files: Vec<(String, String)>,
    /// Files the export names without their text.
    pub missing_files: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Chat {
    pub service: Service,
    pub id: String,
    pub title: String,
    /// `YYYY-MM-DD`, or empty.
    pub date: String,
    /// The project it belongs to, when the export says so.
    pub project: Option<String>,
    /// The conversation as Markdown.
    pub transcript: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Export {
    pub projects: Vec<Project>,
    /// Newest first.
    pub chats: Vec<Chat>,
    /// Chats that could not be read.
    pub unreadable: usize,
}

/// Whether `path` is an export: a zip file, or a folder with one in it.
pub fn is_export(path: &Path) -> bool {
    if path.is_file() {
        return has_zip_extension(path);
    }
    if looks_like_project(path) {
        return false;
    }
    let Ok(entries) = fs::read_dir(path) else {
        return false;
    };
    entries.flatten().any(|entry| {
        let name = entry.file_name().to_string_lossy().into_owned();
        let path = entry.path();
        kind_of(&name) == Some(Kind::Chats)
            || (has_zip_extension(&path)
                && File::open(&path)
                    .ok()
                    .and_then(|file| ZipArchive::new(file).ok())
                    .is_some_and(|zip| {
                        zip.file_names()
                            .flatten()
                            .any(|name| kind_of(&name).is_some())
                    }))
    })
}

impl Export {
    /// Reads every source as one export. Large exports come as several zips.
    pub fn read(sources: &[PathBuf]) -> io::Result<Self> {
        let mut reader = Reader::default();
        for source in sources {
            reader
                .source(source)
                .map_err(|e| io::Error::new(e.kind(), format!("{}: {e}", source.display())))?;
        }
        let export = reader.finish();
        if export.projects.is_empty() && export.chats.is_empty() {
            return Err(io::Error::other(if export.unreadable > 0 {
                "The chats in this export are in a form Waypack does not know."
            } else {
                "This is not a Claude or ChatGPT export: it has no chats or projects."
            }));
        }
        Ok(export)
    }

    pub fn project_chats<'a>(&'a self, project: &'a Project) -> impl Iterator<Item = &'a Chat> {
        self.chats.iter().filter(|chat| {
            chat.service == project.service && chat.project.as_ref() == Some(&project.id)
        })
    }

    /// Finds a project by its name, part of its name, or its id.
    pub fn find_project(&self, wanted: &str) -> Result<&Project, String> {
        let wanted_lower = wanted.to_lowercase();
        let name = |p: &Project| p.name.as_deref().unwrap_or("").to_lowercase();
        let exact: Vec<_> = self
            .projects
            .iter()
            .filter(|p| p.id == wanted || name(p) == wanted_lower)
            .collect();
        let found = if exact.is_empty() {
            self.projects
                .iter()
                .filter(|p| name(p).contains(&wanted_lower))
                .collect()
        } else {
            exact
        };
        match found[..] {
            [project] => Ok(project),
            [] => Err(format!("The export has no project called \"{wanted}\".")),
            _ => Err(format!(
                "More than one project matches \"{wanted}\". Use the id that --list shows."
            )),
        }
    }

    /// Chats with all of these words in the title.
    pub fn find_chats(&self, words: &str) -> Vec<&Chat> {
        let words: Vec<_> = words.split_whitespace().map(str::to_lowercase).collect();
        self.chats
            .iter()
            .filter(|chat| {
                let title = chat.title.to_lowercase();
                !words.is_empty() && words.iter().all(|word| title.contains(word))
            })
            .collect()
    }
}

/// Adds a project and chats to `folder`. Nothing that is already there is
/// replaced, so several exports can be brought together in one folder.
pub fn write_folder(folder: &Path, project: Option<&Project>, chats: &[&Chat]) -> io::Result<()> {
    fs::create_dir_all(folder)?;
    if let Some(project) = project {
        let instructions = [&project.description, &project.instructions]
            .map(|text| text.trim())
            .into_iter()
            .filter(|text| !text.is_empty())
            .collect::<Vec<_>>()
            .join("\n\n");
        append_new(&folder.join(INSTRUCTION_FILES[0]), &instructions)?;
        append_new(&folder.join(NOTES_FILE), project.memory.trim())?;
        for (name, text) in &project.files {
            write_new(&folder.join("files"), name, text)?;
        }
    }
    for chat in chats {
        let title: String = chat.title.chars().take(60).collect();
        let name = format!("{} {}.md", chat.date, title.trim());
        write_new(&folder.join("chats"), name.trim(), &chat.transcript)?;
    }
    Ok(())
}

/// A folder in `parent` that does not exist yet.
pub fn unused_folder(parent: &Path, name: &str) -> PathBuf {
    let short: String = name.chars().take(60).collect();
    let name = safe_name(&short);
    let mut folder = parent.join(&name);
    let mut n = 2;
    while folder.exists() {
        folder = parent.join(format!("{name} ({n})"));
        n += 1;
    }
    folder
}

fn append_new(path: &Path, text: &str) -> io::Result<()> {
    let old = match fs::read_to_string(path) {
        Ok(old) => old,
        Err(e) if e.kind() == io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(e),
    };
    if text.is_empty() || old.contains(text) {
        return Ok(());
    }
    let gap = if old.trim().is_empty() { "" } else { "\n\n" };
    fs::write(path, format!("{}{gap}{text}\n", old.trim_end()))
}

fn write_new(folder: &Path, name: &str, text: &str) -> io::Result<()> {
    fs::create_dir_all(folder)?;
    let name = safe_name(name);
    let (stem, extension) = match name.rsplit_once('.') {
        Some((stem, extension)) => (stem, format!(".{extension}")),
        None => (name.as_str(), String::new()),
    };
    let mut path = folder.join(&name);
    let mut n = 2;
    while path.exists() {
        if fs::read(&path)? == text.as_bytes() {
            return Ok(());
        }
        path = folder.join(format!("{stem} ({n}){extension}"));
        n += 1;
    }
    fs::write(path, text)
}

/// Names in an export are free text. This makes one that works on Windows and
/// macOS, stays inside its folder, and is not hidden.
fn safe_name(name: &str) -> String {
    let name: String = name
        .chars()
        .map(|c| match c {
            '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '-',
            c if c.is_control() => '-',
            c => c,
        })
        .collect();
    let name = name.trim().trim_end_matches(['.', ' ']);
    let stem = name
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end()
        .to_lowercase();
    let reserved = ["con", "prn", "aux", "nul"].contains(&stem.as_str())
        || (stem.len() == 4
            && (stem.starts_with("com") || stem.starts_with("lpt"))
            && stem.ends_with(|c: char| c.is_ascii_digit()));
    if name.is_empty() || name.starts_with('.') || reserved {
        format!("_{name}")
    } else {
        name.to_owned()
    }
}

// ---- finding the parts of an export ----

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Chats,
    Projects,
    Memories,
}

/// What a file in an export holds, going by its path. All of these occur:
/// `projects.json`, `conversations-003.json`, `projects/<id>.json`.
fn kind_of(path: &str) -> Option<Kind> {
    let path = path.strip_suffix(".json")?;
    let mut parts = path.rsplit(['/', '\\']);
    let file = parts.next().unwrap_or("");
    let kind = |name: &str| match name {
        "conversations" => Some(Kind::Chats),
        "projects" => Some(Kind::Projects),
        "memories" => Some(Kind::Memories),
        _ => None,
    };
    let base = match file.rsplit_once('-') {
        Some((base, number)) if number.bytes().all(|b| b.is_ascii_digit()) => base,
        _ => file,
    };
    kind(base).or_else(|| kind(parts.next()?))
}

fn has_zip_extension(path: &Path) -> bool {
    path.extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("zip"))
}

#[derive(Default)]
struct Reader {
    projects: Vec<Project>,
    chats: Vec<Chat>,
    memories: HashMap<String, String>,
    unreadable: usize,
}

impl Reader {
    fn source(&mut self, source: &Path) -> io::Result<()> {
        if source.is_file() {
            return self.zip(File::open(source)?, true);
        }
        let mut entries: Vec<_> = fs::read_dir(source)?.collect::<Result<_, _>>()?;
        entries.sort_by_key(|entry| entry.file_name());
        for entry in entries {
            let (path, name) = (entry.path(), entry.file_name());
            let name = name.to_string_lossy();
            if entry.file_type()?.is_dir() {
                if ["conversations", "projects", "memories"].contains(&name.as_ref()) {
                    for file in fs::read_dir(&path)? {
                        let file = file?;
                        let full = format!("{name}/{}", file.file_name().to_string_lossy());
                        if let Some(kind) = kind_of(&full) {
                            self.json(kind, &fs::read(file.path())?)?;
                        }
                    }
                }
            } else if let Some(kind) = kind_of(&name) {
                self.json(kind, &fs::read(path)?)?;
            } else if has_zip_extension(&path) {
                // Other zips may sit in the same folder, such as Downloads.
                let _ = self.zip(File::open(path)?, true);
            }
        }
        Ok(())
    }

    fn zip(&mut self, file: impl Read + Seek, look_inside: bool) -> io::Result<()> {
        let mut zip = ZipArchive::new(file).map_err(io::Error::other)?;
        let names: Vec<String> = zip
            .file_names()
            .flatten()
            .map(|name| name.into_owned())
            .collect();
        let mut found = false;
        for name in &names {
            if let Some(kind) = kind_of(name) {
                found = true;
                let mut bytes = Vec::new();
                zip.by_name(name)?.read_to_end(&mut bytes)?;
                self.json(kind, &bytes)?;
            }
        }
        // OpenAI's privacy portal puts the export in zips inside a zip.
        if !found && look_inside {
            for name in names.iter().filter(|n| has_zip_extension(Path::new(n))) {
                let mut bytes = Vec::new();
                zip.by_name(name)?.read_to_end(&mut bytes)?;
                self.zip(io::Cursor::new(bytes), false)?;
            }
        }
        Ok(())
    }

    fn json(&mut self, kind: Kind, bytes: &[u8]) -> io::Result<()> {
        // Either a list, or one item in a file of its own.
        let text = std::str::from_utf8(bytes).map_err(io::Error::other)?;
        let text = text.trim_start_matches('\u{feff}').trim();
        let items: Vec<&RawValue> = if text.starts_with('[') {
            serde_json::from_str(text)?
        } else {
            vec![serde_json::from_str(text)?]
        };
        for item in items {
            match kind {
                Kind::Chats => self.chat(item.get()),
                Kind::Projects => self.project(item.get()),
                Kind::Memories => self.memory(item.get()),
            }
        }
        Ok(())
    }

    fn chat(&mut self, json: &str) {
        let Ok(raw) = serde_json::from_str::<RawChat>(json) else {
            self.unreadable += 1;
            return;
        };
        // Exports contain empty entries, and chats without any text.
        let Some(chat) = raw.into_chat() else { return };
        if !self.chats.iter().any(|c| c.id == chat.id) {
            self.chats.push(chat);
        }
    }

    fn project(&mut self, json: &str) {
        let Ok(raw) = serde_json::from_str::<RawProject>(json) else {
            return;
        };
        let Some(id) = raw.uuid else { return };
        if self.projects.iter().any(|p| p.id == id) {
            return;
        }
        let mut project = Project {
            service: Service::Claude,
            id,
            name: raw.name.filter(|name| !name.trim().is_empty()),
            description: raw.description.unwrap_or_default(),
            instructions: raw.prompt_template.unwrap_or_default(),
            memory: String::new(),
            files: Vec::new(),
            missing_files: Vec::new(),
        };
        for file in raw.docs.unwrap_or_default() {
            let name = file.filename.unwrap_or_else(|| "file.txt".to_owned());
            match file.content.filter(|text| !text.trim().is_empty()) {
                Some(text) => project.files.push((name, text)),
                None => project.missing_files.push(name),
            }
        }
        self.projects.push(project);
    }

    fn memory(&mut self, json: &str) {
        let value: Value = serde_json::from_str(json).unwrap_or_default();
        for (id, memory) in value["project_memories"].as_object().into_iter().flatten() {
            if let Some(text) = memory.as_str() {
                self.memories.insert(id.clone(), text.to_owned());
            }
        }
    }

    fn finish(mut self) -> Export {
        for project in &mut self.projects {
            project.memory = self.memories.remove(&project.id).unwrap_or_default();
        }
        self.chats.sort_by(|a, b| b.date.cmp(&a.date));
        // ChatGPT only marks its chats with a project id, so build from those.
        for chat in &self.chats {
            if let (Service::ChatGpt, Some(id)) = (chat.service, &chat.project)
                && !self.projects.iter().any(|p| p.id == *id)
            {
                self.projects.push(Project {
                    service: Service::ChatGpt,
                    id: id.clone(),
                    name: None,
                    description: String::new(),
                    instructions: String::new(),
                    memory: String::new(),
                    files: Vec::new(),
                    missing_files: Vec::new(),
                });
            }
        }
        Export {
            projects: self.projects,
            chats: self.chats,
            unreadable: self.unreadable,
        }
    }
}

// ---- the JSON itself ----

#[derive(Deserialize)]
struct RawProject {
    uuid: Option<String>,
    name: Option<String>,
    description: Option<String>,
    prompt_template: Option<String>,
    docs: Option<Vec<RawFile>>,
}

#[derive(Deserialize)]
struct RawFile {
    filename: Option<String>,
    content: Option<String>,
}

/// A chat from either service.
#[derive(Deserialize)]
struct RawChat {
    // Claude
    uuid: Option<String>,
    name: Option<String>,
    created_at: Option<Value>,
    project_uuid: Option<String>,
    chat_messages: Option<Vec<ClaudeMessage>>,
    // ChatGPT
    id: Option<String>,
    conversation_id: Option<String>,
    title: Option<String>,
    create_time: Option<Value>,
    gizmo_id: Option<String>,
    conversation_template_id: Option<String>,
    current_node: Option<String>,
    mapping: Option<HashMap<String, Node>>,
}

#[derive(Deserialize)]
struct ClaudeMessage {
    uuid: Option<String>,
    parent_message_uuid: Option<String>,
    sender: Option<String>,
    text: Option<String>,
    content: Option<Value>,
    created_at: Option<String>,
    attachments: Option<Vec<ClaudeAttachment>>,
    files: Option<Vec<ClaudeAttachment>>,
}

#[derive(Deserialize)]
struct ClaudeAttachment {
    file_name: Option<String>,
    extracted_content: Option<String>,
}

#[derive(Deserialize)]
struct Node {
    parent: Option<String>,
    message: Option<Value>,
}

impl RawChat {
    fn into_chat(self) -> Option<Chat> {
        let (service, id, title, date, project, body) = if let Some(messages) = &self.chat_messages
        {
            (
                Service::Claude,
                self.uuid?,
                self.name,
                self.created_at,
                self.project_uuid,
                claude_body(messages),
            )
        } else {
            let body = chatgpt_body(self.mapping.as_ref()?, self.current_node.as_deref());
            (
                Service::ChatGpt,
                self.conversation_id.or(self.id)?,
                self.title,
                self.create_time,
                // Other ids belong to custom GPTs.
                [self.gizmo_id, self.conversation_template_id]
                    .into_iter()
                    .flatten()
                    .find(|id| id.starts_with("g-p-")),
                body,
            )
        };
        if body.is_empty() {
            return None;
        }
        let title = title
            .filter(|title| !title.trim().is_empty())
            .unwrap_or_else(|| "Untitled chat".to_owned());
        let date = date.map(|date| to_date(&date)).unwrap_or_default();
        let mut transcript = format!("# {title}\n\nA chat with {}", service.name());
        if !date.is_empty() {
            let _ = write!(transcript, " from {date}");
        }
        let _ = write!(transcript, ".\n{body}");
        Some(Chat {
            service,
            id,
            title,
            date,
            project,
            transcript,
        })
    }
}

/// Accepts seconds, milliseconds, and text such as `2026-12-01T10:00:00Z`.
fn to_date(value: &Value) -> String {
    if let Some(text) = value.as_str() {
        return text.get(..10).unwrap_or("").to_owned();
    }
    let seconds = value.as_f64().unwrap_or(0.0);
    let seconds = if seconds > 1e11 {
        seconds / 1000.0
    } else {
        seconds
    };
    if seconds <= 0.0 {
        return String::new();
    }
    OffsetDateTime::from_unix_timestamp(seconds as i64)
        .map(|time| time.date().to_string())
        .unwrap_or_default()
}

fn add_turn(out: &mut String, from_user: bool, text: &str) {
    let who = if from_user { "User" } else { "Assistant" };
    let _ = write!(out, "\n**{who}:**\n\n{}\n", text.trim());
}

fn add_document(out: &mut String, label: &str, text: &str) {
    let fence = fence_for(text);
    let _ = write!(out, "\n{label}:\n\n{fence}\n{}\n{fence}\n", text.trim_end());
}

/// Editing a message or asking again starts a new branch, and exports hold all
/// of them. This follows the parents from the newest message, which gives the
/// conversation as it was last read.
fn claude_branch(messages: &[ClaudeMessage]) -> Vec<&ClaudeMessage> {
    let by_id: HashMap<&str, &ClaudeMessage> = messages
        .iter()
        .filter_map(|m| Some((m.uuid.as_deref()?, m)))
        .collect();
    let parent = |m: &ClaudeMessage| by_id.get(m.parent_message_uuid.as_deref()?).copied();
    if !messages.iter().any(|m| parent(m).is_some()) {
        return messages.iter().collect();
    }
    let mut branch = Vec::new();
    let mut seen = HashSet::new();
    let mut next = messages.iter().max_by_key(|m| m.created_at.as_deref());
    while let Some(message) = next.filter(|m| seen.insert(m.uuid.as_deref())) {
        branch.push(message);
        next = parent(message);
    }
    branch.reverse();
    branch
}

fn claude_body(messages: &[ClaudeMessage]) -> String {
    let mut out = String::new();
    let mut documents = Documents::default();
    for message in claude_branch(messages) {
        let blocks = message.content.as_ref().and_then(Value::as_array);
        let mut text = String::new();
        for block in blocks.into_iter().flatten() {
            match block["type"].as_str() {
                Some("text") => {
                    let _ = writeln!(text, "{}\n", block["text"].as_str().unwrap_or(""));
                }
                Some("tool_use") if block["name"] == "artifacts" => {
                    documents.claude(&block["input"]);
                }
                // Thinking and tool traffic is not part of the conversation.
                _ => {}
            }
        }
        if text.trim().is_empty() {
            text = message.text.clone().unwrap_or_default();
        }
        for attachment in message.attachments.iter().flatten() {
            let name = attachment.file_name.as_deref().filter(|n| !n.is_empty());
            let name = name.unwrap_or("pasted text");
            match &attachment.extracted_content {
                Some(content) if !content.trim().is_empty() => {
                    add_document(&mut text, &format!("Attached {name}"), content);
                }
                _ => add_missing(&mut text, name),
            }
        }
        for file in message.files.iter().flatten() {
            add_missing(&mut text, file.file_name.as_deref().unwrap_or("a file"));
        }
        if !text.trim().is_empty() {
            add_turn(&mut out, message.sender.as_deref() == Some("human"), &text);
        }
    }
    documents.write(&mut out);
    out
}

fn add_missing(text: &mut String, name: &str) {
    let _ = write!(text, "\n[Attached {name}, which is not included here]\n");
}

fn chatgpt_body(nodes: &HashMap<String, Node>, current: Option<&str>) -> String {
    let time = |id: &str| {
        let message = nodes.get(id).and_then(|node| node.message.as_ref());
        message
            .and_then(|m| m["create_time"].as_f64())
            .unwrap_or(0.0)
    };
    // The open message can be missing. Then the newest one is the best guess.
    let mut next = current.filter(|id| nodes.contains_key(*id)).or_else(|| {
        let ids = nodes.keys().map(String::as_str);
        ids.max_by(|a, b| time(a).total_cmp(&time(b)).then(a.cmp(b)))
    });
    let mut branch = Vec::new();
    let mut seen = HashSet::new();
    while let Some(id) = next.filter(|id| seen.insert(*id)) {
        let Some(node) = nodes.get(id) else { break };
        branch.extend(&node.message);
        next = node.parent.as_deref();
    }

    let mut out = String::new();
    let mut documents = Documents::default();
    for message in branch.into_iter().rev() {
        let metadata = &message["metadata"];
        let from_user = match message["author"]["role"].as_str() {
            Some("user") => true,
            Some("assistant") => false,
            _ => continue,
        };
        let content = &message["content"];
        let kind = content["content_type"].as_str().unwrap_or("text");
        let recipient = message["recipient"].as_str().unwrap_or("all");
        if recipient == "canmore.create_textdoc" {
            documents.chatgpt(content);
        }
        if recipient != "all"
            || message["channel"] == "commentary"
            || metadata["is_visually_hidden_from_conversation"] == true
            || metadata["is_thinking_preamble_message"] == true
            || !["text", "multimodal_text"].contains(&kind)
        {
            continue;
        }
        let mut text = String::new();
        for part in content["parts"].as_array().into_iter().flatten() {
            let part = part.as_str().or_else(|| part["text"].as_str());
            if let Some(part) = part {
                let _ = writeln!(text, "{}", without_citations(part));
            }
        }
        for file in metadata["attachments"].as_array().into_iter().flatten() {
            add_missing(&mut text, file["name"].as_str().unwrap_or("a file"));
        }
        if !text.trim().is_empty() {
            add_turn(&mut out, from_user, &text);
        }
    }
    documents.write(&mut out);
    out
}

/// ChatGPT marks sources with private characters around codes such as
/// `cite…turn0search3`. Outside ChatGPT they mean nothing. A marked name, such
/// as `entity…["city","Oslo"]`, is part of the sentence, so its text stays.
fn without_citations(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some((before, marked)) = rest.split_once('\u{e200}') {
        out.push_str(before);
        let Some((code, after)) = marked.split_once('\u{e201}') else {
            rest = marked;
            break;
        };
        if let Some(("entity", names)) = code.split_once('\u{e202}')
            && let Ok(names) = serde_json::from_str::<Value>(names)
        {
            out.push_str(names[1].as_str().unwrap_or(""));
        }
        rest = after;
    }
    out.push_str(rest);
    out.retain(|c| !('\u{e200}'..='\u{e204}').contains(&c));
    out
}

/// Documents a model wrote next to the chat, in their last known version.
#[derive(Default)]
struct Documents {
    /// Id, title, text.
    all: Vec<(String, String, String)>,
}

impl Documents {
    fn claude(&mut self, input: &Value) {
        let id = input["id"].as_str().unwrap_or("");
        let known = self.all.iter_mut().find(|(known, ..)| known == id);
        if input["command"] == "update" {
            if let (Some((_, _, text)), Some(old), Some(new)) =
                (known, input["old_str"].as_str(), input["new_str"].as_str())
            {
                *text = text.replacen(old, new, 1);
            }
        } else if let Some(content) = input["content"].as_str() {
            let title = input["title"].as_str();
            match known {
                Some((_, known_title, text)) => {
                    content.clone_into(text);
                    if let Some(title) = title {
                        title.clone_into(known_title);
                    }
                }
                None => self.all.push((
                    id.to_owned(),
                    title.unwrap_or("Untitled").to_owned(),
                    content.to_owned(),
                )),
            }
        }
    }

    /// Later edits to a ChatGPT canvas are patterns in an undocumented dialect,
    /// so only the first version can be trusted.
    fn chatgpt(&mut self, content: &Value) {
        let code = content["text"]
            .as_str()
            .or_else(|| content["parts"][0].as_str())
            .unwrap_or("");
        let document: Value = serde_json::from_str(code).unwrap_or_default();
        if let Some(text) = document["content"].as_str() {
            let name = document["name"].as_str().unwrap_or("Untitled");
            self.all.push((
                String::new(),
                format!("{name} (first version)"),
                text.to_owned(),
            ));
        }
    }

    fn write(&self, out: &mut String) {
        if !self.all.is_empty() {
            out.push_str("\n## Documents from this chat\n");
        }
        for (_, title, text) in &self.all {
            add_document(out, title, text);
        }
    }
}

//! The project folder: the portable format everything else is built on.
//!
//! ```text
//! project.toml        name, description, format version, files left out of the prompt
//! instructions.md     standing instructions
//! notes.md            lasting facts and decisions
//! files/              reference files
//! chats/<id>.json     provider-neutral chat history
//! ```

use std::collections::BTreeSet;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

/// Version of the folder layout written by this build.
pub const FORMAT_VERSION: u32 = 1;
/// Text files above this size stay in the project but are not sent.
pub const MAX_TEXT_FILE_BYTES: u64 = 2 * 1024 * 1024;

pub const META_FILE: &str = "project.toml";
pub const INSTRUCTIONS_FILE: &str = "instructions.md";
pub const NOTES_FILE: &str = "notes.md";
pub const FILES_DIR: &str = "files";
pub const CHATS_DIR: &str = "chats";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Meta {
    pub format: u32,
    pub name: String,
    #[serde(default)]
    pub description: String,
    /// Files kept in the project but left out of the prompt.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub excluded_files: BTreeSet<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    User,
    Assistant,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Message {
    pub role: Role,
    pub content: String,
    /// RFC 3339, UTC.
    pub created: String,
    /// Which provider and model wrote an assistant message.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Why a reply is incomplete, if it is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notice: Option<String>,
}

impl Message {
    pub fn user(content: impl Into<String>) -> Self {
        Self {
            role: Role::User,
            content: content.into(),
            created: now(),
            provider: None,
            model: None,
            notice: None,
        }
    }

    pub fn assistant(content: impl Into<String>, provider: &str, model: &str) -> Self {
        Self {
            role: Role::Assistant,
            provider: Some(provider.to_owned()),
            model: Some(model.to_owned()),
            ..Self::user(content)
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Chat {
    /// File name without the extension. Taken from the file, not its contents.
    #[serde(skip)]
    pub id: String,
    pub title: String,
    pub created: String,
    #[serde(default)]
    pub messages: Vec<Message>,
}

impl Chat {
    /// Names an untitled chat after its first message.
    pub fn title_from(text: &str) -> String {
        const MAX: usize = 48;
        let line = text.lines().find(|l| !l.trim().is_empty()).unwrap_or("");
        let line = line.trim();
        if line.chars().count() > MAX {
            let short: String = line.chars().take(MAX).collect();
            format!("{}…", short.trim_end())
        } else {
            line.to_owned()
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum FileBody {
    Text(String),
    /// Kept in the project, never sent. Holds the reason.
    NotSent(&'static str),
}

#[derive(Clone, Debug, PartialEq)]
pub struct ProjectFile {
    /// Path below `files/`, always with forward slashes.
    pub name: String,
    pub size: u64,
    pub body: FileBody,
}

#[derive(Clone, Debug)]
pub struct Project {
    pub root: PathBuf,
    pub meta: Meta,
    pub instructions: String,
    pub notes: String,
    pub files: Vec<ProjectFile>,
    /// Newest first.
    pub chats: Vec<Chat>,
    /// Problems that did not stop the project from opening.
    pub warnings: Vec<String>,
}

impl Project {
    pub fn create(projects_dir: &Path, name: &str) -> io::Result<Self> {
        let name = name.trim();
        if name.is_empty() {
            return Err(io::Error::other("Give the project a name."));
        }
        fs::create_dir_all(projects_dir)?;
        let root = unused_dir(projects_dir, &folder_name(name));
        fs::create_dir(&root)?;
        fs::create_dir(root.join(FILES_DIR))?;
        fs::create_dir(root.join(CHATS_DIR))?;
        let project = Self {
            root,
            meta: Meta {
                format: FORMAT_VERSION,
                name: name.to_owned(),
                description: String::new(),
                excluded_files: BTreeSet::new(),
            },
            instructions: String::new(),
            notes: String::new(),
            files: Vec::new(),
            chats: Vec::new(),
            warnings: Vec::new(),
        };
        project.save_context()?;
        Ok(project)
    }

    pub fn open(root: &Path) -> io::Result<Self> {
        let meta = read_meta(root)?;
        let mut project = Self {
            root: root.to_owned(),
            meta,
            instructions: read_or_empty(&root.join(INSTRUCTIONS_FILE))?,
            notes: read_or_empty(&root.join(NOTES_FILE))?,
            files: Vec::new(),
            chats: Vec::new(),
            warnings: Vec::new(),
        };
        project.refresh_files()?;
        project.load_chats()?;
        Ok(project)
    }

    /// Saves everything except chats and files, which are saved as they change.
    pub fn save_context(&self) -> io::Result<()> {
        let meta = toml::to_string_pretty(&self.meta).map_err(io::Error::other)?;
        write_atomic(&self.root.join(META_FILE), meta.as_bytes())?;
        write_atomic(
            &self.root.join(INSTRUCTIONS_FILE),
            self.instructions.as_bytes(),
        )?;
        write_atomic(&self.root.join(NOTES_FILE), self.notes.as_bytes())
    }

    /// Reads `files/` again, for example after files were changed elsewhere.
    pub fn refresh_files(&mut self) -> io::Result<()> {
        let mut files = Vec::new();
        for (name, path) in list_files(&self.root.join(FILES_DIR))? {
            let size = fs::metadata(&path)?.len();
            files.push(ProjectFile {
                body: read_body(&path, size)?,
                name,
                size,
            });
        }
        self.files = files;
        Ok(())
    }

    /// Copies a file into the project and returns the name it was given.
    pub fn add_file(&mut self, source: &Path) -> io::Result<String> {
        if !fs::metadata(source)?.is_file() {
            return Err(io::Error::other(format!(
                "{} is not a file.",
                source.display()
            )));
        }
        let original = source.file_name().unwrap_or_default().to_string_lossy();
        let dir = self.root.join(FILES_DIR);
        fs::create_dir_all(&dir)?;
        let name = unused_file_name(&dir, &portable_name(&original));
        fs::copy(source, dir.join(&name))?;
        self.refresh_files()?;
        Ok(name)
    }

    pub fn remove_file(&mut self, name: &str) -> io::Result<()> {
        if self.files.iter().any(|f| f.name == name) {
            fs::remove_file(self.root.join(FILES_DIR).join(name))?;
            self.meta.excluded_files.remove(name);
            self.save_context()?;
            self.refresh_files()?;
        }
        Ok(())
    }

    /// Text files that are part of the prompt.
    pub fn sent_files(&self) -> impl Iterator<Item = (&str, &str)> {
        self.files.iter().filter_map(|f| match &f.body {
            FileBody::Text(text) if !self.meta.excluded_files.contains(&f.name) => {
                Some((f.name.as_str(), text.as_str()))
            }
            _ => None,
        })
    }

    pub fn new_chat(&mut self) -> &Chat {
        let millis = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_millis());
        let mut id = millis.to_string();
        let mut n = 2;
        while self.chats.iter().any(|c| c.id == id) || self.chat_path(&id).exists() {
            id = format!("{millis}-{n}");
            n += 1;
        }
        self.chats.insert(
            0,
            Chat {
                id,
                title: "New chat".to_owned(),
                created: now(),
                messages: Vec::new(),
            },
        );
        &self.chats[0]
    }

    pub fn chat(&self, id: &str) -> Option<&Chat> {
        self.chats.iter().find(|c| c.id == id)
    }

    pub fn chat_mut(&mut self, id: &str) -> Option<&mut Chat> {
        self.chats.iter_mut().find(|c| c.id == id)
    }

    pub fn save_chat(&self, id: &str) -> io::Result<()> {
        let Some(chat) = self.chat(id) else {
            return Ok(());
        };
        fs::create_dir_all(self.root.join(CHATS_DIR))?;
        let json = serde_json::to_vec_pretty(chat)?;
        write_atomic(&self.chat_path(id), &json)
    }

    pub fn delete_chat(&mut self, id: &str) -> io::Result<()> {
        match fs::remove_file(self.chat_path(id)) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
        self.chats.retain(|c| c.id != id);
        Ok(())
    }

    fn chat_path(&self, id: &str) -> PathBuf {
        self.root.join(CHATS_DIR).join(format!("{id}.json"))
    }

    fn load_chats(&mut self) -> io::Result<()> {
        let entries = match fs::read_dir(self.root.join(CHATS_DIR)) {
            Ok(entries) => entries,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e),
        };
        for entry in entries {
            let entry = entry?;
            let path = entry.path();
            if !entry.file_type()?.is_file() || path.extension().is_none_or(|e| e != "json") {
                continue;
            }
            let id = path.file_stem().unwrap_or_default().to_string_lossy();
            let parsed = fs::read(&path)
                .and_then(|bytes| serde_json::from_slice::<Chat>(&bytes).map_err(io::Error::from));
            match parsed {
                Ok(chat) => self.chats.push(Chat {
                    id: id.into_owned(),
                    ..chat
                }),
                Err(e) => self
                    .warnings
                    .push(format!("Skipped the chat file {id}.json: {e}")),
            }
        }
        self.chats
            .sort_by(|a, b| (&b.created, &b.id).cmp(&(&a.created, &a.id)));
        Ok(())
    }
}

/// Every project folder directly inside `projects_dir`, as (name, path).
pub fn list_projects(projects_dir: &Path) -> Vec<(String, PathBuf)> {
    let mut found: Vec<_> = fs::read_dir(projects_dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            // Dot folders are imports that have not finished.
            if entry.file_name().to_string_lossy().starts_with('.') {
                return None;
            }
            read_meta(&path).ok().map(|meta| (meta.name, path))
        })
        .collect();
    found.sort_by_key(|(name, path)| (name.to_lowercase(), path.clone()));
    found
}

pub fn read_meta(root: &Path) -> io::Result<Meta> {
    let path = root.join(META_FILE);
    let text = fs::read_to_string(&path)
        .map_err(|e| io::Error::new(e.kind(), format!("Could not read {}: {e}", path.display())))?;
    let meta: Meta = toml::from_str(&text)
        .map_err(|e| io::Error::other(format!("{META_FILE} is not valid: {e}")))?;
    if meta.format > FORMAT_VERSION {
        return Err(io::Error::other(format!(
            "This project uses format {}, but this version of Waypack only reads up to {FORMAT_VERSION}. Update Waypack to open it.",
            meta.format
        )));
    }
    Ok(meta)
}

/// Regular files below `dir` as (forward-slash name, path), sorted by name.
/// Links are skipped so a project can never pull in files from outside it.
pub fn list_files(dir: &Path) -> io::Result<Vec<(String, PathBuf)>> {
    fn walk(dir: &Path, prefix: &str, out: &mut Vec<(String, PathBuf)>) -> io::Result<()> {
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let name = format!("{prefix}{}", entry.file_name().to_string_lossy());
            let kind = entry.file_type()?;
            if kind.is_dir() {
                walk(&entry.path(), &format!("{name}/"), out)?;
            } else if kind.is_file() {
                out.push((name, entry.path()));
            }
        }
        Ok(())
    }
    let mut out = Vec::new();
    if dir.is_dir() {
        walk(dir, "", &mut out)?;
    }
    out.sort();
    Ok(out)
}

/// Whether one path component is safe to create on Windows, macOS and Linux.
pub fn is_portable_name(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or("").trim_end();
    let numbered = |prefix: &str| {
        stem.len() == prefix.len() + 1
            && stem.is_char_boundary(prefix.len())
            && stem[..prefix.len()].eq_ignore_ascii_case(prefix)
            && stem.as_bytes()[prefix.len()].is_ascii_digit()
    };
    let reserved = ["con", "prn", "aux", "nul"]
        .iter()
        .any(|r| stem.eq_ignore_ascii_case(r))
        || numbered("com")
        || numbered("lpt");
    !name.is_empty()
        && !reserved
        && !name.ends_with(['.', ' '])
        && !name
            .chars()
            .any(|c| c.is_control() || r#"\/:*?"<>|"#.contains(c))
}

/// Turns any text into a name that [`is_portable_name`] accepts.
pub fn portable_name(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| {
            if c.is_control() || r#"\/:*?"<>|"#.contains(c) {
                '-'
            } else {
                c
            }
        })
        .collect();
    let cleaned = cleaned.trim().trim_end_matches(['.', ' ']);
    if is_portable_name(cleaned) {
        cleaned.to_owned()
    } else {
        format!("_{cleaned}")
    }
}

fn folder_name(name: &str) -> String {
    let short: String = name.chars().take(60).collect();
    let safe = portable_name(&short);
    // A leading dot would hide the project from the list.
    safe.trim_start_matches('.').to_owned()
        + if safe.trim_matches('.').is_empty() {
            "_"
        } else {
            ""
        }
}

/// A path in `parent` that does not exist yet, based on `name`.
pub fn unused_dir(parent: &Path, name: &str) -> PathBuf {
    let name = folder_name(name);
    let mut path = parent.join(&name);
    let mut n = 2;
    while path.exists() {
        path = parent.join(format!("{name} ({n})"));
        n += 1;
    }
    path
}

fn unused_file_name(dir: &Path, name: &str) -> String {
    let path = Path::new(name);
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    let ext = path
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy()))
        .unwrap_or_default();
    let mut candidate = name.to_owned();
    let mut n = 2;
    while dir.join(&candidate).exists() {
        candidate = format!("{stem} ({n}){ext}");
        n += 1;
    }
    candidate
}

fn read_body(path: &Path, size: u64) -> io::Result<FileBody> {
    if size > MAX_TEXT_FILE_BYTES {
        return Ok(FileBody::NotSent("over 2 MB"));
    }
    let bytes = fs::read(path)?;
    let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&bytes);
    Ok(match std::str::from_utf8(bytes) {
        Ok(text) if !text.contains('\0') => FileBody::Text(text.to_owned()),
        _ => FileBody::NotSent("not a text file"),
    })
}

fn read_or_empty(path: &Path) -> io::Result<String> {
    match fs::read_to_string(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(String::new()),
        other => other,
    }
}

/// Writes next to the target and renames, so a crash never leaves half a file.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    let mut file = fs::File::create(&tmp)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    drop(file);
    fs::rename(&tmp, path)
}

pub fn now() -> String {
    OffsetDateTime::now_utc()
        .format(&Rfc3339)
        .unwrap_or_default()
}

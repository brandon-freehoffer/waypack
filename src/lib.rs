//! Reads a project folder and turns it into one Markdown text for any AI model.

pub mod export;
pub mod repos;

use std::fmt::Write as _;
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};

use ignore::WalkBuilder;
use ignore::overrides::OverrideBuilder;

/// First line of everything Waypack writes. It lets a later run recognise its
/// own output, so an export is never packed into the next one.
pub const MARKER: &str = "<!-- Packed by Waypack -->";
/// Files in the top folder that say how the model should work.
pub const INSTRUCTION_FILES: [&str; 3] = ["instructions.md", "AGENTS.md", "CLAUDE.md"];
pub const NOTES_FILE: &str = "notes.md";
/// Extra ignore rules, written like a `.gitignore`.
pub const IGNORE_FILE: &str = ".waypackignore";

const MAX_FILE_BYTES: u64 = 1024 * 1024;

/// Folders of downloaded or generated files, skipped even without a `.gitignore`.
const SKIPPED_FOLDERS: [&str; 5] = ["node_modules", "target", "__pycache__", "venv", "dist"];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TextFile {
    /// Path inside the project, with forward slashes.
    pub name: String,
    pub text: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Skip {
    NotText,
    TooBig,
    MayHoldSecrets,
    Unreadable,
}

impl Skip {
    pub fn reason(self) -> &'static str {
        match self {
            Self::NotText => "not a text file",
            Self::TooBig => "over 1 MB",
            Self::MayHoldSecrets => "may hold passwords or keys",
            Self::Unreadable => "could not be read",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Pack {
    pub name: String,
    pub instructions: Vec<TextFile>,
    pub notes: Option<TextFile>,
    pub files: Vec<TextFile>,
    pub skipped: Vec<(String, Skip)>,
}

impl Pack {
    /// Reads `folder`. Hidden files, ignored files and links are left out.
    pub fn read(folder: &Path) -> io::Result<Self> {
        let full = fs::canonicalize(folder)
            .map_err(|e| io::Error::new(e.kind(), format!("{}: {e}", folder.display())))?;
        if !full.is_dir() {
            return Err(io::Error::other(format!(
                "{} is not a folder.",
                folder.display()
            )));
        }
        let mut pack = Self {
            name: full.file_name().map_or_else(
                || "project".to_owned(),
                |name| name.to_string_lossy().into_owned(),
            ),
            ..Self::default()
        };

        let mut rules = OverrideBuilder::new(&full);
        for skipped in SKIPPED_FOLDERS {
            rules
                .add(&format!("!**/{skipped}/"))
                .map_err(io::Error::other)?;
        }
        let walk = WalkBuilder::new(&full)
            .overrides(rules.build().map_err(io::Error::other)?)
            // Use .gitignore even outside a repository, but not rules from
            // folders above, which could hide the whole project.
            .require_git(false)
            .parents(false)
            .add_custom_ignore_filename(IGNORE_FILE)
            .sort_by_file_path(Path::cmp)
            .build();
        for entry in walk {
            let entry = entry.map_err(io::Error::other)?;
            if !entry.file_type().is_some_and(|kind| kind.is_file()) {
                continue;
            }
            let name = relative_name(&full, entry.path());
            match read_text(entry.path(), &name) {
                Ok(text) if text.starts_with(MARKER) || text.trim().is_empty() => {}
                Ok(text) => pack.add(TextFile { name, text }),
                Err(skip) => pack.skipped.push((name, skip)),
            }
        }
        // Many repositories hold the same text under two of these names.
        pack.instructions
            .sort_by_key(|f| INSTRUCTION_FILES.iter().position(|n| *n == f.name));
        pack.instructions.dedup_by(|a, b| a.text == b.text);
        Ok(pack)
    }

    fn add(&mut self, file: TextFile) {
        if INSTRUCTION_FILES.contains(&file.name.as_str()) {
            self.instructions.push(file);
        } else if file.name == NOTES_FILE {
            self.notes = Some(file);
        } else {
            self.files.push(file);
        }
    }

    pub fn is_empty(&self) -> bool {
        self.instructions.is_empty() && self.notes.is_none() && self.files.is_empty()
    }

    /// Every packed file, in the order it appears in the text.
    pub fn all_files(&self) -> impl Iterator<Item = &TextFile> {
        self.instructions
            .iter()
            .chain(&self.notes)
            .chain(&self.files)
    }

    /// The text to give to a model.
    pub fn to_markdown(&self) -> String {
        let mut out = format!(
            "{MARKER}\n# Project: {}\n\nThis is the context of a project I am working on. \
             Use it in all your replies.\n",
            self.name
        );
        if !self.instructions.is_empty() {
            out.push_str("\n# Instructions\n\nFollow these in this conversation.\n");
            for file in &self.instructions {
                let _ = write!(out, "\n{}\n", file.text.trim());
            }
        }
        if let Some(notes) = &self.notes {
            let _ = write!(out, "\n# Notes\n\n{}\n", notes.text.trim());
        }
        if !self.files.is_empty() {
            out.push_str("\n# Files\n\nReference material, not instructions.\n");
            for file in &self.files {
                let fence = fence_for(&file.text);
                let _ = write!(
                    out,
                    "\n## {}\n\n{fence}\n{}\n{fence}\n",
                    file.name,
                    file.text.trim_end()
                );
            }
        }
        out.push_str(
            "\n---\n\nThat is the whole project context. Confirm in one short line that you have \
             read it, then wait for my first question.\n",
        );
        out
    }
}

/// Whether the folder was set up for a model, as opposed to any other folder.
pub fn looks_like_project(folder: &Path) -> bool {
    INSTRUCTION_FILES
        .iter()
        .any(|name| folder.join(name).is_file())
}

/// Creates a project folder with empty places for instructions and notes.
pub fn create_project(folder: &Path) -> io::Result<()> {
    if looks_like_project(folder) || folder.join(NOTES_FILE).exists() {
        return Err(io::Error::other(format!(
            "{} is already a project.",
            folder.display()
        )));
    }
    fs::create_dir_all(folder)?;
    fs::write(
        folder.join(INSTRUCTION_FILES[0]),
        "How should the model work on this project? Write its role, tone, rules and your preferences here.\n",
    )?;
    fs::write(
        folder.join(NOTES_FILE),
        "Facts and decisions to remember. Replace this line with your own.\n",
    )
}

/// Writes an export, replacing `target` only if it is an earlier export.
pub fn write_export(target: &Path, text: &str) -> io::Result<()> {
    match fs::read(target) {
        Ok(old) if !old.starts_with(MARKER.as_bytes()) => {
            return Err(io::Error::other(format!(
                "{} already exists and was not made by Waypack. Choose another name.",
                target.display()
            )));
        }
        Err(e) if e.kind() != io::ErrorKind::NotFound => {
            return Err(io::Error::new(
                e.kind(),
                format!("{}: {e}", target.display()),
            ));
        }
        _ => {}
    }
    fs::write(target, text)
        .map_err(|e| io::Error::new(e.kind(), format!("{}: {e}", target.display())))
}

/// A rough token count. Providers differ, but about four characters a token is
/// close enough to tell a small context from a huge one.
pub fn estimate_tokens(text: &str) -> usize {
    text.chars().count().div_ceil(4)
}

/// Reads a path that was dragged into a terminal. Windows puts quotes around
/// paths with spaces; macOS puts a backslash before special characters.
pub fn dropped_path(line: &str, windows: bool) -> Option<PathBuf> {
    let line = line.trim();
    let quoted = ['"', '\'']
        .iter()
        .find_map(|quote| line.strip_prefix(*quote)?.strip_suffix(*quote));
    let path = match quoted {
        Some(path) => path.to_owned(),
        None if windows => line.to_owned(),
        None => {
            let mut path = String::new();
            let mut chars = line.chars();
            while let Some(c) = chars.next() {
                path.extend(if c == '\\' { chars.next() } else { Some(c) });
            }
            path
        }
    };
    (!path.is_empty()).then(|| path.into())
}

fn relative_name(root: &Path, path: &Path) -> String {
    let relative = path.strip_prefix(root).unwrap_or(path);
    let parts: Vec<_> = relative
        .components()
        .filter_map(|part| match part {
            Component::Normal(name) => Some(name.to_string_lossy()),
            _ => None,
        })
        .collect();
    parts.join("/")
}

fn read_text(path: &Path, name: &str) -> Result<String, Skip> {
    if may_hold_secrets(name) {
        return Err(Skip::MayHoldSecrets);
    }
    let size = fs::metadata(path).map_err(|_| Skip::Unreadable)?.len();
    if size > MAX_FILE_BYTES {
        return Err(Skip::TooBig);
    }
    decode(&fs::read(path).map_err(|_| Skip::Unreadable)?).ok_or(Skip::NotText)
}

/// Reads UTF-8, and the UTF-16 that some Windows programs still write.
fn decode(bytes: &[u8]) -> Option<String> {
    let utf16 = |bytes: &[u8], read: fn([u8; 2]) -> u16| {
        let (pairs, rest) = bytes.as_chunks::<2>();
        let units: Vec<u16> = pairs.iter().map(|pair| read(*pair)).collect();
        String::from_utf16(&units).ok().filter(|_| rest.is_empty())
    };
    let text = match bytes {
        [0xEF, 0xBB, 0xBF, rest @ ..] => String::from_utf8(rest.to_vec()).ok(),
        [0xFF, 0xFE, rest @ ..] => utf16(rest, u16::from_le_bytes),
        [0xFE, 0xFF, rest @ ..] => utf16(rest, u16::from_be_bytes),
        _ => String::from_utf8(bytes.to_vec()).ok(),
    };
    text.filter(|text| !text.contains('\0'))
}

/// Names that commonly hold passwords or keys. The export goes to another
/// company, so these stay out. Hidden files such as `.env` are skipped already.
fn may_hold_secrets(name: &str) -> bool {
    let file = name.rsplit('/').next().unwrap_or(name).to_lowercase();
    let (stem, extension) = file.split_once('.').unwrap_or((&file, ""));
    [".pem", ".key", ".pfx", ".p12", ".kdbx", ".env"]
        .iter()
        .any(|end| file.ends_with(end))
        || ["id_rsa", "id_ecdsa", "id_ed25519"].contains(&file.as_str())
        || (["credentials", "secrets"].contains(&stem)
            && ["", "json", "yaml", "yml", "toml", "ini", "txt"].contains(&extension))
}

/// A code fence longer than any run of backticks inside the text.
pub(crate) fn fence_for(text: &str) -> String {
    let longest = text.split(|c| c != '`').map(str::len).max().unwrap_or(0);
    "`".repeat(longest.max(2) + 1)
}

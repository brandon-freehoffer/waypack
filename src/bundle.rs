//! Export to and import from a single `.zip` file.

use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use zip::write::SimpleFileOptions;
use zip::{ZipArchive, ZipWriter};

use crate::project::{
    CHATS_DIR, FILES_DIR, INSTRUCTIONS_FILE, META_FILE, NOTES_FILE, Project, is_portable_name,
    list_files, read_meta, unused_dir,
};

const MAX_ENTRIES: usize = 20_000;
const MAX_TOTAL_BYTES: u64 = 1024 * 1024 * 1024;

/// Writes the project to `target`. Settings and API keys are not part of a
/// project folder, so they can never end up in the bundle.
pub fn export(project: &Project, target: &Path, include_chats: bool) -> io::Result<()> {
    let mut entries: Vec<(String, PathBuf)> = [META_FILE, INSTRUCTIONS_FILE, NOTES_FILE]
        .iter()
        .map(|name| (name.to_string(), project.root.join(name)))
        .filter(|(_, path)| path.is_file())
        .collect();
    let mut add_dir = |dir: &str| -> io::Result<()> {
        for (name, path) in list_files(&project.root.join(dir))? {
            entries.push((format!("{dir}/{name}"), path));
        }
        Ok(())
    };
    add_dir(FILES_DIR)?;
    if include_chats {
        add_dir(CHATS_DIR)?;
        entries.retain(|(name, _)| !name.starts_with("chats/") || name.ends_with(".json"));
    }
    if let Some((name, _)) = entries.iter().find(|(name, _)| !is_safe_path(name)) {
        return Err(io::Error::other(format!(
            "\"{name}\" has a name that does not work on every computer. Rename it and export again."
        )));
    }

    // Finish a temporary file first so a failed export never damages an older one.
    let mut tmp = target.as_os_str().to_owned();
    tmp.push(".part");
    let tmp = PathBuf::from(tmp);
    let result = write_zip(&tmp, &entries).and_then(|()| fs::rename(&tmp, target));
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

fn write_zip(target: &Path, entries: &[(String, PathBuf)]) -> io::Result<()> {
    let mut zip = ZipWriter::new(File::create(target)?);
    let options = SimpleFileOptions::default().large_file(true);
    for (name, path) in entries {
        zip.start_file(name.as_str(), options)?;
        io::copy(&mut File::open(path)?, &mut zip)?;
    }
    zip.finish()?.sync_all()
}

/// Unpacks a bundle into a new folder in `projects_dir` and returns its path.
///
/// Bundles may come from other people, so nothing in one is trusted: only the
/// paths of the project format are written, and never outside the new folder.
pub fn import(source: &Path, projects_dir: &Path) -> io::Result<PathBuf> {
    fs::create_dir_all(projects_dir)?;
    let staging = unused_staging_dir(projects_dir)?;
    let result = unpack(source, &staging).and_then(|()| {
        let meta = read_meta(&staging)?;
        let root = unused_dir(projects_dir, &meta.name);
        fs::rename(&staging, &root)?;
        Ok(root)
    });
    if result.is_err() {
        let _ = fs::remove_dir_all(&staging);
    }
    result
}

fn unpack(source: &Path, target: &Path) -> io::Result<()> {
    let mut zip = ZipArchive::new(File::open(source)?)
        .map_err(|e| io::Error::other(format!("This is not a zip file Waypack can read: {e}")))?;
    if zip.len() > MAX_ENTRIES {
        return Err(io::Error::other("The bundle has too many files."));
    }
    let names: Vec<String> = zip
        .file_names()
        .map(|name| name.map(|n| n.into_owned()))
        .collect::<Result<_, _>>()?;
    let prefix = project_prefix(&names)
        .ok_or_else(|| io::Error::other("This zip is not a Waypack project: no project.toml."))?;

    let mut remaining = MAX_TOTAL_BYTES;
    for index in 0..zip.len() {
        let mut entry = zip.by_index(index)?;
        let full_name = entry.name()?.into_owned();
        let Some(name) = full_name.strip_prefix(prefix.as_str()) else {
            continue;
        };
        if entry.is_dir() || !is_project_path(name) {
            continue;
        }
        if entry.is_symlink() || !is_safe_path(name) {
            return Err(io::Error::other(format!(
                "The bundle contains an unsafe path: {full_name:?}"
            )));
        }
        let path = target.join(name);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        // create_new also catches names that only differ by case on Windows.
        let mut file = File::options().write(true).create_new(true).open(&path)?;
        // Count what is really unpacked; sizes in the zip header can lie.
        let written = io::copy(&mut (&mut entry).take(remaining + 1), &mut file)?;
        remaining = remaining
            .checked_sub(written)
            .ok_or_else(|| io::Error::other("The bundle is larger than 1 GB unpacked."))?;
        file.flush()?;
    }
    fs::create_dir_all(target.join(FILES_DIR))?;
    fs::create_dir_all(target.join(CHATS_DIR))
}

/// `""`, or `"folder/"` when someone zipped the project folder by hand.
fn project_prefix(names: &[String]) -> Option<String> {
    if names.iter().any(|n| n == META_FILE) {
        return Some(String::new());
    }
    names.iter().find_map(|n| {
        let folder = n.strip_suffix(META_FILE)?;
        (folder.matches('/').count() == 1 && folder.ends_with('/')).then(|| folder.to_owned())
    })
}

/// Anything else in the zip, such as `.DS_Store`, is ignored.
fn is_project_path(name: &str) -> bool {
    [META_FILE, INSTRUCTIONS_FILE, NOTES_FILE].contains(&name)
        || name.strip_prefix("files/").is_some_and(|n| !n.is_empty())
        || name
            .strip_prefix("chats/")
            .is_some_and(|n| n.ends_with(".json"))
}

fn is_safe_path(name: &str) -> bool {
    name.split('/').all(is_portable_name)
}

fn unused_staging_dir(projects_dir: &Path) -> io::Result<PathBuf> {
    for n in 0.. {
        let path = projects_dir.join(format!(".import-{}-{n}", std::process::id()));
        match fs::create_dir(&path) {
            Ok(()) => return Ok(path),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
    }
    unreachable!()
}

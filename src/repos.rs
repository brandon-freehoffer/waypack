//! Keeps projects in git repositories, so the same context is on every computer.
//!
//! Each repository is an ordinary clone in the Waypack folder, and each folder
//! in it is a project. All work is done by the `git` that is already installed,
//! with the sign-in it already has. Waypack never sees a password.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde::{Deserialize, Serialize};

use crate::{Pack, looks_like_project, may_hold_secrets};

const LIST_FILE: &str = "repositories.json";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Repository {
    pub name: String,
    pub url: String,
    /// The person said that everyone may read this one.
    #[serde(default)]
    pub allow_public: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Synced {
    /// Something here was sent, or something there was received.
    Updated,
    AlreadyCurrent,
}

pub struct Repositories {
    home: PathBuf,
    pub all: Vec<Repository>,
}

impl Repositories {
    /// The Waypack folder: `WAYPACK_HOME`, or `Waypack` in the home folder.
    pub fn default_home() -> Result<PathBuf, String> {
        std::env::var_os("WAYPACK_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::home_dir().map(|home| home.join("Waypack")))
            .ok_or_else(|| "Could not find your home folder. Set WAYPACK_HOME.".to_owned())
    }

    pub fn load(home: PathBuf) -> Result<Self, String> {
        let path = home.join(LIST_FILE);
        let all = match fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .map_err(|e| format!("{} is not valid: {e}", path.display()))?,
            Err(e) if e.kind() == io::ErrorKind::NotFound => Vec::new(),
            Err(e) => return Err(format!("{}: {e}", path.display())),
        };
        Ok(Self { home, all })
    }

    fn save_list(&self) -> Result<(), String> {
        let path = self.home.join(LIST_FILE);
        let json = serde_json::to_vec_pretty(&self.all).map_err(|e| e.to_string())?;
        fs::write(&path, json).map_err(|e| format!("{}: {e}", path.display()))
    }

    pub fn folder(&self, repository: &Repository) -> PathBuf {
        self.home.join(&repository.name)
    }

    /// Clones a repository into the Waypack folder and remembers it.
    pub fn add(
        &mut self,
        url: &str,
        name: Option<&str>,
        allow_public: bool,
    ) -> Result<PathBuf, String> {
        let name = name.map_or_else(|| name_from_url(url), str::to_owned);
        if name.is_empty() || name.starts_with(['.', '-']) || name.contains(['/', '\\', ':']) {
            return Err("Give the repository a plain name with --name.".to_owned());
        }
        if self.all.iter().any(|r| r.name.eq_ignore_ascii_case(&name)) {
            return Err(format!(
                "There is already a repository called {name}. Choose another name with --name."
            ));
        }
        if !allow_public && is_public(url) {
            return Err(public_message(url));
        }
        fs::create_dir_all(&self.home).map_err(|e| format!("{}: {e}", self.home.display()))?;
        // Run from the current folder, so that a relative address works.
        let target = std::path::absolute(self.home.join(&name)).map_err(|e| e.to_string())?;
        let target = target
            .to_str()
            .ok_or("The Waypack folder has an unusual name.")?;
        git(Path::new("."), &["clone", "--quiet", "--", url, target])?;
        let repository = Repository {
            name,
            // Leaves out a password that was part of the address.
            url: web_address(url)
                .filter(|_| url.starts_with("http"))
                .unwrap_or_else(|| url.to_owned()),
            allow_public,
        };
        let folder = self.folder(&repository);
        self.all.push(repository);
        self.save_list()?;
        Ok(folder)
    }

    /// Forgets a repository. Its folder stays, in case it holds unsent work.
    pub fn remove(&mut self, name: &str) -> Result<PathBuf, String> {
        let folder = self.folder(self.find(Some(name))?);
        self.all.retain(|r| !r.name.eq_ignore_ascii_case(name));
        self.save_list()?;
        Ok(folder)
    }

    /// The named repository, or the only one.
    pub fn find(&self, name: Option<&str>) -> Result<&Repository, String> {
        match (name, &self.all[..]) {
            (Some(name), all) => all
                .iter()
                .find(|r| r.name.eq_ignore_ascii_case(name))
                .ok_or_else(|| format!("There is no repository called {name}.")),
            (None, [only]) => Ok(only),
            (None, []) => Err("Add a repository first, as in: waypack repo add ADDRESS".to_owned()),
            (None, _) => Err("Say which repository with --to NAME.".to_owned()),
        }
    }

    /// Names of the projects in a repository.
    pub fn projects(&self, repository: &Repository) -> Vec<String> {
        let folder = self.folder(repository);
        let mut names: Vec<_> = fs::read_dir(folder)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| !name.starts_with('.'))
            .collect();
        names.sort();
        names
    }

    /// Finds a stored project by `name` or `repository/name`.
    pub fn find_project(&self, wanted: &str) -> Result<Option<PathBuf>, String> {
        let mut found = Vec::new();
        for repository in &self.all {
            let folder = self.folder(repository);
            // A repository can also be one single project.
            if looks_like_project(&folder) && repository.name.eq_ignore_ascii_case(wanted) {
                found.push(folder.clone());
            }
            for name in self.projects(repository) {
                let full = format!("{}/{name}", repository.name);
                if name.eq_ignore_ascii_case(wanted) || full.eq_ignore_ascii_case(wanted) {
                    found.push(folder.join(name));
                }
            }
        }
        if found.len() > 1 {
            return Err(format!(
                "More than one repository has \"{wanted}\". Write it as repository/project."
            ));
        }
        Ok(found.pop())
    }

    /// Copies a project into a repository. Only what Waypack would pack is
    /// copied, so secrets and downloaded files stay behind.
    pub fn store(&self, pack: &Pack, repository: &Repository) -> Result<PathBuf, String> {
        let target = self.folder(repository).join(&pack.name);
        if target.exists() {
            return Err(format!(
                "{} already has a project called {}. Edit it in {} and run: waypack sync",
                repository.name,
                pack.name,
                target.display()
            ));
        }
        for file in pack.all_files() {
            let path = target.join(&file.name);
            let written = path
                .parent()
                .map_or(Ok(()), fs::create_dir_all)
                .and_then(|()| fs::write(&path, &file.text));
            written.map_err(|e| format!("{}: {e}", path.display()))?;
        }
        Ok(target)
    }

    /// Commits what changed here, brings in what changed elsewhere, and sends
    /// the result. Nothing is ever overwritten: a conflict stops the sync.
    pub fn sync(&self, repository: &Repository) -> Result<Synced, String> {
        let folder = self.folder(repository);
        if !folder.join(".git").exists() {
            return Err(format!(
                "{} is gone. Run: waypack repo remove {}, then add it again.",
                folder.display(),
                repository.name
            ));
        }
        let before = git(&folder, &["rev-parse", "--verify", "--quiet", "HEAD"]).ok();
        commit_changes(&folder)?;
        if git(&folder, &["rev-parse", "--verify", "--quiet", "HEAD"]).is_err() {
            // An empty repository with nothing to send yet.
            return Ok(Synced::AlreadyCurrent);
        }

        let branch = git(&folder, &["symbolic-ref", "--short", "HEAD"])?;
        let remote_ref = format!("refs/heads/{branch}");
        let remote = git(&folder, &["ls-remote", "origin", &remote_ref])?;
        if !remote.is_empty() {
            git(&folder, &["fetch", "--quiet", "origin", &remote_ref])?;
            if let Err(error) = git(&folder, &["rebase", "--quiet", "FETCH_HEAD"]) {
                let _ = git(&folder, &["rebase", "--abort"]);
                return Err(format!(
                    "The same text was changed here and on another computer. Your version is safe in {}. \
                     Combine the two there with git, then sync again.\n{error}",
                    folder.display()
                ));
            }
        }
        let head = git(&folder, &["rev-parse", "HEAD"])?;
        if !remote.starts_with(&head) {
            // Checked every time: a private repository can be made public later.
            if !repository.allow_public && is_public(&repository.url) {
                return Err(public_message(&repository.url));
            }
            let target = format!("HEAD:{remote_ref}");
            git(&folder, &["push", "--quiet", "origin", &target])?;
        } else if before.as_ref() == Some(&head) {
            return Ok(Synced::AlreadyCurrent);
        }
        Ok(Synced::Updated)
    }
}

fn commit_changes(folder: &Path) -> Result<(), String> {
    git(folder, &["add", "--all"])?;
    let changed = git(
        folder,
        &["diff", "--cached", "--name-only", "-z", "--diff-filter=d"],
    )?;
    let secret: Vec<_> = changed
        .split('\0')
        .filter(|name| may_hold_secrets(name))
        .collect();
    if !secret.is_empty() {
        git(folder, &["reset", "--quiet"])?;
        return Err(format!(
            "These files may hold passwords or keys, so nothing was sent: {}. \
             Move them out of {}, or list them in its .gitignore.",
            secret.join(", "),
            folder.display()
        ));
    }
    if git(folder, &["diff", "--cached", "--quiet"]).is_err() {
        git(
            folder,
            &["commit", "--quiet", "-m", "docs: update project context"],
        )?;
    }
    Ok(())
}

fn git(folder: &Path, args: &[&str]) -> Result<String, String> {
    let output = Command::new("git")
        .current_dir(folder)
        .args(args)
        // git may need the terminal to ask for a sign-in.
        .stdin(Stdio::inherit())
        .output()
        .map_err(|e| match e.kind() {
            io::ErrorKind::NotFound => {
                "Repositories need git. Install it from https://git-scm.com.".to_owned()
            }
            _ => format!("Could not run git: {e}"),
        })?;
    if output.status.success() {
        return Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned());
    }
    let error = String::from_utf8_lossy(&output.stderr);
    Err(format!("git {} failed. {}", args[0], error.trim()))
}

/// Whether anyone can read the repository, found by asking for it without any
/// sign-in. Works for every host, and an unreachable one counts as private.
fn is_public(url: &str) -> bool {
    let Some(url) = web_address(url) else {
        return false;
    };
    Command::new("git")
        // Outside any repository, so that no local settings apply.
        .current_dir(std::env::temp_dir())
        .args(["-c", "credential.helper=", "-c", "core.askPass="])
        .args(["ls-remote", "--quiet", "--", &url])
        .env("GIT_TERMINAL_PROMPT", "0")
        .env_remove("GIT_ASKPASS")
        .env_remove("SSH_ASKPASS")
        .stdin(Stdio::null())
        .output()
        .is_ok_and(|output| output.status.success())
}

/// The https address of a repository, without any sign-in in it.
pub fn web_address(url: &str) -> Option<String> {
    let rest = if let Some((scheme, rest)) = url.split_once("://") {
        match scheme {
            "https" | "http" | "ssh" | "git" => rest.to_owned(),
            _ => return None,
        }
    } else {
        // git@github.com:owner/name.git, but not C:\folder or ./a:b
        let (host, path) = url.split_once(':')?;
        if host.len() < 2 || host.contains(['/', '\\']) {
            return None;
        }
        format!("{host}/{path}")
    };
    let (host, path) = rest.split_once('/')?;
    let host = host.rsplit('@').next()?;
    let host = if url.starts_with("ssh://") {
        host.split(':').next()?
    } else {
        host
    };
    Some(format!("https://{host}/{path}"))
}

fn public_message(url: &str) -> String {
    format!(
        "Anyone on the internet can read {url}, and project context is often private. \
         Make the repository private, or add it with --allow-public if that is what you want."
    )
}

fn name_from_url(url: &str) -> String {
    let url = url.trim_end_matches(['/', '\\']);
    let name = url.rsplit(['/', '\\', ':']).next().unwrap_or("");
    name.strip_suffix(".git").unwrap_or(name).to_owned()
}

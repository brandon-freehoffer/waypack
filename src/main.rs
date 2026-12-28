use std::fmt::Write as _;
use std::io::{self, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use waypack::export::{self, Chat, Export, Project, Service};
use waypack::repos::{Repositories, Synced};
use waypack::{
    Pack, create_project, dropped_path, estimate_tokens, looks_like_project, write_export,
};

/// Above this, many chat websites refuse a paste or lose track of it.
const LARGE_PASTE_TOKENS: usize = 25_000;

/// Pack a project into one context you can paste into any AI.
///
/// Give it a project folder, or the data export of Claude or ChatGPT. It copies
/// the instructions, notes, files and chats to the clipboard, ready to paste
/// into ChatGPT, DeepSeek, Grok, Claude or any other model.
#[derive(Parser)]
#[command(version, args_conflicts_with_subcommands = true)]
struct Cli {
    /// A project folder, a stored project's name, or the zip files of an export
    /// [default: the current folder, if it has instructions]
    sources: Vec<PathBuf>,

    /// Write to a file, or into a folder, instead of the clipboard
    #[arg(short, long, value_name = "PATH")]
    output: Option<PathBuf>,

    /// Only show what is there
    #[arg(short, long, conflicts_with_all = ["output", "into"])]
    list: bool,

    /// From an export: the project to take, by name or id
    #[arg(short, long, value_name = "NAME")]
    project: Option<String>,

    /// From an export: also take chats with these words in the title
    #[arg(short, long, value_name = "WORDS")]
    chat: Vec<String>,

    /// From an export: the folder to put the project in. It may exist already
    #[arg(short, long, value_name = "FOLDER")]
    into: Option<PathBuf>,

    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Create a folder with places for instructions and notes
    New { folder: PathBuf },
    /// Set up the git repositories that keep your projects
    #[command(subcommand)]
    Repo(RepoCommand),
    /// Copy a project folder into a repository and send it
    Save {
        folder: PathBuf,
        /// The repository, if you have more than one
        #[arg(long, value_name = "NAME")]
        to: Option<String>,
    },
    /// Send and receive changes in all repositories
    Sync,
}

#[derive(Subcommand)]
enum RepoCommand {
    /// Clone a repository into the Waypack folder
    Add {
        /// The address you would give to git clone
        address: String,
        /// What to call it [default: its own name]
        #[arg(long)]
        name: Option<String>,
        /// Accept a repository that anyone can read
        #[arg(long)]
        allow_public: bool,
    },
    /// Show the repositories and their projects
    List,
    /// Forget a repository, but keep its folder
    Remove { name: String },
}

fn main() -> ExitCode {
    // Dragging a folder onto the program, or double-clicking it, opens a
    // console that would close before anyone could read it.
    let cli = Cli::try_parse().unwrap_or_else(|error| {
        let _ = error.print();
        wait_if_own_console();
        std::process::exit(error.exit_code());
    });
    let result = run(cli);
    if let Err(message) = &result {
        eprintln!("Error: {message}");
    }
    wait_if_own_console();
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(_) => ExitCode::FAILURE,
    }
}

fn run(mut cli: Cli) -> Result<(), String> {
    if let Some(command) = cli.command {
        return run_command(command);
    }
    if cli.sources.is_empty() {
        // Packing whatever folder happens to be open could copy a whole
        // Downloads folder, so only do this in one that is set up for it.
        cli.sources.push(if looks_like_project(Path::new(".")) {
            PathBuf::from(".")
        } else if io::stdin().is_terminal() {
            println!("Drag a project folder or an export here, or type a stored project's name.");
            let line = ask("Then press Enter: ")?;
            dropped_path(&line, cfg!(windows)).ok_or("No folder was given.")?
        } else {
            return Err("Give a project folder, as in: waypack FOLDER".to_owned());
        });
    }

    let folder = if cli.sources.iter().all(|source| export::is_export(source)) {
        match import(&cli)? {
            Some(folder) => folder,
            None => return Ok(()),
        }
    } else if let [source] = &cli.sources[..] {
        if cli.project.is_some() || !cli.chat.is_empty() || cli.into.is_some() {
            return Err(format!(
                "--project, --chat and --into are for exports, and {} is not one.",
                source.display()
            ));
        }
        find_folder(source)?
    } else {
        return Err("Give one project folder, or only the zip files of an export.".to_owned());
    };
    pack(&folder, cli.output, cli.list)
}

/// A folder on this computer, or else a project in one of the repositories.
fn find_folder(source: &Path) -> Result<PathBuf, String> {
    if !source.exists()
        && let Some(name) = source.to_str()
        && let Some(folder) = repositories()?.find_project(name)?
    {
        return Ok(folder);
    }
    Ok(source.to_owned())
}

fn pack(folder: &Path, output: Option<PathBuf>, list: bool) -> Result<(), String> {
    let pack = Pack::read(folder).map_err(|e| e.to_string())?;
    if pack.is_empty() {
        print_skipped(&pack);
        return Err(format!("{} has no text files to pack.", folder.display()));
    }
    let text = pack.to_markdown();
    let tokens = estimate_tokens(&text);

    println!("{}", pack.name);
    for file in pack.all_files() {
        println!(
            "  {} (about {} tokens)",
            file.name,
            estimate_tokens(&file.text)
        );
    }
    print_skipped(&pack);
    println!();

    if list {
        println!("Would pack about {tokens} tokens.");
    } else if let Some(mut target) = output {
        if target.is_dir() {
            target.push(format!("{}.waypack.md", pack.name));
        }
        write_export(&target, &text).map_err(|e| e.to_string())?;
        println!("Wrote about {tokens} tokens to {}.", target.display());
        println!("Upload it to a new chat, or open it and paste the text.");
    } else {
        copy(&text)?;
        println!("Copied about {tokens} tokens. Paste into a new chat with any AI.");
        if tokens > LARGE_PASTE_TOKENS {
            println!("That is a lot to paste. If the website refuses it, use -o to make a file.");
        }
    }
    Ok(())
}

// ---- exports ----

/// Turns one project of an export into a folder. Returns `None` after `--list`.
fn import(cli: &Cli) -> Result<Option<PathBuf>, String> {
    println!("Reading the export…");
    let export = Export::read(&cli.sources).map_err(|e| e.to_string())?;
    if export.unreadable > 0 {
        println!("Chats that could not be read: {}", export.unreadable);
    }
    let interactive = cli.project.is_none() && cli.chat.is_empty() && !cli.list;
    if cli.list || interactive {
        print_projects(&export);
    }
    if cli.list {
        println!("\nChats:");
        for chat in &export.chats {
            println!("  {} {}", chat.date, chat.title);
        }
        return Ok(None);
    }

    let mut project = None;
    let mut chats: Vec<&Chat> = Vec::new();
    if interactive {
        if !io::stdin().is_terminal() {
            return Err("Choose with --project NAME, --chat WORDS, or both.".to_owned());
        }
        project = ask_for_project(&export)?;
    } else if let Some(name) = &cli.project {
        project = Some(export.find_project(name)?);
    }
    if let Some(project) = project {
        chats.extend(export.project_chats(project));
        if chats.is_empty() && project.service == Service::Claude {
            println!("\nClaude's export does not say which chats belong to a project.");
        }
    }
    if interactive {
        ask_for_chats(&export, &mut chats)?;
    }
    for words in &cli.chat {
        let found = export.find_chats(words);
        if found.is_empty() {
            return Err(format!("No chat has \"{words}\" in its title."));
        }
        add_chats(&mut chats, found);
    }
    if project.is_none() && chats.is_empty() {
        return Err("Nothing was chosen.".to_owned());
    }

    let folder = match &cli.into {
        Some(folder) => folder.clone(),
        None => {
            let known = project.and_then(|p| p.name.clone());
            let name = match known {
                Some(name) => name,
                None if interactive => ask("Name for this project: ")?.trim().to_owned(),
                None => String::new(),
            };
            let name = if name.is_empty() {
                "Imported project"
            } else {
                &name
            };
            // Next to the export: that is where the person is looking.
            let source = std::path::absolute(&cli.sources[0]).map_err(|e| e.to_string())?;
            export::unused_folder(source.parent().unwrap_or(Path::new(".")), name)
        }
    };
    export::write_folder(&folder, project, &chats)
        .map_err(|e| format!("{}: {e}", folder.display()))?;
    println!("\nPut the project in {}", folder.display());
    if let Some(project) = project {
        print_gaps(project);
    }
    println!();
    Ok(Some(folder))
}

fn print_projects(export: &Export) {
    println!(
        "Projects: {}. Chats: {}.",
        export.projects.len(),
        export.chats.len()
    );
    for (index, project) in export.projects.iter().enumerate() {
        let chats: Vec<_> = export.project_chats(project).collect();
        let mut line = format!("  {}. ", index + 1);
        match &project.name {
            Some(name) => line.push_str(name),
            // ChatGPT leaves the name out, so show what the project is about.
            None => {
                let titles: Vec<_> = chats.iter().take(3).map(|c| c.title.as_str()).collect();
                let _ = write!(line, "Unnamed project with: {}", titles.join("; "));
            }
        }
        let _ = write!(line, " [{}, ", project.service.name());
        if project.service == Service::Claude {
            let _ = write!(line, "files: {}", project.files.len());
        } else {
            let _ = write!(line, "chats: {}", chats.len());
        }
        println!("{line}, id {}]", project.id);
    }
}

fn ask_for_project(export: &Export) -> Result<Option<&Project>, String> {
    if export.projects.is_empty() {
        return Ok(None);
    }
    loop {
        let answer = ask("\nNumber of the project, or only Enter to pick just chats: ")?;
        let answer = answer.trim();
        if answer.is_empty() {
            return Ok(None);
        }
        let number = answer.parse::<usize>().ok();
        match number.and_then(|n| export.projects.get(n.checked_sub(1)?)) {
            Some(project) => return Ok(Some(project)),
            None => println!("There is no project {answer}."),
        }
    }
}

fn ask_for_chats<'a>(export: &'a Export, chats: &mut Vec<&'a Chat>) -> Result<(), String> {
    loop {
        println!("\nChats chosen: {}", chats.len());
        let words = ask("Add chats with these words in the title, or only Enter to go on: ")?;
        if words.trim().is_empty() {
            return Ok(());
        }
        let found = export.find_chats(&words);
        for chat in &found {
            println!("  {} {}", chat.date, chat.title);
        }
        if found.is_empty() {
            println!("No titles have those words.");
        } else if ask("Add these? (y/n) ")?.trim().eq_ignore_ascii_case("y") {
            add_chats(chats, found);
        }
    }
}

fn add_chats<'a>(chats: &mut Vec<&'a Chat>, more: Vec<&'a Chat>) {
    for chat in more {
        if !chats.iter().any(|known| known.id == chat.id) {
            chats.push(chat);
        }
    }
}

/// Says what the service left out of its export.
fn print_gaps(project: &Project) {
    match project.service {
        Service::ChatGpt => println!(
            "ChatGPT's export leaves out the project's instructions and files. Copy the \
             instructions into instructions.md in that folder, add the files, and pack it again."
        ),
        Service::Claude if !project.missing_files.is_empty() => println!(
            "Claude's export has no text for these files: {}. Add them yourself if you need them.",
            project.missing_files.join(", ")
        ),
        Service::Claude => {}
    }
}

// ---- repositories ----

fn repositories() -> Result<Repositories, String> {
    Repositories::load(Repositories::default_home()?)
}

fn run_command(command: Command) -> Result<(), String> {
    match command {
        Command::New { folder } => {
            create_project(&folder).map_err(|e| e.to_string())?;
            println!(
                "Created {}. Fill in instructions.md and notes.md, and add your files next to them.",
                folder.display()
            );
        }
        Command::Save { folder, to } => {
            let repositories = repositories()?;
            let repository = repositories.find(to.as_deref())?;
            let pack = Pack::read(&folder).map_err(|e| e.to_string())?;
            if pack.is_empty() {
                return Err(format!("{} has no text files to save.", folder.display()));
            }
            let target = repositories.store(&pack, repository)?;
            print_skipped(&pack);
            repositories.sync(repository)?;
            println!(
                "Saved {} to {}. From now on, edit it in {} and run: waypack sync",
                pack.name,
                repository.name,
                target.display()
            );
        }
        Command::Sync => {
            let repositories = repositories()?;
            if repositories.all.is_empty() {
                repositories.find(None)?;
            }
            // One failing repository does not hold up the others.
            let mut failed = Vec::new();
            for repository in &repositories.all {
                match repositories.sync(repository) {
                    Ok(Synced::Updated) => println!("{}: synced", repository.name),
                    Ok(Synced::AlreadyCurrent) => println!("{}: up to date", repository.name),
                    Err(error) => failed.push(format!("{}: {error}", repository.name)),
                }
            }
            if !failed.is_empty() {
                return Err(failed.join("\n"));
            }
        }
        Command::Repo(RepoCommand::Add {
            address,
            name,
            allow_public,
        }) => {
            let folder = repositories()?.add(&address, name.as_deref(), allow_public)?;
            println!("Added. Its projects are in {}", folder.display());
        }
        Command::Repo(RepoCommand::List) => {
            let repositories = repositories()?;
            for repository in &repositories.all {
                println!("{} ({})", repository.name, repository.url);
                for project in repositories.projects(repository) {
                    println!("  {project}");
                }
            }
            if repositories.all.is_empty() {
                println!("No repositories yet. Add one with: waypack repo add ADDRESS");
            }
        }
        Command::Repo(RepoCommand::Remove { name }) => {
            let folder = repositories()?.remove(&name)?;
            println!(
                "Removed {name}. Its folder is still at {}",
                folder.display()
            );
        }
    }
    Ok(())
}

// ---- the terminal ----

fn ask(question: &str) -> Result<String, String> {
    print!("{question}");
    let mut line = String::new();
    let read = io::stdout()
        .flush()
        .and_then(|()| io::stdin().read_line(&mut line))
        .map_err(|e| e.to_string())?;
    if read == 0 {
        return Err("Stopped.".to_owned());
    }
    Ok(line)
}

fn print_skipped(pack: &Pack) {
    if !pack.skipped.is_empty() {
        println!("Left out:");
        for (name, skip) in &pack.skipped {
            println!("  {name} ({})", skip.reason());
        }
    }
}

#[cfg(any(windows, target_os = "macos"))]
fn copy(text: &str) -> Result<(), String> {
    arboard::Clipboard::new()
        .and_then(|mut clipboard| clipboard.set_text(text))
        .map_err(|e| format!("Could not use the clipboard ({e}). Use -o to make a file."))
}

#[cfg(not(any(windows, target_os = "macos")))]
fn copy(_text: &str) -> Result<(), String> {
    Err("Copying works on Windows and macOS. Here, use -o to make a file.".to_owned())
}

/// Waits for Enter if this program is the only one in its console window.
#[cfg(windows)]
fn wait_if_own_console() {
    use windows_sys::Win32::System::Console::GetConsoleProcessList;
    let mut processes = [0; 2];
    // SAFETY: the buffer is valid for the length passed.
    let count = unsafe { GetConsoleProcessList(processes.as_mut_ptr(), 2) };
    if count == 1 {
        println!("\nPress Enter to close.");
        let _ = io::stdin().read_line(&mut String::new());
    }
}

#[cfg(not(windows))]
fn wait_if_own_console() {}

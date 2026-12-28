use std::io::{self, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use waypack::{
    Pack, create_project, dropped_path, estimate_tokens, looks_like_project, write_export,
};

/// Above this, many chat websites refuse a paste or lose track of it.
const LARGE_PASTE_TOKENS: usize = 25_000;

/// Pack a project folder into one context you can paste into any AI.
///
/// Give it a folder and it copies the instructions, notes and text files in it
/// to the clipboard, ready to paste into ChatGPT, DeepSeek, Grok, Claude or
/// any other model.
#[derive(Parser)]
#[command(version, args_conflicts_with_subcommands = true)]
struct Cli {
    /// The project folder [default: the current folder, if it has instructions]
    folder: Option<PathBuf>,

    /// Write to a file, or into a folder, instead of the clipboard
    #[arg(short, long, value_name = "PATH")]
    output: Option<PathBuf>,

    /// Only show what would be packed
    #[arg(short, long, conflicts_with = "output")]
    list: bool,

    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Create a folder with places for instructions and notes
    New { folder: PathBuf },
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

fn run(cli: Cli) -> Result<(), String> {
    if let Some(Command::New { folder }) = cli.command {
        create_project(&folder).map_err(|e| e.to_string())?;
        println!(
            "Created {}. Fill in instructions.md and notes.md, and add your files next to them.",
            folder.display()
        );
        return Ok(());
    }
    let folder = match cli.folder {
        Some(folder) => folder,
        // Packing whatever folder happens to be open could copy a whole
        // Downloads folder, so only do this in one that is set up for it.
        None if looks_like_project(Path::new(".")) => PathBuf::from("."),
        None if io::stdin().is_terminal() => ask_for_folder()?,
        None => return Err("Give a project folder, as in: waypack FOLDER".to_owned()),
    };

    let pack = Pack::read(&folder).map_err(|e| e.to_string())?;
    if pack.is_empty() {
        print_skipped(&pack);
        return Err(format!("{} has no text files to pack.", folder.display()));
    }
    let text = pack.to_markdown();
    let tokens = estimate_tokens(&text);

    println!("{}", pack.name);
    for file in pack.all_files() {
        println!("  {}", file.name);
    }
    print_skipped(&pack);
    println!();

    if cli.list {
        println!("Would pack about {tokens} tokens.");
    } else if let Some(mut target) = cli.output {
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

/// For people who open Waypack by double-clicking it.
fn ask_for_folder() -> Result<PathBuf, String> {
    print!("Drag a project folder into this window and press Enter: ");
    let mut line = String::new();
    io::stdout()
        .flush()
        .and_then(|()| io::stdin().read_line(&mut line))
        .map_err(|e| e.to_string())?;
    println!();
    dropped_path(&line, cfg!(windows)).ok_or_else(|| "No folder was given.".to_owned())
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

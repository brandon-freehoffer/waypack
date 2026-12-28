# Waypack

Pack a project folder into one context you can paste into any AI.

Waypack reads the instructions, notes and text files in a folder and puts them on the clipboard as one text, ready for ChatGPT, DeepSeek, Grok, Claude or any other model. It works with the websites you already use, so it needs no API keys. It runs on Windows and macOS and never connects to the internet.

## Use it

Open Waypack, drag a project folder into its window and press Enter. Then paste into a new chat. On Windows you can also drop the folder right onto `waypack.exe`.

Or run it in a terminal:

```sh
waypack my-project               # copy the context, then paste it into a new chat
waypack my-project -o context.md # make a file to upload instead
waypack my-project --list        # only show what would be packed
waypack new my-project           # create a folder to start from
```

Inside a folder that has instructions, `waypack` on its own is enough.

## What goes in

Any folder works. These files in the top folder have a special place:

- `instructions.md`: how the model should work. `AGENTS.md` and `CLAUDE.md` count as instructions too.
- `notes.md`: facts and decisions to remember.

All other text files follow as reference material. Waypack leaves out:

- files that are not text, such as PDFs and images (upload those to the chat yourself), and files over 1 MB
- files whose names suggest passwords or keys, such as `server.pem` or `secrets.yaml`
- hidden files, anything in `.gitignore`, and folders such as `node_modules`

To leave out more, add a `.waypackignore` file, written like a `.gitignore`. Waypack goes by file names and does not look for passwords inside files, so check the list before you share a context.

## Install

Download Waypack from the [Releases page](https://github.com/brandon-freehoffer/waypack/releases). The newest build is always on the [Actions page](https://github.com/brandon-freehoffer/waypack/actions/workflows/build.yml) as well: open the top run and scroll to Artifacts (you need to be signed in to GitHub).

- **Windows:** the program is not signed, so Windows may warn you the first time.
- **macOS:** unpack `waypack-mac.tar.gz`. The program is not signed by a registered developer, so allow it once with `xattr -d com.apple.quarantine waypack`. The same file works on Apple silicon and Intel.

Or build it with [Rust](https://rustup.rs) 1.88 or later: `cargo install --git https://github.com/brandon-freehoffer/waypack`.

## The desktop app

An earlier version was a desktop chat app. It is kept on the [`desktop-app`](https://github.com/brandon-freehoffer/waypack/tree/desktop-app) branch.

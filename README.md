# Waypack

Pack a project into one context you can paste into any AI.

Waypack reads the instructions, notes, files and chats of a project and puts them on the clipboard as one text, ready for ChatGPT, DeepSeek, Grok, Claude or any other model. It works with the websites you already use, so it needs no API keys. A project can come from a folder, from Claude or from ChatGPT, and you can keep your projects in git to have them on every computer. Waypack runs on Windows and macOS. It only connects to the internet through git, and only for repositories you add.

## Use it

Open Waypack, drag a project folder or an export into its window and press Enter. Then paste into a new chat. On Windows you can also drop the folder right onto `waypack.exe`.

Or run it in a terminal:

```sh
waypack my-project               # copy the context, then paste it into a new chat
waypack my-project -o context.md # make a file to upload instead
waypack my-project --list        # only show what would be packed
waypack new my-project           # create a folder to start from
```

Inside a folder that has instructions, `waypack` on its own is enough.

## Bring in a project from Claude or ChatGPT

1. Ask for your data. In Claude: **Settings > Privacy > Export data**. In ChatGPT: **Settings > Data controls > Export data**. You get a message with a download link that works for 24 hours. ChatGPT can take up to 7 days to send it.
2. Give the zip to Waypack. If you got several, put them in one folder and give it that.

```sh
waypack claude-data.zip                              # asks which project and chats you want
waypack claude-data.zip --list                       # shows all projects and chats
waypack claude-data.zip --project Shed --chat roof   # the same without questions
waypack chatgpt-data.zip --into Shed                 # adds to a folder you already have
```

Waypack makes an ordinary project folder next to the zip and copies its context. With `--into` you can bring a project together from several places. It never replaces what is already in the folder.

Neither export is complete:

| | Claude | ChatGPT |
|---|---|---|
| Project names and instructions | included | **left out**, copy them into `instructions.md` yourself |
| Project files | text only, no originals | **not linked to projects**, add them yourself |
| Which chats belong to a project | usually **left out**, so you pick chats by title | included |
| Files attached to chats | text only, if any | **not brought over**, only named |

ChatGPT Business and Enterprise workspaces have no export for members. Both services change their exports without notice, so please open an issue if one stops working.

## Keep projects in git

Make a **private** repository, for example on GitHub, and add it on each computer. Waypack uses the git you have installed and its sign-in.

```sh
waypack repo add https://github.com/you/context.git   # once on each computer
waypack save my-project                               # copy a project into it and send it
waypack sync                                          # send and receive changes
waypack my-project                                    # copy its context, from any folder
waypack repo list                                     # show repositories and projects
```

Projects are then ordinary folders in `Waypack` in your home folder, so edit them there and sync. You can add several repositories, for example one for work, and choose with `waypack save my-project --to work`.

Waypack refuses to send files whose names suggest passwords or keys. It also refuses a repository that anyone on the internet can read, unless you add it with `--allow-public`. If the same text was changed on two computers, the sync stops and keeps both versions for you to combine with git.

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

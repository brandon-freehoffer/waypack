# Waypack

Carry an AI project between model providers.

Waypack is a small desktop app. A project holds your instructions, notes, files and chats, and you can use it with OpenAI, DeepSeek, Grok, Claude or any service with an OpenAI-compatible API. You can switch provider in the middle of a chat, and the next model gets the same project and the same history.

## Get started

1. Start Waypack and open **Settings**. Paste an API key for at least one provider and save it. Keys come from the provider's developer site and are billed separately from subscriptions such as ChatGPT Plus.
2. Create a project. Under **Project context**, fill in the instructions and notes, and add text files.
3. Go to **Chat**, choose a provider and a model, and write.

Model names change often. Open the model menu and choose **Get the current list** to see what your key can use.

## Appearance

Waypack starts in dark mode. In **Settings** you can switch to light mode or match your system, and pick an accent color and text size. Ctrl with `+` or `-` also changes the size.

## Take a project with you

Use the **Take it with you** menu:

- **Copy as a prompt** puts the whole project on the clipboard, ready to paste into any AI website. This needs no API key.
- **Export as a zip** makes one file that **Import** opens on another computer.
- **Open the project folder** shows the files themselves.

## What a project looks like

Projects are plain folders in `Documents/Waypack`, readable without the app:

```text
project.toml        name, description, format version, files left out of the prompt
instructions.md     standing instructions
notes.md            lasting facts and decisions
files/              reference files
chats/*.json        chat history, with the provider and model behind each reply
```

## Good to know

- The whole context is sent with every message, so large files cost tokens each time. The app shows an estimate, and you can untick files to leave them out.
- Only text files up to 2 MB are sent. PDFs, images and larger files stay in the project but are not sent.
- API keys are kept in Windows Credential Manager or the macOS Keychain, never in a project or an export. On Linux, or if you prefer, set `OPENAI_API_KEY`, `DEEPSEEK_API_KEY`, `XAI_API_KEY` or `ANTHROPIC_API_KEY` instead.
- Exports are not encrypted, and include your chats unless you untick them.
- For a local model, such as one in Ollama, use **Add another provider** in Settings. No key is needed.

## Build from source

Install [Rust](https://rustup.rs) (1.95 or later), then:

```sh
cargo run --release     # start the app
cargo test              # run the tests
```

The finished program is `target/release/waypack` (`waypack.exe` on Windows).

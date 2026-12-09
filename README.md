# AI Hub

AI Hub is a Rust desktop application using `egui`. It includes a chat interface for its registered model adapters, an optional local Hermes CLI agent, Hugging Face model search, model-download controls, and a Hermes gateway control.

> **Status:** AI Hub is still under active development. Hermes CLI is the most practical chat option when installed and configured. The built-in Candle adapter is a prototype and does not yet produce normal conversational responses. Read [Current capabilities and limitations](#current-capabilities-and-limitations) before choosing a backend.

## Download AI Hub v2.2.0

The release includes portable **Windows x64, Linux x64, macOS x64 (Intel), and macOS arm64 (Apple silicon)** packages:

- [Linux x64 archive](https://github.com/DCMiner-80/AI_Hub/releases/download/v2.2.0/ai-hub-linux-x64.tar.gz)
- [Windows x64 archive](https://github.com/DCMiner-80/AI_Hub/releases/download/v2.2.0/ai-hub-windows-x64.zip)
- [macOS x64 (Intel) archive](https://github.com/DCMiner-80/AI_Hub/releases/download/v2.2.0/ai-hub-macos-x64.tar.gz)
- [macOS arm64 (Apple silicon) archive](https://github.com/DCMiner-80/AI_Hub/releases/download/v2.2.0/ai-hub-macos-arm64.tar.gz)
- [Release notes and all downloads](https://github.com/DCMiner-80/AI_Hub/releases/tag/v2.2.0)

### macOS

Choose the archive matching your Mac's processor, extract it, then run `./ai_hub_app` from Terminal in the extracted folder. These archives contain the app executable, not a `.app` bundle or installer. The binaries are not signed or notarized, so macOS may warn or block them; only proceed if you independently trust the release.

### Linux

1. Download `ai-hub-linux-x64.tar.gz` and extract it.
2. Install the desktop libraries required by your distribution (GTK 3, X11/XCB, XKB, and OpenSSL runtime libraries may be needed).
3. Run `./ai_hub_app` from a terminal in the extracted folder.

If Linux says the file is not executable, run `chmod +x ./ai_hub_app` and try again. This package is for x86-64 Linux, not ARM Linux.

### Windows

1. Download and extract `ai-hub-windows-x64.zip`.
2. Run `ai_hub_app.exe`.

These are portable archives, not installers. Only run software you trust.

## What the app currently does

- **Choose a model adapter:** Send a request to one of the adapters registered in the app.
- **Hermes agent:** Runs the locally installed Hermes CLI. The app asks for approval before each agent request because the CLI may have access to tools configured on your computer.
- **Search Hugging Face:** Shows public model-catalog results and available popularity details. Search results are informational; searching does not install or configure a model.
- **Download panel:** Shows progress and completion/failure for entries in the app's model manifest, and lets you choose the storage folder.
- **Hermes gateway control:** Starts or stops the Hermes gateway command. Configure and test the gateway separately; AI Hub cannot validate external service credentials or routing.
- **Interface options:** Dark/light themes, generation settings, prompt history, and resizable panels.

## Hermes agent setup

Install and configure Hermes CLI separately, following the instructions from its maintainer. AI Hub checks for the executable in these locations, then falls back to searching `PATH`:

- Windows: `%LOCALAPPDATA%\hermes\bin\hermes.exe` or `hermes.exe` on `PATH`.
- macOS: `~/Library/Application Support/Hermes/bin/hermes` or `hermes` on `PATH`.
- Linux: `$XDG_CONFIG_HOME/hermes/bin/hermes` (normally `~/.config/hermes/bin/hermes`) or `hermes` on `PATH`.

Select the Hermes agent, review the warning about CLI-enabled tools, check **Approve the next agent request**, and send your task. Approval applies to one request only. The app passes your task and system instructions to Hermes. Avoid sending passwords, API keys, or other sensitive information unless you understand how your local Hermes setup handles prompts and tools.

If Hermes cannot start, confirm it runs in a regular terminal and is available in one of the locations above.

## Current capabilities and limitations

- **Local Candle is a prototype, not a finished chat model.** Its current implementation uses placeholder token IDs and does not decode generated text into a normal response.
- **No general cloud-provider configuration yet.** The app does not currently have configurable cloud APIs, API-key management, or parallel multi-model responses.
- **Model search does not install a result.** Search results do not configure an inference runtime.
- **Downloads require valid manifest entries and URLs.** The app currently creates a placeholder manifest; do not assume arbitrary catalog models can be downloaded or run.
- **Gateway and MCP tool listings are not a security sandbox.** Review the permissions and configuration of any external tools or services yourself.
- **Platform availability:** v2.2.0 release archives are verified for Windows x64, Linux x64, macOS x64 (Intel), and macOS arm64 (Apple silicon). The macOS archives contain unsigned executables and are not signed or notarized installers.

## Build from source

### Requirements

- Rust stable toolchain and Cargo.
- Windows: Windows C++ build tools required by Rust desktop dependencies.
- macOS: Xcode Command Line Tools.
- Linux: GTK 3, X11/XCB, XKB, `pkg-config`, OpenSSL development headers, and a supported desktop environment.
- Hermes agent use requires a separately installed Hermes CLI.

From the repository folder:

```sh
cargo build --release
cargo test --workspace
```

Cargo output is configured under `target-build/`. For cross-platform CI builds, the native executable is placed under `target-build/<rust-target>/release/`, for example:

```text
Linux x64:   target-build/x86_64-unknown-linux-gnu/release/ai_hub_app
Windows x64: target-build/x86_64-pc-windows-msvc/release/ai_hub_app.exe
macOS x64:   target-build/x86_64-apple-darwin/release/ai_hub_app
macOS arm64: target-build/aarch64-apple-darwin/release/ai_hub_app
```

## Local data

Prompt history, generated configuration, and model files use the platform's application-data location:

- Windows: `%LOCALAPPDATA%\AI_Hub_App\`
- macOS: `~/Library/Application Support/AI_Hub_App/`
- Linux: `$XDG_DATA_HOME/AI_Hub_App/`, or `~/.local/share/AI_Hub_App/`

Model downloads go to the selected model directory. Back up files you want to keep before removing them.

## Security and privacy

- AI Hub does not provide a cloud API-key vault or general cloud-model integration.
- Prompts sent to Hermes are handled by your local Hermes installation and any tools or services it uses.
- Catalog search and downloads make network requests. Use model files and download links only from sources you trust.
- Review permissions for external tools and gateways; do not assume that a program labelled secure or sandboxed is isolated.

## License

This project is distributed under the MIT License; see [`LICENSE`](LICENSE).

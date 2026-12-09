# AI Hub

AI Hub is a cross-platform desktop application built with Rust and `egui`. It provides a chat-style interface for configured model adapters, a local Hermes CLI agent option, model-catalog search, and a panel for model downloads and gateway controls.

> **Current status:** This project is evolving. The Hermes agent is the most directly usable chat option when Hermes CLI is installed and configured. The bundled Candle adapter is a prototype, not a complete local text-generation integration. See [Current capabilities and limitations](#current-capabilities-and-limitations) before choosing a backend.

## Download

The current release package is **v2.1.0**:

**[View AI Hub v2.1.0](https://github.com/DCMiner-80/AI_Hub/releases/tag/v2.1.0)**

- Windows: download `ai_hub_app_windows_x64.zip`, extract it, and run `ai_hub_app.exe`.
- macOS/Linux: build from source until the cross-platform workflow publishes native archives.
- Future macOS releases include x64 and arm64 archives; Linux releases include x64 archives. Releases after this update will publish `ai-hub-macos-x64.tar.gz` and `ai-hub-linux-x64.tar.gz` for the workflow builds.

These are portable packages, not installers. Windows may show its normal warning for applications downloaded from the internet; only run software you trust. Hermes agent requests require Hermes CLI installed separately.

## What the app currently does

- **Chat and model selection:** Choose between the adapters registered by the app. A request is sent only to the selected adapter.
- **Hermes agent:** Runs the locally installed `hermes` command using `hermes chat --prompt ...`. The app asks for approval before each agent request because the CLI may have tools configured on your computer.
- **Model catalog search:** Searches Hugging Face's public model catalog and displays matching model names and available popularity details. Search results are informational; they are not automatically installed or made usable in chat.
- **Downloads panel:** Displays download progress and success or failure messages for entries in the app's generated model manifest. You can choose a model-storage folder.
- **Gateway control:** Offers a control for starting/stopping the Hermes gateway process. Configure and test the Hermes gateway separately before enabling it; the UI cannot verify external chat-service credentials or routing.
- **Interface options:** Dark/light appearance, generation settings, prompt history, and resizable panels.

## Hermes agent setup

Install and configure Hermes CLI separately, following the instructions from its maintainer. AI Hub looks for the executable at either:

- Windows: `%LOCALAPPDATA%\hermes\bin\hermes.exe`, or `hermes.exe` on `PATH`.
- macOS: `~/Library/Application Support/Hermes/bin/hermes`, or `hermes` on `PATH`.
- Linux: `$XDG_CONFIG_HOME/hermes/bin/hermes` or `~/.config/hermes/bin/hermes`, or `hermes` on `PATH`.

In AI Hub, select the Hermes agent, review the warning about CLI-enabled tools, check **Approve the next agent request**, then send your prompt. Approval is one-use and is requested again for the next request. The app forwards the system instructions and your task to the CLI. Do not send passwords, API keys, or other sensitive information unless you understand how your local Hermes configuration handles prompts and tools.

If the agent cannot start, confirm Hermes works in a regular terminal and that the executable is in one of the locations above. AI Hub displays a launch error if the command cannot be started.

## Current capabilities and limitations

- **The local Candle adapter is not yet a complete chat model.** Its current code opens the configured path (currently the app's working directory), feeds placeholder token IDs, and reports a token ID rather than decoding generated text. Selecting it will not provide normal conversational answers. A valid GGUF model path, tokenizer, prompt handling, and token decoding still need to be implemented.
- **Using any AI provider is not automatic.** The app currently registers a local Candle adapter and Hermes CLI adapter; it does not yet include configurable cloud-provider APIs, API-key management, or parallel multi-model answers.
- **Catalog search does not install a result.** It only shows model metadata; selecting a result does not configure a runtime.
- **Downloads depend on valid manifest entries and URLs.** The app currently generates a placeholder manifest on startup; do not assume arbitrary catalog entries can be downloaded or run.
- **External gateways and MCP integrations are not verified by this app.** Configure them with their own tools and credentials; the displayed tool registry is informational.
- The existing v2.1.0 release is a Windows x64 ZIP. Cross-platform archives are added by the updated GitHub Actions workflow; macOS x64 and Linux x64 are the first CI targets.

## Build from source

### Windows prerequisites

- Rust stable toolchain with Cargo.
- Windows C++ build tools required by the Rust desktop dependencies.
- For Hermes agent requests, a separately installed and configured Hermes CLI.

### macOS and Linux prerequisites

- Rust stable toolchain with Cargo.
- Platform graphics/build dependencies for `egui`/`glow` and native folder dialogs.
- Linux: GTK/X11 development packages, XKB, XCB, PKG-Config, and OpenSSL development headers.
- macOS: Xcode Command Line Tools.

### Build and test

From the repository folder:

```text
cargo build --release
cargo test --workspace
```

The repository's Cargo configuration places native build output under `target-build/<Rust-target>/release/`. For example:

```text
Windows: target-build/x86_64-pc-windows-msvc/release/ai_hub_app.exe
Linux:   target-build/x86_64-unknown-linux-gnu/release/ai_hub_app
macOS:   target-build/<x86_64-apple-darwin or aarch64-apple-darwin>/release/ai_hub_app
```

The separate output folder avoids trying to replace `target/debug/ai_hub_app.exe` when an older Windows build is still running.

## Local data

The application stores prompt history and generated configuration through platform data-directory APIs:

- Windows: `%LOCALAPPDATA%\AI_Hub_App\`
- macOS: `~/Library/Application Support/AI_Hub_App/`
- Linux: `$XDG_DATA_HOME/AI_Hub_App/`, or `~/.local/share/AI_Hub_App/`

Model downloads are placed in the selected model directory. Back up files you want to keep before removing them.

## Security and privacy notes

- AI Hub does not provide its own cloud API-key vault or cloud-model connection at this time.
- Prompts sent to Hermes are handled by your local Hermes installation and any tools or services that installation is configured to use.
- Model downloads and catalog search make network requests. Only use model files and download links from sources you trust.
- Review permissions for external tools and gateways before enabling them. Do not assume a process labelled secure or sandboxed is actually isolated.

## License

This project is distributed under the MIT License; see [`LICENSE`](LICENSE).

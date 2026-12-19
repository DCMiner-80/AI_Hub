# AI Hub - Desktop Model Downloader & Chat

AI Hub is a native Windows desktop application written in Rust with **egui/eframe**. It is a
Cargo workspace with two crates:

- `ai_hub_core`: model download and verification, local GGUF chat generation with Candle, prompt
  templates, a JSON session store, and the Hermes process helpers.
- `ai_hub_app`: the egui desktop interface and background worker.

---

## Features

- **Models tab:** The **Models** tab at the top scans the models folder and lists the models
  found on this computer. It shows the file path, size, whether `tokenizer.json` exists, and
  whether the size matches the manifest. Press **Use this model** to select the model for chat.
  **Rescan models folder** finds models added after the app started. Models that are not in the
  manifest are listed too if they use the folder layout `<models_dir>/<model_id>/<name>.gguf`
  with `tokenizer.json` next to the GGUF file, or if they are a loose `*.gguf` file in the models
  folder with `tokenizer.json` in the same folder. The tab also lists the models installed in the
  Ollama app (from `http://127.0.0.1:11434/api/tags`, or `OLLAMA_HOST` when set).
- **Local GGUF chat:** Select a model in the Models tab (or the sidebar combo) and send a prompt.
  The app loads the GGUF file and the `tokenizer.json` next to it, formats the prompt for the
  model family (Llama, Qwen, Mistral, Phi, or a generic format), and streams generated text into
  the chat and console. Qwen models use the ChatML prompt format and stop at `<|im_end|>` or
  `<|endoftext|>`. Local GGUF files must be dense Llama (`general.architecture` = `llama`, for
  example Llama 3.1 or Llama 3.2) or dense Qwen2/Qwen2.5 (`qwen2`, for example
  Qwen2.5-Coder-7B-Instruct GGUF). Other architectures, such as mixture-of-experts Qwen3 models
  (`qwen3moe`), show an "Unsupported GGUF architecture" error. Use the Ollama app for those.
- **Ollama chat:** Models installed in the Ollama app are listed in the Models tab. Select one and
  send a prompt. The app sends the prompt to the local Ollama server (`POST /api/chat`) and
  streams the reply back. The Ollama app must be running. Temperature, top-p, max
  tokens, seed, and system prompt come from the settings in the sidebar. A Stop button cancels
  a running generation.
- **Model downloads:** The Download panel lists the models from `models_manifest.json`. Downloads
  run in the background through a queue and show progress. Files are checked against the size
  and SHA-256 hash from the manifest before they are accepted; a bad file is deleted.
- **Range requests:** If the server advertises `Accept-Ranges: bytes`, the downloader fetches
  large files in parallel byte ranges. It checks each `206 Partial Content` response and its
  `Content-Range`. If the server does not support ranges, or ignores `Range` and returns `200`,
  the downloader uses one stream and can resume it with a `Range` request on the next try.
- **Sessions:** Sessions and messages are saved as JSON files in the per-user app data folder.
  Messages from the active session are shown in the main view. A session is created automatically
  when you send a prompt with no active session. Session files are written through a temporary
  file and then renamed.
- **Optional CUDA:** CUDA is an optional Cargo feature, off by default. The default build uses
  the CPU and needs no CUDA toolkit. The UI shows the GPU toggle only as enabled when the binary
  was built with the `cuda` feature. DirectML is not supported.
- **Hermes helpers:** The `HermesAgentAdapter` runs `hermes chat --prompt <prompt>` if `hermes`
  is on `PATH`. The gateway checkbox starts `hermes gateway start` as a child process and stops
  only that child process. If `hermes` is missing, the app shows the error.
- **Sample MCP list:** The MCP panel is a static sample list for layout only. No MCP server is
  connected and no MCP config is read.

Model files are stored in `%APPDATA%\AI_Hub\models\<model_id>\` (from `dirs::data_dir()`),
and sessions in `%APPDATA%\AI_Hub\sessions\`. The Models tab also scans a `models` folder next
to the executable and in the current folder when it exists. A `tokenizer.json` in a scanned
models folder applies to loose `*.gguf` files and to models in subfolders.

---

## Build

### Prerequisites

1. **Rust toolchain:** Install from [rustup.rs](https://rustup.rs).
2. **Windows C++ build tools (Windows only):** Install the Visual Studio Build Tools with
   **Desktop development with C++** (MSVC v143 and a Windows SDK).

### Clone and build

```powershell
git clone https://github.com/DCMiner-80/AI_Hub.git
cd AI_Hub

# Default CPU build
cargo build --release
```

The executable is written to `.\target\release\ai_hub_app.exe`.

To build with CUDA support (requires a CUDA toolkit and a compatible GPU):

```powershell
cargo build --release --features cuda
```

---

## Console commands

Type these into the input box at the bottom of the chat panel:

- `download <model_id>`: Queues a download of a manifest model. Progress and status appear in
  the Download panel.
- `clear`: Clears the console output.

Any other text is sent to the selected model (the one selected in the **Models** tab).

---

## Tests and checks

```powershell
cargo check --workspace
cargo test --workspace
```

The CI workflow runs these commands on `windows-latest` and `ubuntu-latest` for pushes and pull
requests. Tagged versions (`v*`) also build and attach the Windows release zip.

---

## A note about Linux

The app targets Windows, but the default CPU workspace also compiles and its tests run on Linux.
The GUI is not run on Linux in CI.

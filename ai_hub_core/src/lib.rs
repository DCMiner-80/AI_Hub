use serde::{Deserialize, Serialize};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::Arc;

use candle_core::quantized::gguf_file;
use candle_core::{DType, Device, Tensor};
use candle_transformers::generation::LogitsProcessor;
use candle_transformers::models::quantized_llama::ModelWeights as LlamaWeights;
use candle_transformers::models::quantized_qwen2::ModelWeights as Qwen2Weights;

pub mod downloader;
pub mod ollama;
pub mod session_manager;

/// True when this crate was compiled with the optional `cuda` feature.
pub const CUDA_FEATURE_ENABLED: bool = cfg!(feature = "cuda");

/// Maximum number of tokens (prompt + reply) kept in the model context.
pub const MAX_CONTEXT_TOKENS: usize = 2048;

/// Token IDs that end a Llama 3 generation if the tokenizer does not expose them by name.
const FALLBACK_EOS_TOKENS: [u32; 2] = [128009, 128001];
/// Token names that end a generation. Llama 3 and Qwen use different names.
const EOS_TOKEN_NAMES: [&str; 5] = [
    "<|eot_id|>",
    "<|end_of_text|>",
    "</s>",
    "<|im_end|>",
    "<|endoftext|>",
];

#[derive(Debug, Clone)]
pub struct InferenceOptions {
    pub prompt: String,
    pub system_prompt: String,
    pub temperature: Option<f32>,
    pub top_p: Option<f32>,
    pub max_tokens: usize,
    pub seed: u64,
    pub use_gpu: bool,
    pub cancel: Arc<AtomicBool>,
}

impl Default for InferenceOptions {
    fn default() -> Self {
        Self {
            prompt: String::new(),
            system_prompt: "You are a helpful AI assistant.".to_string(),
            temperature: Some(0.7),
            top_p: Some(0.9),
            max_tokens: 512,
            seed: 42,
            use_gpu: false,
            cancel: Arc::new(AtomicBool::new(false)),
        }
    }
}

pub trait ModelAdapter: Send + Sync {
    fn name(&self) -> String;
    fn generate_stream(
        &self,
        prompt: &str,
        options: InferenceOptions,
        tx: tokio::sync::mpsc::Sender<String>,
    ) -> Result<(), String>;
}

pub struct LoadedLocalModel {
    pub name: String,
    pub file_path: PathBuf,
}

impl LoadedLocalModel {
    pub fn new(name: String, file_path: PathBuf) -> Self {
        Self { name, file_path }
    }

    /// The tokenizer must be stored next to the model file as `tokenizer.json`.
    pub fn tokenizer_path(&self) -> Result<PathBuf, String> {
        let parent = self.file_path.parent().ok_or_else(|| {
            format!(
                "Model path has no parent folder: {}",
                self.file_path.display()
            )
        })?;
        let path = parent.join(downloader::TOKENIZER_FILE_NAME);
        if path.is_file() {
            return Ok(path);
        }
        // A tokenizer.json in the models folder also applies to a model in a subfolder.
        if let Some(models_folder) = parent.parent() {
            let in_models_folder = models_folder.join(downloader::TOKENIZER_FILE_NAME);
            if in_models_folder.is_file() {
                return Ok(in_models_folder);
            }
        }
        Err(format!(
            "Tokenizer file not found at {}. Put tokenizer.json next to the GGUF file or in the models folder.",
            path.display()
        ))
    }
}

impl ModelAdapter for LoadedLocalModel {
    fn name(&self) -> String {
        self.name.clone()
    }

    fn generate_stream(
        &self,
        prompt: &str,
        options: InferenceOptions,
        tx: tokio::sync::mpsc::Sender<String>,
    ) -> Result<(), String> {
        if !self.file_path.is_file() {
            return Err(format!(
                "Model file not found: {}. Download it first with 'download <model_id>'.",
                self.file_path.display()
            ));
        }

        let tokenizer_path = self.tokenizer_path()?;
        let tokenizer = tokenizers::Tokenizer::from_file(&tokenizer_path)
            .map_err(|e| format!("Failed to load tokenizer {}: {e}", tokenizer_path.display()))?;

        let formatted =
            ArchitectureTemplate::format_prompt(&self.name, &options.system_prompt, prompt);
        let encoding = tokenizer
            .encode(formatted.as_str(), true)
            .map_err(|e| format!("Failed to tokenize prompt: {e}"))?;
        let prompt_tokens: Vec<u32> = encoding.get_ids().to_vec();
        if prompt_tokens.is_empty() {
            return Err("The prompt produced no tokens.".to_string());
        }
        if prompt_tokens.len() >= MAX_CONTEXT_TOKENS {
            return Err(format!(
                "Prompt is too long: {} tokens. The context limit is {} tokens including the reply.",
                prompt_tokens.len(),
                MAX_CONTEXT_TOKENS
            ));
        }
        let max_new_tokens = options
            .max_tokens
            .min(MAX_CONTEXT_TOKENS - prompt_tokens.len());
        if max_new_tokens == 0 {
            return Err(format!(
                "No space left for a reply: the prompt uses {} of {} context tokens.",
                prompt_tokens.len(),
                MAX_CONTEXT_TOKENS
            ));
        }

        let mut engine = LocalCandleEngine::load_gguf_model(&self.file_path, options.use_gpu)?;

        let mut logits_processor = LogitsProcessor::new(
            options.seed,
            options.temperature.map(|t| t as f64),
            options.top_p.map(|p| p as f64),
        );

        let mut eos_tokens: Vec<u32> = EOS_TOKEN_NAMES
            .iter()
            .filter_map(|token| tokenizer.token_to_id(token))
            .collect();
        if eos_tokens.is_empty() {
            eos_tokens.extend_from_slice(&FALLBACK_EOS_TOKENS);
        }

        // Prefill the whole prompt in one forward pass. This fills the model KV cache.
        let mut logits = forward_logits(&mut engine, &prompt_tokens, 0)?;
        let mut index_pos = prompt_tokens.len();

        let mut generated: Vec<u32> = Vec::new();
        let mut emitted = String::new();

        for _ in 0..max_new_tokens {
            if options.cancel.load(Ordering::Relaxed) {
                break;
            }
            let next_token = logits_processor
                .sample(&logits)
                .map_err(|e| format!("Token sampling failed: {e}"))?;
            if eos_tokens.contains(&next_token) {
                break;
            }
            generated.push(next_token);

            let decoded = tokenizer
                .decode(&generated, true)
                .map_err(|e| format!("Failed to decode token: {e}"))?;
            if decoded.len() > emitted.len() && decoded.starts_with(&emitted) {
                let piece = decoded[emitted.len()..].to_string();
                emitted = decoded;
                if !piece.is_empty() && tx.blocking_send(piece).is_err() {
                    // The UI stopped listening; stop generating.
                    break;
                }
            }

            if generated.len() >= max_new_tokens || options.cancel.load(Ordering::Relaxed) {
                break;
            }

            // Feed only the new token; the KV cache holds the earlier tokens.
            logits = forward_logits(&mut engine, &[next_token], index_pos)?;
            index_pos += 1;
        }

        Ok(())
    }
}

fn forward_logits(
    engine: &mut LocalCandleEngine,
    tokens: &[u32],
    index_pos: usize,
) -> Result<Tensor, String> {
    let input = Tensor::new(tokens, &engine.device)
        .map_err(|e| format!("Could not build input tensor: {e}"))?
        .unsqueeze(0)
        .map_err(|e| format!("Could not reshape input tensor: {e}"))?;
    let logits = engine
        .model_weights
        .forward(&input, index_pos)
        .map_err(|e| format!("Model forward pass failed: {e}"))?;
    logits
        .squeeze(0)
        .map_err(|e| format!("Could not squeeze logits: {e}"))?
        .to_dtype(DType::F32)
        .map_err(|e| format!("Could not convert logits to f32: {e}"))
}

#[derive(Deserialize, Debug, Clone)]
pub struct HFModelInfo {
    #[serde(rename = "modelId")]
    pub model_id: String,
    pub downloads: Option<i32>,
    pub likes: Option<i32>,
}

pub fn search_huggingface_models(query: String, tx: Sender<Vec<HFModelInfo>>) {
    std::thread::spawn(move || {
        let url = format!(
            "https://huggingface.co{}&sort=downloads&direction=-1&limit=5",
            query
        );
        let client = reqwest::blocking::Client::builder()
            .user_agent("AI-Hub-Desktop-App")
            .build();
        if let Ok(client_ok) = client {
            if let Ok(response) = client_ok.get(&url).send() {
                if let Ok(models) = response.json::<Vec<HFModelInfo>>() {
                    let _ = tx.send(models);
                }
            }
        }
    });
}

/// GGUF loader family, chosen from the `general.architecture` metadata.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GgufArchitecture {
    /// Dense Llama models (Llama 1, 2, 3, 3.1, 3.2).
    Llama,
    /// Dense Qwen2 and Qwen2.5 models.
    Qwen2,
}

/// Pick the GGUF loader for an architecture name from the GGUF metadata.
/// An empty name uses the Llama loader, which was the only loader before.
pub fn select_gguf_architecture(architecture: Option<&str>) -> Result<GgufArchitecture, String> {
    let name = architecture.unwrap_or_default().trim().to_lowercase();
    match name.as_str() {
        "" | "llama" => Ok(GgufArchitecture::Llama),
        "qwen2" => Ok(GgufArchitecture::Qwen2),
        other => Err(format!(
            "Unsupported GGUF architecture '{other}'. This app loads Llama (llama) and Qwen2/Qwen2.5 (qwen2) GGUF files. Use the Ollama app for other models."
        )),
    }
}

/// Loaded model weights for one of the supported GGUF architectures.
pub enum LocalModelWeights {
    Llama(LlamaWeights),
    Qwen2(Qwen2Weights),
}

impl LocalModelWeights {
    pub fn forward(&mut self, input: &Tensor, index_pos: usize) -> candle_core::Result<Tensor> {
        match self {
            Self::Llama(weights) => weights.forward(input, index_pos),
            Self::Qwen2(weights) => weights.forward(input, index_pos),
        }
    }
}

pub struct LocalCandleEngine {
    pub model_weights: LocalModelWeights,
    pub device: Device,
}

#[cfg(feature = "cuda")]
fn select_device(use_gpu: bool) -> Result<Device, String> {
    if use_gpu {
        Device::new_cuda(0).map_err(|e| {
            format!(
                "CUDA device initialization failed: {e}. Disable GPU acceleration or fix the CUDA setup."
            )
        })
    } else {
        Ok(Device::Cpu)
    }
}

#[cfg(not(feature = "cuda"))]
fn select_device(use_gpu: bool) -> Result<Device, String> {
    if use_gpu {
        Err(
            "GPU acceleration was requested, but this build has no CUDA support. Rebuild with the 'cuda' feature."
                .to_string(),
        )
    } else {
        Ok(Device::Cpu)
    }
}

impl LocalCandleEngine {
    pub fn load_gguf_model<P: AsRef<Path>>(file_path: P, use_gpu: bool) -> Result<Self, String> {
        let device = select_device(use_gpu)?;
        let mut file = std::fs::File::open(file_path.as_ref())
            .map_err(|e| format!("Could not open model file: {e}"))?;
        let model_content =
            gguf_file::Content::read(&mut file).map_err(|e| format!("GGUF read error: {e}"))?;
        let architecture = match model_content.metadata.get("general.architecture") {
            Some(gguf_file::Value::String(name)) => Some(name.as_str()),
            _ => None,
        };
        let model_weights = match select_gguf_architecture(architecture)? {
            GgufArchitecture::Llama => LlamaWeights::from_gguf(model_content, &mut file, &device)
                .map(LocalModelWeights::Llama),
            GgufArchitecture::Qwen2 => Qwen2Weights::from_gguf(model_content, &mut file, &device)
                .map(LocalModelWeights::Qwen2),
        }
        .map_err(|e| format!("Model load failed: {e}"))?;
        Ok(Self {
            model_weights,
            device,
        })
    }
}

pub struct ArchitectureTemplate;

impl ArchitectureTemplate {
    /// Format a user query with the prompt template of the selected model family.
    pub fn format_prompt(model_id: &str, system_prompt: &str, user_query: &str) -> String {
        let name = model_id.to_lowercase();
        if name.contains("llama") {
            format!(
                "<|start_header_id|>system<|end_header_id|>\n\n{}<|eot_id|><|start_header_id|>user<|end_header_id|>\n\n{}<|eot_id|><|start_header_id|>assistant<|end_header_id|>\n\n",
                system_prompt, user_query
            )
        } else if name.contains("qwen") {
            // ChatML format, used by Qwen models.
            format!(
                "<|im_start|>system\n{}<|im_end|>\n<|im_start|>user\n{}<|im_end|>\n<|im_start|>assistant\n",
                system_prompt, user_query
            )
        } else if name.contains("mistral") {
            format!("<s>[INST] {} \n\n {} [/INST]", system_prompt, user_query)
        } else if name.contains("phi") {
            format!(
                "<|system|>\n{}<|end|>\n<|user|>\n{}<|end|>\n<|assistant|>\n",
                system_prompt, user_query
            )
        } else {
            format!(
                "System: {}\nUser: {}\nAssistant:",
                system_prompt, user_query
            )
        }
    }
}

pub struct HermesAgentAdapter {
    pub session_id: String,
    pub environment_path: PathBuf,
}

impl HermesAgentAdapter {
    pub fn new(environment_path: PathBuf) -> Self {
        Self {
            session_id: "hermes-core-secure-sandbox".to_string(),
            environment_path,
        }
    }
}

impl ModelAdapter for HermesAgentAdapter {
    fn name(&self) -> String {
        "NousResearch-Hermes-Agent-Core".to_string()
    }

    fn generate_stream(
        &self,
        prompt: &str,
        _options: InferenceOptions,
        tx: tokio::sync::mpsc::Sender<String>,
    ) -> Result<(), String> {
        let _ = &self.environment_path;
        let mut child = std::process::Command::new("hermes")
            .arg("chat")
            .arg("--prompt")
            .arg(prompt)
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .map_err(|e| {
                if e.kind() == std::io::ErrorKind::NotFound {
                    "The 'hermes' executable was not found in PATH. Install Hermes or add it to PATH and try again.".to_string()
                } else {
                    format!("Could not start 'hermes chat': {e}")
                }
            })?;

        if let Some(stdout) = child.stdout.take() {
            let mut reader = std::io::BufReader::new(stdout);
            let mut buffer = [0u8; 512];
            loop {
                let count = reader
                    .read(&mut buffer)
                    .map_err(|e| format!("Could not read hermes output: {e}"))?;
                if count == 0 {
                    break;
                }
                let text = String::from_utf8_lossy(&buffer[..count]).into_owned();
                if tx.blocking_send(text).is_err() {
                    break;
                }
            }
        }
        let status = child
            .wait()
            .map_err(|e| format!("Could not wait for hermes process: {e}"))?;
        if !status.success() {
            return Err(format!("hermes chat exited with status {status}"));
        }
        Ok(())
    }
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct McpServerTool {
    pub server_name: String,
    pub tool_name: String,
    pub description: String,
}

pub struct HermesProcessController;

impl HermesProcessController {
    /// Start `hermes gateway start` as a child process owned by this app.
    pub fn start_gateway() -> Result<std::process::Child, String> {
        std::process::Command::new("hermes")
            .arg("gateway")
            .arg("start")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .map_err(|e| {
                if e.kind() == std::io::ErrorKind::NotFound {
                    "The 'hermes' executable was not found in PATH. Install Hermes or add it to PATH and try again.".to_string()
                } else {
                    format!("Could not start 'hermes gateway start': {e}")
                }
            })
    }

    /// Stop only the gateway child process that this app started.
    pub fn stop_gateway(child: &mut std::process::Child) -> Result<(), String> {
        match child.try_wait() {
            Ok(Some(_status)) => return Ok(()),
            Ok(None) => {}
            Err(e) => return Err(format!("Could not check gateway process state: {e}")),
        }
        child
            .kill()
            .map_err(|e| format!("Could not stop the Hermes gateway process: {e}"))?;
        let _ = child.wait();
        Ok(())
    }

    /// Static sample list for the UI demo. No MCP server is contacted, and these tools are not active.
    pub fn get_sample_mcp_tools() -> Vec<McpServerTool> {
        vec![
            McpServerTool {
                server_name: "sample-server".to_string(),
                tool_name: "desktop_screenshot".to_string(),
                description: "Sample entry: takes a screenshot. Not connected.".to_string(),
            },
            McpServerTool {
                server_name: "sample-server".to_string(),
                tool_name: "session_recall".to_string(),
                description: "Sample entry: searches session history. Not connected.".to_string(),
            },
            McpServerTool {
                server_name: "sample-server".to_string(),
                tool_name: "file_write".to_string(),
                description: "Sample entry: writes a file. Not connected.".to_string(),
            },
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_llama_prompt() {
        let prompt = ArchitectureTemplate::format_prompt("Llama-3.2-1B-Instruct", "Sys", "Hi");
        assert_eq!(
            prompt,
            "<|start_header_id|>system<|end_header_id|>\n\nSys<|eot_id|><|start_header_id|>user<|end_header_id|>\n\nHi<|eot_id|><|start_header_id|>assistant<|end_header_id|>\n\n"
        );
    }

    #[test]
    fn formats_llama_prompt_for_lowercase_name() {
        let prompt = ArchitectureTemplate::format_prompt("llama3.1", "Sys", "Hi");
        assert!(prompt.starts_with("<|start_header_id|>system<|end_header_id|>"));
        assert!(prompt.ends_with("<|start_header_id|>assistant<|end_header_id|>\n\n"));
    }

    #[test]
    fn formats_qwen_prompt() {
        let prompt =
            ArchitectureTemplate::format_prompt("Qwen3-Coder-30B-A3B-Instruct", "Sys", "Hi");
        assert_eq!(
            prompt,
            "<|im_start|>system\nSys<|im_end|>\n<|im_start|>user\nHi<|im_end|>\n<|im_start|>assistant\n"
        );
        let lower = ArchitectureTemplate::format_prompt("qwen2.5-coder:7b", "Sys", "Hi");
        assert_eq!(lower, prompt);
    }

    #[test]
    fn selects_gguf_loader_by_architecture() {
        assert_eq!(
            select_gguf_architecture(Some("llama")).unwrap(),
            GgufArchitecture::Llama
        );
        assert_eq!(
            select_gguf_architecture(Some("Qwen2")).unwrap(),
            GgufArchitecture::Qwen2
        );
        // Older GGUF files without the architecture key use the Llama loader.
        assert_eq!(
            select_gguf_architecture(None).unwrap(),
            GgufArchitecture::Llama
        );
    }

    #[test]
    fn rejects_unsupported_gguf_architecture() {
        let error = select_gguf_architecture(Some("qwen3moe")).unwrap_err();
        assert!(error.contains("qwen3moe"));
        assert!(error.contains("Ollama"));
    }

    #[test]
    fn formats_mistral_prompt() {
        let prompt = ArchitectureTemplate::format_prompt("Mistral-7B-Instruct", "Sys", "Hi");
        assert_eq!(prompt, "<s>[INST] Sys \n\n Hi [/INST]");
    }

    #[test]
    fn formats_phi_prompt() {
        let prompt = ArchitectureTemplate::format_prompt("Phi-3-mini", "Sys", "Hi");
        assert_eq!(
            prompt,
            "<|system|>\nSys<|end|>\n<|user|>\nHi<|end|>\n<|assistant|>\n"
        );
    }

    #[test]
    fn formats_default_prompt() {
        let prompt = ArchitectureTemplate::format_prompt("UnknownModel", "Sys", "Hi");
        assert_eq!(prompt, "System: Sys\nUser: Hi\nAssistant:");
    }

    #[test]
    fn sample_mcp_tools_are_labelled_as_samples() {
        let tools = HermesProcessController::get_sample_mcp_tools();
        assert!(!tools.is_empty());
        assert!(tools.iter().all(|t| t.server_name == "sample-server"));
        assert!(tools
            .iter()
            .all(|t| t.description.contains("Not connected")));
    }
}

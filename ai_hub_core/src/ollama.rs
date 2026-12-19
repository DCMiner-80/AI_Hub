use std::io::{BufRead, BufReader};
use std::sync::atomic::Ordering;
use std::time::Duration;

use serde_json::{json, Value};

use crate::{InferenceOptions, ModelAdapter};

/// Default address of the local Ollama server.
pub const DEFAULT_BASE_URL: &str = "http://127.0.0.1:11434";

/// One model installed in the Ollama app.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OllamaModel {
    /// Ollama model name, for example `qwen3-coder:latest`.
    pub name: String,
    pub size_bytes: u64,
}

/// Turn an `OLLAMA_HOST` value into a base URL. Empty or missing values use the default.
pub fn resolve_base_url(raw: Option<&str>) -> String {
    match raw.map(|s| s.trim()).filter(|s| !s.is_empty()) {
        Some(value) => {
            let trimmed = value.trim_end_matches('/');
            if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
                trimmed.to_string()
            } else {
                format!("http://{trimmed}")
            }
        }
        None => DEFAULT_BASE_URL.to_string(),
    }
}

/// Base URL of the Ollama server. Reads `OLLAMA_HOST`, then uses the default.
pub fn base_url() -> String {
    resolve_base_url(std::env::var("OLLAMA_HOST").ok().as_deref())
}

/// Parse the JSON body of `GET /api/tags`.
pub fn parse_tags_json(text: &str) -> Result<Vec<OllamaModel>, String> {
    let value: Value =
        serde_json::from_str(text).map_err(|e| format!("Ollama returned invalid JSON: {e}"))?;
    let list = value
        .get("models")
        .and_then(|v| v.as_array())
        .ok_or_else(|| "Ollama response has no 'models' list.".to_string())?;
    let mut models = Vec::new();
    for item in list {
        let Some(name) = item.get("name").and_then(|v| v.as_str()) else {
            continue;
        };
        if name.trim().is_empty() {
            continue;
        }
        let size_bytes = item.get("size").and_then(|v| v.as_u64()).unwrap_or(0);
        models.push(OllamaModel {
            name: name.to_string(),
            size_bytes,
        });
    }
    models.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(models)
}

/// Parse one line of a streamed `POST /api/chat` answer. Returns the text piece and the done flag.
pub fn parse_chat_line(line: &str) -> Result<(String, bool), String> {
    let value: Value =
        serde_json::from_str(line).map_err(|e| format!("Ollama returned invalid JSON: {e}"))?;
    if let Some(error) = value.get("error").and_then(|v| v.as_str()) {
        return Err(format!("Ollama error: {error}"));
    }
    let done = value.get("done").and_then(|v| v.as_bool()).unwrap_or(false);
    let content = value
        .get("message")
        .and_then(|m| m.get("content"))
        .and_then(|c| c.as_str())
        .unwrap_or("")
        .to_string();
    Ok((content, done))
}

/// List the models installed in the Ollama app. Returns an error when Ollama does not answer.
pub fn list_models(base_url: &str) -> Result<Vec<OllamaModel>, String> {
    let client = reqwest::blocking::Client::builder()
        .connect_timeout(Duration::from_secs(2))
        .timeout(Duration::from_secs(5))
        .build()
        .map_err(|e| format!("Could not create HTTP client: {e}"))?;
    let url = format!("{base_url}/api/tags");
    let response = client.get(&url).send().map_err(|e| {
        format!(
            "Ollama is not reachable at {base_url}. Open the Ollama app and press Rescan. ({e})"
        )
    })?;
    let status = response.status();
    let text = response
        .text()
        .map_err(|e| format!("Could not read the Ollama model list: {e}"))?;
    if !status.is_success() {
        return Err(format!(
            "Ollama refused the model list request ({status}): {}",
            text.trim()
        ));
    }
    parse_tags_json(&text)
}

/// Runs a model that is installed in the Ollama app through its HTTP chat API.
pub struct OllamaModelAdapter {
    pub model: String,
    pub base_url: String,
}

impl OllamaModelAdapter {
    pub fn new(model: String) -> Self {
        Self {
            model,
            base_url: base_url(),
        }
    }
}

impl ModelAdapter for OllamaModelAdapter {
    fn name(&self) -> String {
        format!("ollama:{}", self.model)
    }

    fn generate_stream(
        &self,
        prompt: &str,
        options: InferenceOptions,
        tx: tokio::sync::mpsc::Sender<String>,
    ) -> Result<(), String> {
        let client = reqwest::blocking::Client::builder()
            .connect_timeout(Duration::from_secs(5))
            .build()
            .map_err(|e| format!("Could not create HTTP client: {e}"))?;

        let mut messages = Vec::new();
        if !options.system_prompt.trim().is_empty() {
            messages.push(json!({"role": "system", "content": options.system_prompt}));
        }
        messages.push(json!({"role": "user", "content": prompt}));

        let mut request_options = serde_json::Map::new();
        if let Some(temperature) = options.temperature {
            request_options.insert("temperature".to_string(), json!(temperature));
        }
        if let Some(top_p) = options.top_p {
            request_options.insert("top_p".to_string(), json!(top_p));
        }
        request_options.insert("num_predict".to_string(), json!(options.max_tokens));
        request_options.insert("seed".to_string(), json!(options.seed));

        let body = json!({
            "model": self.model,
            "messages": messages,
            "stream": true,
            "options": request_options,
        });
        let url = format!("{}/api/chat", self.base_url);
        let response = client.post(&url).json(&body).send().map_err(|e| {
            format!(
                "Could not reach Ollama at {}. Start the Ollama app and try again. ({e})",
                self.base_url
            )
        })?;
        if !response.status().is_success() {
            let status = response.status();
            let text = response.text().unwrap_or_default();
            return Err(format!(
                "Ollama refused the chat request ({status}): {}",
                text.trim()
            ));
        }

        let reader = BufReader::new(response);
        for line in reader.lines() {
            if options.cancel.load(Ordering::Relaxed) {
                break;
            }
            let line = line.map_err(|e| format!("Could not read the Ollama response: {e}"))?;
            if line.trim().is_empty() {
                continue;
            }
            let (content, done) = parse_chat_line(&line)?;
            if !content.is_empty() && tx.blocking_send(content).is_err() {
                break;
            }
            if done {
                break;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_ollama_base_url() {
        assert_eq!(resolve_base_url(None), DEFAULT_BASE_URL);
        assert_eq!(resolve_base_url(Some("")), DEFAULT_BASE_URL);
        assert_eq!(
            resolve_base_url(Some("localhost:11434")),
            "http://localhost:11434"
        );
        assert_eq!(
            resolve_base_url(Some("http://10.0.0.2:11434/")),
            "http://10.0.0.2:11434"
        );
    }

    #[test]
    fn parses_ollama_tags() {
        let body = r#"{
            "models": [
                {"name": "qwen3-coder:latest", "model": "qwen3-coder:latest", "size": 19000000000},
                {"name": "llama3.1:latest", "size": 4900000000},
                {"name": "", "size": 1}
            ]
        }"#;
        let models = parse_tags_json(body).unwrap();
        assert_eq!(models.len(), 2);
        assert_eq!(models[0].name, "llama3.1:latest");
        assert_eq!(models[0].size_bytes, 4900000000);
        assert_eq!(models[1].name, "qwen3-coder:latest");
        assert!(parse_tags_json("not json").is_err());
        assert!(parse_tags_json(r#"{"models": "bad"}"#).is_err());
    }

    #[test]
    fn parses_ollama_chat_lines() {
        let (content, done) = parse_chat_line(
            r#"{"message": {"role": "assistant", "content": "Hel"}, "done": false}"#,
        )
        .unwrap();
        assert_eq!(content, "Hel");
        assert!(!done);
        let (content, done) =
            parse_chat_line(r#"{"message": {"role": "assistant", "content": ""}, "done": true}"#)
                .unwrap();
        assert_eq!(content, "");
        assert!(done);
        let error = parse_chat_line(r#"{"error": "model not found"}"#).unwrap_err();
        assert!(error.contains("model not found"));
    }
}

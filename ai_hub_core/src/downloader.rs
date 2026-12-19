use reqwest::blocking::Client;
use reqwest::header::{ACCEPT_RANGES, CONTENT_RANGE, RANGE};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::cmp::min;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

/// File name of the GGUF model inside a model folder.
pub const MODEL_FILE_NAME: &str = "model.gguf";
/// File name of the tokenizer stored next to the GGUF file.
pub const TOKENIZER_FILE_NAME: &str = "tokenizer.json";
/// Manifest bundled into the binary, so it works when the app runs outside the repo folder.
pub const EMBEDDED_MANIFEST: &str = include_str!("../../models_manifest.json");

const PARALLEL_THRESHOLD_BYTES: u64 = 4 * 1024 * 1024;
const DEFAULT_CONCURRENCY: usize = 4;

#[derive(Debug, Serialize, Deserialize, Clone, PartialEq)]
pub struct ModelEntry {
    pub id: String,
    pub name: String,
    pub url: String,
    pub size_bytes: u64,
    pub sha256: String,
    #[serde(default)]
    pub tokenizer_url: Option<String>,
    #[serde(default)]
    pub tokenizer_size_bytes: Option<u64>,
    #[serde(default)]
    pub tokenizer_sha256: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct ModelsManifest {
    pub models: Vec<ModelEntry>,
}

impl ModelsManifest {
    pub fn from_json(json: &str) -> Result<Self, String> {
        serde_json::from_str(json).map_err(|e| format!("Invalid models manifest JSON: {e}"))
    }

    /// Read and parse a manifest file. Returns an error if the file is missing or invalid.
    pub fn from_file<P: AsRef<Path>>(path: P) -> Result<Self, String> {
        let path = path.as_ref();
        let text = fs::read_to_string(path)
            .map_err(|e| format!("Could not read models manifest {}: {e}", path.display()))?;
        Self::from_json(&text)
    }

    /// Parse the manifest that was compiled into the binary.
    pub fn embedded() -> Self {
        Self::from_json(EMBEDDED_MANIFEST).expect("embedded models_manifest.json must be valid")
    }

    /// Use the manifest file if it exists and is valid, otherwise use the embedded manifest.
    pub fn load_or_embedded<P: AsRef<Path>>(path: P) -> Self {
        Self::from_file(path).unwrap_or_else(|_| Self::embedded())
    }

    pub fn find(&self, model_id: &str) -> Option<&ModelEntry> {
        self.models.iter().find(|m| m.id == model_id)
    }
}

/// Folder for one model: `<models_dir>/<model_id>/`.
pub fn model_dir(models_dir: &Path, model_id: &str) -> PathBuf {
    models_dir.join(model_id)
}

/// Path to the GGUF file for a model.
pub fn model_file_path(models_dir: &Path, model_id: &str) -> PathBuf {
    model_dir(models_dir, model_id).join(MODEL_FILE_NAME)
}

/// Path to the tokenizer file for a model.
pub fn tokenizer_file_path(models_dir: &Path, model_id: &str) -> PathBuf {
    model_dir(models_dir, model_id).join(TOKENIZER_FILE_NAME)
}

pub type ProgressCb = dyn Fn(u64, u64) + Send + Sync + 'static;

/// True only when the server explicitly advertises byte range support.
pub fn header_supports_ranges(accept_ranges: Option<&str>) -> bool {
    match accept_ranges {
        None => false,
        Some(value) => value
            .split(',')
            .any(|part| part.trim().eq_ignore_ascii_case("bytes")),
    }
}

/// Parse the start offset from a `Content-Range: bytes start-end/total` header.
pub fn content_range_start(content_range: Option<&str>) -> Option<u64> {
    let rest = content_range?.trim().strip_prefix("bytes ")?;
    let (range_part, _total) = rest.split_once('/')?;
    let (start, _end) = range_part.split_once('-')?;
    start.trim().parse::<u64>().ok()
}

/// True when a `Content-Range` header states exactly `bytes start-end/...`.
pub fn content_range_matches(content_range: Option<&str>, start: u64, end: u64) -> bool {
    let Some(rest) = content_range.and_then(|v| v.trim().strip_prefix("bytes ")) else {
        return false;
    };
    let Some((range_part, _total)) = rest.split_once('/') else {
        return false;
    };
    let Some((s, e)) = range_part.split_once('-') else {
        return false;
    };
    let (Ok(s), Ok(e)) = (s.trim().parse::<u64>(), e.trim().parse::<u64>()) else {
        return false;
    };
    s == start && e == end
}

/// Compute the SHA-256 hash of a file as lowercase hex.
pub fn sha256_file(path: &Path) -> Result<String, String> {
    let mut file =
        File::open(path).map_err(|e| format!("Could not open {}: {e}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let count = file
            .read(&mut buffer)
            .map_err(|e| format!("Could not read {}: {e}", path.display()))?;
        if count == 0 {
            break;
        }
        hasher.update(&buffer[..count]);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

/// Check that a file exists, has the expected size in bytes, and has the expected SHA-256 hash.
pub fn verify_file(path: &Path, expected_size: u64, expected_sha256: &str) -> Result<(), String> {
    let metadata =
        fs::metadata(path).map_err(|e| format!("Missing file {}: {e}", path.display()))?;
    if !metadata.is_file() {
        return Err(format!("{} is not a regular file", path.display()));
    }
    let actual_size = metadata.len();
    if actual_size != expected_size {
        return Err(format!(
            "Size mismatch for {}: expected {} bytes, found {} bytes",
            path.display(),
            expected_size,
            actual_size
        ));
    }
    let actual_hash = sha256_file(path)?;
    if !actual_hash.eq_ignore_ascii_case(expected_sha256) {
        return Err(format!(
            "SHA-256 mismatch for {}: expected {}, found {}",
            path.display(),
            expected_sha256.to_lowercase(),
            actual_hash
        ));
    }
    Ok(())
}

/// Verify that the downloaded GGUF file (and tokenizer, when listed in the manifest) exist and
/// match the size and SHA-256 hash recorded in the manifest. Returns the GGUF path.
pub fn verify_local_model(models_dir: &Path, entry: &ModelEntry) -> Result<PathBuf, String> {
    let gguf_path = model_file_path(models_dir, &entry.id);
    verify_file(&gguf_path, entry.size_bytes, &entry.sha256)?;
    if let (Some(_url), Some(size), Some(hash)) = (
        &entry.tokenizer_url,
        entry.tokenizer_size_bytes,
        &entry.tokenizer_sha256,
    ) {
        let tokenizer_path = tokenizer_file_path(models_dir, &entry.id);
        verify_file(&tokenizer_path, size, hash)?;
    }
    Ok(gguf_path)
}

/// A model found in the local models folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalModel {
    pub id: String,
    pub gguf_path: PathBuf,
    pub size_bytes: u64,
    pub has_tokenizer: bool,
    pub in_manifest: bool,
    /// `Some(true)` when the file size equals the manifest size, `Some(false)` when it differs,
    /// and `None` when the model is not listed in the manifest.
    pub size_matches_manifest: Option<bool>,
}

impl LocalModel {
    /// A local model can run when its tokenizer exists and its size does not contradict the manifest.
    pub fn ready(&self) -> bool {
        self.has_tokenizer && self.size_matches_manifest != Some(false)
    }
}

/// Find the GGUF file in one model folder. Prefer `model.gguf`, then any other `*.gguf` file.
fn find_gguf_in_dir(dir: &Path) -> Option<PathBuf> {
    let standard = dir.join(MODEL_FILE_NAME);
    if standard.is_file() {
        return Some(standard);
    }
    let entries = fs::read_dir(dir).ok()?;
    let mut candidates: Vec<PathBuf> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_file())
        .filter(|path| {
            path.extension()
                .and_then(|ext| ext.to_str())
                .map(|ext| ext.eq_ignore_ascii_case("gguf"))
                .unwrap_or(false)
        })
        .collect();
    candidates.sort();
    candidates.into_iter().next()
}

/// True when the file name ends with `.gguf` (case does not matter).
fn is_gguf_file(path: &Path) -> bool {
    path.is_file()
        && path
            .extension()
            .and_then(|ext| ext.to_str())
            .map(|ext| ext.eq_ignore_ascii_case("gguf"))
            .unwrap_or(false)
}

/// True when `tokenizer.json` sits next to the GGUF file, or in one of the scanned models folders.
fn has_tokenizer_for(gguf_path: &Path, models_dirs: &[PathBuf]) -> bool {
    let next_to_file = gguf_path
        .parent()
        .map(|parent| parent.join(TOKENIZER_FILE_NAME).is_file())
        .unwrap_or(false);
    next_to_file
        || models_dirs
            .iter()
            .any(|dir| dir.join(TOKENIZER_FILE_NAME).is_file())
}

/// Scan `<models_dir>/<model_id>/` folders and top-level `*.gguf` files in one models folder.
/// The tokenizer must be `tokenizer.json` next to the GGUF file (or in the models folder),
/// as `LoadedLocalModel` expects.
pub fn discover_local_models(models_dir: &Path, manifest: &ModelsManifest) -> Vec<LocalModel> {
    discover_local_models_in(std::slice::from_ref(&models_dir.to_path_buf()), manifest)
}

/// Scan several models folders, for example the app data folder and the `models` folder next
/// to the executable. A `tokenizer.json` in any scanned folder applies to models in that folder
/// or in its subfolders. A model id found in more than one folder is listed once.
pub fn discover_local_models_in(
    models_dirs: &[PathBuf],
    manifest: &ModelsManifest,
) -> Vec<LocalModel> {
    let mut models: Vec<LocalModel> = Vec::new();
    let mut push_model = |id: String, gguf_path: PathBuf| {
        if models.iter().any(|model| model.id == id) {
            return;
        }
        let size_bytes = fs::metadata(&gguf_path).map(|m| m.len()).unwrap_or(0);
        let has_tokenizer = has_tokenizer_for(&gguf_path, models_dirs);
        let manifest_entry = manifest.find(&id);
        models.push(LocalModel {
            in_manifest: manifest_entry.is_some(),
            size_matches_manifest: manifest_entry.map(|entry| entry.size_bytes == size_bytes),
            id,
            gguf_path,
            size_bytes,
            has_tokenizer,
        });
    };
    for models_dir in models_dirs {
        let Ok(entries) = fs::read_dir(models_dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                let Some(id) = path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .map(|name| name.to_string())
                else {
                    continue;
                };
                let Some(gguf_path) = find_gguf_in_dir(&path) else {
                    continue;
                };
                push_model(id, gguf_path);
            } else if is_gguf_file(&path) {
                // A GGUF file placed directly in the models folder, for example `llama3.1.gguf`.
                let Some(stem) = path
                    .file_stem()
                    .and_then(|name| name.to_str())
                    .map(|name| name.to_string())
                else {
                    continue;
                };
                push_model(stem, path);
            }
        }
    }
    models.sort_by(|a, b| a.id.to_lowercase().cmp(&b.id.to_lowercase()));
    models
}

enum ParallelError {
    RangeIgnored,
    Message(String),
}

fn download_parallel(
    client: &Client,
    url: &str,
    tmp_path: &Path,
    total_size: u64,
    progress_cb: Arc<ProgressCb>,
    base_progress: u64,
    grand_total: u64,
    concurrency: usize,
) -> Result<(), ParallelError> {
    let file = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(tmp_path)
        .map_err(|e| {
            ParallelError::Message(format!("Could not create {}: {e}", tmp_path.display()))
        })?;
    file.set_len(total_size).map_err(|e| {
        ParallelError::Message(format!("Could not size {}: {e}", tmp_path.display()))
    })?;
    drop(file);

    let chunk_size = total_size.div_ceil(concurrency as u64);
    let shared_progress = Arc::new(Mutex::new(0u64));
    let range_ignored = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let mut handles = Vec::new();

    for index in 0..concurrency as u64 {
        let start = index * chunk_size;
        if start >= total_size {
            break;
        }
        let end = min(start + chunk_size, total_size) - 1;
        let client = client.clone();
        let tmp_path = tmp_path.to_path_buf();
        let url = url.to_string();
        let progress_cb = progress_cb.clone();
        let shared_progress = shared_progress.clone();
        let range_ignored = range_ignored.clone();

        handles.push(thread::spawn(move || -> Result<(), ParallelError> {
            let range_header = format!("bytes={}-{}", start, end);
            let mut response = client
                .get(&url)
                .header(RANGE, range_header)
                .send()
                .map_err(|e| ParallelError::Message(format!("Range request failed: {e}")))?;
            let status = response.status();
            let content_range = response
                .headers()
                .get(CONTENT_RANGE)
                .and_then(|v| v.to_str().ok())
                .map(|s| s.to_string());
            if status.as_u16() == 200 {
                // Server ignored the Range header and sent the whole file.
                range_ignored.store(true, std::sync::atomic::Ordering::SeqCst);
                return Ok(());
            }
            if status.as_u16() != 206 || !content_range_matches(content_range.as_deref(), start, end) {
                return Err(ParallelError::Message(format!(
                    "Server returned an invalid range response for bytes {}-{}: status {}, Content-Range {:?}",
                    start, end, status, content_range
                )));
            }

            let mut file = OpenOptions::new()
                .write(true)
                .open(&tmp_path)
                .map_err(|e| ParallelError::Message(format!("Could not open {}: {e}", tmp_path.display())))?;
            file.seek(SeekFrom::Start(start))
                .map_err(|e| ParallelError::Message(format!("Could not seek {}: {e}", tmp_path.display())))?;

            let mut buffer = [0u8; 64 * 1024];
            let mut written = 0u64;
            let expected_chunk = end - start + 1;
            loop {
                let count = response
                    .read(&mut buffer)
                    .map_err(|e| ParallelError::Message(format!("Range read failed: {e}")))?;
                if count == 0 {
                    break;
                }
                if written + count as u64 > expected_chunk {
                    return Err(ParallelError::Message(
                        "Range response contained more bytes than requested".to_string(),
                    ));
                }
                file.write_all(&buffer[..count])
                    .map_err(|e| ParallelError::Message(format!("Write failed: {e}")))?;
                written += count as u64;
                let done = {
                    let mut guard = shared_progress.lock().unwrap();
                    *guard += count as u64;
                    *guard
                };
                (progress_cb)(base_progress + done, grand_total);
            }
            if written != expected_chunk {
                return Err(ParallelError::Message(format!(
                    "Range response for bytes {}-{} ended early: expected {} bytes, received {} bytes",
                    start, end, expected_chunk, written
                )));
            }
            Ok(())
        }));
    }

    let mut first_error: Option<String> = None;
    for handle in handles {
        match handle.join() {
            Ok(Ok(())) => {}
            Ok(Err(ParallelError::Message(message))) => {
                if first_error.is_none() {
                    first_error = Some(message);
                }
            }
            Ok(Err(ParallelError::RangeIgnored)) => {}
            Err(_) => {
                if first_error.is_none() {
                    first_error = Some("Range download thread panicked".to_string());
                }
            }
        }
    }
    if range_ignored.load(std::sync::atomic::Ordering::SeqCst) {
        return Err(ParallelError::RangeIgnored);
    }
    match first_error {
        Some(message) => Err(ParallelError::Message(message)),
        None => Ok(()),
    }
}

fn download_single_stream(
    client: &Client,
    url: &str,
    tmp_path: &Path,
    expected_size: u64,
    progress_cb: Arc<ProgressCb>,
    base_progress: u64,
    grand_total: u64,
    supports_range: bool,
) -> Result<(), String> {
    let mut downloaded = if tmp_path.exists() {
        tmp_path
            .metadata()
            .map_err(|e| format!("Could not read {}: {e}", tmp_path.display()))?
            .len()
    } else {
        0
    };
    if downloaded > expected_size {
        downloaded = 0;
    }
    if downloaded == expected_size && expected_size > 0 {
        // A previous run already fetched all bytes; verification happens after this call.
        (progress_cb)(base_progress + downloaded, grand_total);
        return Ok(());
    }

    let mut request = client.get(url);
    let try_resume = supports_range && downloaded > 0;
    if try_resume {
        request = request.header(RANGE, format!("bytes={}-", downloaded));
    }
    let mut response = request
        .send()
        .map_err(|e| format!("Download request failed for {url}: {e}"))?;
    let status = response.status();

    if status.as_u16() == 416 && try_resume && downloaded == expected_size {
        return Ok(());
    }

    let mut append = false;
    if try_resume {
        if status.as_u16() == 206 {
            let content_range = response
                .headers()
                .get(CONTENT_RANGE)
                .and_then(|v| v.to_str().ok())
                .map(|s| s.to_string());
            if content_range_start(content_range.as_deref()) == Some(downloaded) {
                append = true;
            } else {
                return Err(format!(
                    "Server returned an unexpected Content-Range for resume: {:?}",
                    content_range
                ));
            }
        } else if status.as_u16() == 200 {
            // Server ignored the Range header and sent the full file from byte 0.
            downloaded = 0;
            append = false;
        } else if !status.is_success() {
            return Err(format!("Download failed for {url}: HTTP status {status}"));
        }
    } else if !status.is_success() {
        return Err(format!("Download failed for {url}: HTTP status {status}"));
    }

    let mut file = if append {
        let mut file = OpenOptions::new()
            .write(true)
            .open(tmp_path)
            .map_err(|e| format!("Could not open {}: {e}", tmp_path.display()))?;
        file.seek(SeekFrom::Start(downloaded))
            .map_err(|e| format!("Could not seek {}: {e}", tmp_path.display()))?;
        file
    } else {
        downloaded = 0;
        OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(tmp_path)
            .map_err(|e| format!("Could not create {}: {e}", tmp_path.display()))?
    };

    let mut buffer = [0u8; 64 * 1024];
    loop {
        let count = response
            .read(&mut buffer)
            .map_err(|e| format!("Download read failed: {e}"))?;
        if count == 0 {
            break;
        }
        file.write_all(&buffer[..count])
            .map_err(|e| format!("Write failed for {}: {e}", tmp_path.display()))?;
        downloaded += count as u64;
        (progress_cb)(base_progress + downloaded, grand_total);
    }
    file.flush()
        .map_err(|e| format!("Flush failed for {}: {e}", tmp_path.display()))?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn download_file(
    client: &Client,
    url: &str,
    tmp_path: &Path,
    expected_size: u64,
    progress_cb: Arc<ProgressCb>,
    base_progress: u64,
    grand_total: u64,
    concurrency: usize,
) -> Result<(), String> {
    let supports_range = match client.head(url).send() {
        Ok(head) if head.status().is_success() => {
            let accept_ranges = head
                .headers()
                .get(ACCEPT_RANGES)
                .and_then(|v| v.to_str().ok())
                .map(|s| s.to_string());
            header_supports_ranges(accept_ranges.as_deref())
        }
        _ => false,
    };

    if supports_range && expected_size > PARALLEL_THRESHOLD_BYTES && concurrency > 1 {
        match download_parallel(
            client,
            url,
            tmp_path,
            expected_size,
            progress_cb.clone(),
            base_progress,
            grand_total,
            concurrency,
        ) {
            Ok(()) => return Ok(()),
            Err(ParallelError::RangeIgnored) => {
                // Fall back to one stream. The partial parallel file is truncated there.
            }
            Err(ParallelError::Message(message)) => {
                let _ = fs::remove_file(tmp_path);
                return Err(message);
            }
        }
    }

    download_single_stream(
        client,
        url,
        tmp_path,
        expected_size,
        progress_cb,
        base_progress,
        grand_total,
        supports_range,
    )
}

/// Download a model and its tokenizer into `<dest_dir>/<model_id>/`.
/// The files are verified against the manifest size and SHA-256 hash before they are accepted.
pub fn download_and_extract_model(
    manifest: &ModelsManifest,
    model_id: &str,
    dest_dir: &Path,
    progress_cb: Arc<ProgressCb>,
) -> Result<(), String> {
    let entry = manifest
        .find(model_id)
        .ok_or_else(|| format!("Model '{model_id}' was not found in the manifest"))?;
    let client = Client::builder()
        .user_agent("AI-Hub-Desktop-App")
        .timeout(Duration::from_secs(600))
        .build()
        .map_err(|e| format!("Could not create HTTP client: {e}"))?;

    let dir = model_dir(dest_dir, &entry.id);
    fs::create_dir_all(&dir)
        .map_err(|e| format!("Could not create model folder {}: {e}", dir.display()))?;

    let grand_total = entry.size_bytes + entry.tokenizer_size_bytes.unwrap_or(0);

    let tmp_model = dir.join(format!("{MODEL_FILE_NAME}.download"));
    download_file(
        &client,
        &entry.url,
        &tmp_model,
        entry.size_bytes,
        progress_cb.clone(),
        0,
        grand_total,
        DEFAULT_CONCURRENCY,
    )?;
    if let Err(error) = verify_file(&tmp_model, entry.size_bytes, &entry.sha256) {
        let _ = fs::remove_file(&tmp_model);
        return Err(format!(
            "Download verification failed for '{}': {error}. The bad file was deleted.",
            entry.id
        ));
    }
    let final_model = model_file_path(dest_dir, &entry.id);
    let _ = fs::remove_file(&final_model);
    fs::rename(&tmp_model, &final_model).map_err(|e| {
        format!(
            "Could not move model file to {}: {e}",
            final_model.display()
        )
    })?;

    if let (Some(tokenizer_url), Some(tokenizer_size), Some(tokenizer_sha256)) = (
        &entry.tokenizer_url,
        entry.tokenizer_size_bytes,
        &entry.tokenizer_sha256,
    ) {
        let tmp_tokenizer = dir.join(format!("{TOKENIZER_FILE_NAME}.download"));
        download_file(
            &client,
            tokenizer_url,
            &tmp_tokenizer,
            tokenizer_size,
            progress_cb.clone(),
            entry.size_bytes,
            grand_total,
            1,
        )?;
        if let Err(error) = verify_file(&tmp_tokenizer, tokenizer_size, tokenizer_sha256) {
            let _ = fs::remove_file(&tmp_tokenizer);
            return Err(format!(
                "Tokenizer verification failed for '{}': {error}. The bad file was deleted.",
                entry.id
            ));
        }
        let final_tokenizer = tokenizer_file_path(dest_dir, &entry.id);
        let _ = fs::remove_file(&final_tokenizer);
        fs::rename(&tmp_tokenizer, &final_tokenizer).map_err(|e| {
            format!(
                "Could not move tokenizer file to {}: {e}",
                final_tokenizer.display()
            )
        })?;
    }

    (progress_cb)(grand_total, grand_total);
    Ok(())
}

pub fn list_models(manifest: &ModelsManifest) -> Vec<ModelEntry> {
    manifest.models.clone()
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE_MANIFEST: &str = r#"{
        "models": [
            {
                "id": "Test-Model",
                "name": "Test Model",
                "url": "https://example.com/model.gguf",
                "size_bytes": 5,
                "sha256": "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
            }
        ]
    }"#;

    fn temp_path(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ai_hub_core_test_{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        dir.join(name)
    }

    #[test]
    fn parses_manifest_json() {
        let manifest = ModelsManifest::from_json(SAMPLE_MANIFEST).unwrap();
        assert_eq!(manifest.models.len(), 1);
        let entry = &manifest.models[0];
        assert_eq!(entry.id, "Test-Model");
        assert_eq!(entry.size_bytes, 5);
        assert_eq!(
            entry.sha256,
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert!(entry.tokenizer_url.is_none());
    }

    #[test]
    fn rejects_invalid_manifest_json() {
        assert!(ModelsManifest::from_json("not json").is_err());
        assert!(ModelsManifest::from_json(r#"{"models": [{"id": "x"}]}"#).is_err());
    }

    #[test]
    fn embedded_manifest_has_hash_and_size() {
        let manifest = ModelsManifest::embedded();
        assert!(!manifest.models.is_empty());
        for entry in &manifest.models {
            assert!(entry.url.starts_with("https://huggingface.co/"));
            assert!(entry.size_bytes > 0);
            assert_eq!(entry.sha256.len(), 64);
            assert!(entry.tokenizer_url.is_some());
            assert!(entry.tokenizer_size_bytes.unwrap_or(0) > 0);
            assert_eq!(entry.tokenizer_sha256.as_deref().unwrap_or("").len(), 64);
        }
    }

    #[test]
    fn verifies_size_and_sha256() {
        let path = temp_path("abc.bin");
        fs::write(&path, b"abc").unwrap();
        let expected_hash = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        assert!(verify_file(&path, 3, expected_hash).is_ok());
        assert!(verify_file(&path, 4, expected_hash).is_err());
        assert!(verify_file(
            &path,
            3,
            "0000000000000000000000000000000000000000000000000000000000000000"
        )
        .is_err());
        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn verify_local_model_checks_model_and_tokenizer() {
        let models_dir =
            std::env::temp_dir().join(format!("ai_hub_core_test_{}", uuid::Uuid::new_v4()));
        let entry = ModelEntry {
            id: "Test-Model".to_string(),
            name: "Test Model".to_string(),
            url: "https://example.com/model.gguf".to_string(),
            size_bytes: 3,
            sha256: "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad".to_string(),
            tokenizer_url: Some("https://example.com/tokenizer.json".to_string()),
            tokenizer_size_bytes: Some(3),
            tokenizer_sha256: Some(
                "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad".to_string(),
            ),
        };
        let dir = model_dir(&models_dir, &entry.id);
        fs::create_dir_all(&dir).unwrap();
        fs::write(model_file_path(&models_dir, &entry.id), b"abc").unwrap();
        assert!(verify_local_model(&models_dir, &entry).is_err());
        fs::write(tokenizer_file_path(&models_dir, &entry.id), b"abc").unwrap();
        let gguf = verify_local_model(&models_dir, &entry).unwrap();
        assert_eq!(gguf, model_file_path(&models_dir, &entry.id));
        fs::write(model_file_path(&models_dir, &entry.id), b"abd").unwrap();
        assert!(verify_local_model(&models_dir, &entry).is_err());
        let _ = fs::remove_dir_all(&models_dir);
    }

    #[test]
    fn discovers_local_models_in_models_folder() {
        let models_dir =
            std::env::temp_dir().join(format!("ai_hub_core_test_{}", uuid::Uuid::new_v4()));
        let manifest = ModelsManifest::from_json(SAMPLE_MANIFEST).unwrap();

        // Manifest model with the standard layout and a tokenizer.
        let manifest_dir = model_dir(&models_dir, "Test-Model");
        fs::create_dir_all(&manifest_dir).unwrap();
        fs::write(model_file_path(&models_dir, "Test-Model"), b"abcde").unwrap();
        fs::write(tokenizer_file_path(&models_dir, "Test-Model"), b"{}").unwrap();

        // Extra local model that is not in the manifest and uses a custom GGUF file name.
        let extra_dir = models_dir.join("My-Custom-Model");
        fs::create_dir_all(&extra_dir).unwrap();
        fs::write(extra_dir.join("custom-q4.gguf"), b"1234567").unwrap();

        // Folder without a GGUF file (for example, a half-finished download) must be skipped.
        let empty_dir = models_dir.join("No-Gguf");
        fs::create_dir_all(&empty_dir).unwrap();
        fs::write(empty_dir.join("model.gguf.download"), b"partial").unwrap();

        let models = discover_local_models(&models_dir, &manifest);
        assert_eq!(models.len(), 2);
        assert_eq!(models[0].id, "My-Custom-Model");
        assert!(models[0].in_manifest == false);
        assert_eq!(models[0].size_matches_manifest, None);
        assert_eq!(models[0].size_bytes, 7);
        assert!(!models[0].has_tokenizer);
        assert!(!models[0].ready());
        assert_eq!(models[0].gguf_path, extra_dir.join("custom-q4.gguf"));

        assert_eq!(models[1].id, "Test-Model");
        assert!(models[1].in_manifest);
        assert_eq!(models[1].size_matches_manifest, Some(true));
        assert!(models[1].has_tokenizer);
        assert!(models[1].ready());

        // A model whose size differs from the manifest is not ready.
        fs::write(model_file_path(&models_dir, "Test-Model"), b"abcdef").unwrap();
        let models = discover_local_models(&models_dir, &manifest);
        let test_model = models.iter().find(|m| m.id == "Test-Model").unwrap();
        assert_eq!(test_model.size_matches_manifest, Some(false));
        assert!(!test_model.ready());

        let _ = fs::remove_dir_all(&models_dir);
    }

    #[test]
    fn discovers_loose_gguf_files_and_tokenizer_in_models_folder() {
        let models_dir =
            std::env::temp_dir().join(format!("ai_hub_core_test_{}", uuid::Uuid::new_v4()));
        let manifest = ModelsManifest::from_json(SAMPLE_MANIFEST).unwrap();
        fs::create_dir_all(&models_dir).unwrap();

        // A GGUF file directly in the models folder, without any tokenizer.
        fs::write(models_dir.join("llama3.1.gguf"), b"1234").unwrap();
        let models = discover_local_models(&models_dir, &manifest);
        assert_eq!(models.len(), 1);
        assert_eq!(models[0].id, "llama3.1");
        assert_eq!(models[0].gguf_path, models_dir.join("llama3.1.gguf"));
        assert!(!models[0].has_tokenizer);
        assert!(!models[0].ready());

        // The tokenizer in the models folder applies to the loose GGUF file.
        fs::write(models_dir.join(TOKENIZER_FILE_NAME), b"{}").unwrap();
        let models = discover_local_models(&models_dir, &manifest);
        assert!(models[0].has_tokenizer);
        assert!(models[0].ready());

        // A second GGUF file in its own folder uses the tokenizer in the models folder too.
        let custom_dir = models_dir.join("Custom");
        fs::create_dir_all(&custom_dir).unwrap();
        fs::write(custom_dir.join("My-Model.GGUF"), b"12345").unwrap();
        let models = discover_local_models(&models_dir, &manifest);
        assert_eq!(models.len(), 2);
        let custom = models.iter().find(|m| m.id == "Custom").unwrap();
        assert!(custom.has_tokenizer);
        assert!(custom.ready());

        let _ = fs::remove_dir_all(&models_dir);
    }

    #[test]
    fn discovers_models_in_several_folders() {
        let base = std::env::temp_dir().join(format!("ai_hub_core_test_{}", uuid::Uuid::new_v4()));
        let app_dir = base.join("app_models");
        let app_dir_models = app_dir.join("models");
        let extra_dir = base.join("extra_models");
        let manifest = ModelsManifest::from_json(SAMPLE_MANIFEST).unwrap();
        fs::create_dir_all(&app_dir_models).unwrap();
        fs::create_dir_all(&extra_dir).unwrap();

        // The model and its tokenizer sit in the second folder only.
        fs::write(extra_dir.join("llama3.1.gguf"), b"1234").unwrap();
        fs::write(extra_dir.join(TOKENIZER_FILE_NAME), b"{}").unwrap();

        let models =
            discover_local_models_in(&[app_dir_models.clone(), extra_dir.clone()], &manifest);
        assert_eq!(models.len(), 1);
        assert_eq!(models[0].id, "llama3.1");
        assert_eq!(models[0].gguf_path, extra_dir.join("llama3.1.gguf"));
        assert!(models[0].has_tokenizer);
        assert!(models[0].ready());

        // The same model id in both folders is listed once, from the first folder.
        fs::write(app_dir_models.join("llama3.1.gguf"), b"1234").unwrap();
        fs::write(app_dir_models.join(TOKENIZER_FILE_NAME), b"{}").unwrap();
        let models = discover_local_models_in(&[app_dir_models, extra_dir], &manifest);
        assert_eq!(models.len(), 1);
        assert_eq!(
            models[0].gguf_path,
            app_dir.join("models").join("llama3.1.gguf")
        );

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn detects_range_support_from_accept_ranges() {
        assert!(header_supports_ranges(Some("bytes")));
        assert!(header_supports_ranges(Some("BYTES")));
        assert!(header_supports_ranges(Some("bytes, other")));
        assert!(!header_supports_ranges(Some("none")));
        assert!(!header_supports_ranges(Some("")));
        assert!(!header_supports_ranges(None));
    }

    #[test]
    fn matches_content_range_headers() {
        assert!(content_range_matches(Some("bytes 0-99/1000"), 0, 99));
        assert!(content_range_matches(Some("bytes 100-199/*"), 100, 199));
        assert!(!content_range_matches(Some("bytes 0-99/1000"), 1, 99));
        assert!(!content_range_matches(Some("bytes 0-99/1000"), 0, 98));
        assert!(!content_range_matches(Some("bytes */1000"), 0, 99));
        assert!(!content_range_matches(None, 0, 99));
        assert_eq!(content_range_start(Some("bytes 500-999/1000")), Some(500));
        assert_eq!(content_range_start(Some("bytes */1000")), None);
    }
}

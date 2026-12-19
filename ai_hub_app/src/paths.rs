use std::path::PathBuf;

pub const APP_DIR_NAME: &str = "AI_Hub";
pub const MANIFEST_FILE_NAME: &str = "models_manifest.json";

/// Per-user application data folder: `<data_dir>/AI_Hub`.
/// Falls back to LOCALAPPDATA and then the current folder only if the data folder is unavailable.
pub fn app_data_dir() -> PathBuf {
    dirs::data_dir()
        .or_else(|| std::env::var_os("LOCALAPPDATA").map(PathBuf::from))
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")))
        .join(APP_DIR_NAME)
}

pub fn models_dir() -> PathBuf {
    app_data_dir().join("models")
}

/// Models folders to scan. The app data models folder comes first. A `models` folder next to
/// the executable and in the current folder are scanned too when they exist, so models placed
/// beside the app (for example `Desktop\AI_Hub\models`) are found.
pub fn models_search_dirs() -> Vec<PathBuf> {
    let primary = models_dir();
    let mut dirs = vec![primary.clone()];
    let mut extras = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            extras.push(dir.join("models"));
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        extras.push(cwd.join("models"));
    }
    for dir in extras {
        if dir != primary && dir.is_dir() && !dirs.contains(&dir) {
            dirs.push(dir);
        }
    }
    dirs
}

pub fn sessions_dir() -> PathBuf {
    app_data_dir().join("sessions")
}

/// Find the manifest next to the executable or in the current folder.
/// If neither exists, the caller falls back to the copy compiled into the binary.
pub fn manifest_path() -> PathBuf {
    let mut candidates = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join(MANIFEST_FILE_NAME));
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(cwd.join(MANIFEST_FILE_NAME));
    }
    for candidate in &candidates {
        if candidate.is_file() {
            return candidate.clone();
        }
    }
    candidates
        .into_iter()
        .next()
        .unwrap_or_else(|| PathBuf::from(MANIFEST_FILE_NAME))
}

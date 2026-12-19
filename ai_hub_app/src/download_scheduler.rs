use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use ai_hub_core::downloader::ModelsManifest;

use crate::downloader_ui::{spawn_download, DownloadMsg};

pub struct DownloadScheduler {
    queue: Arc<Mutex<VecDeque<String>>>,
    manifest: PathBuf,
    dest_dir: PathBuf,
    tx_ui: Sender<DownloadMsg>,
}

impl DownloadScheduler {
    pub fn new(manifest: PathBuf, dest_dir: PathBuf, tx_ui: Sender<DownloadMsg>) -> Self {
        Self {
            queue: Arc::new(Mutex::new(VecDeque::new())),
            manifest,
            dest_dir,
            tx_ui,
        }
    }

    pub fn enqueue(&self, model_id: String) {
        let mut queue = self.queue.lock().unwrap();
        queue.push_back(model_id);
    }

    /// Start one background thread that drains the download queue.
    pub fn start(self: Arc<Self>) {
        let queue = self.queue.clone();
        let manifest = self.manifest.clone();
        let dest_dir = self.dest_dir.clone();
        let tx = self.tx_ui.clone();
        thread::spawn(move || loop {
            let next = {
                let mut guard = queue.lock().unwrap();
                guard.pop_front()
            };
            if let Some(model_id) = next {
                let manifest_struct = ModelsManifest::load_or_embedded(&manifest);
                spawn_download(manifest_struct, model_id, dest_dir.clone(), tx.clone());
                thread::sleep(Duration::from_secs(2));
            } else {
                thread::sleep(Duration::from_millis(500));
            }
        });
    }
}

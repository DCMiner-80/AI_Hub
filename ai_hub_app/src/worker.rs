use std::path::PathBuf;
use std::sync::Arc;

use ai_hub_core::{HermesAgentAdapter, InferenceOptions, LoadedLocalModel, ModelAdapter};

use crate::download_scheduler::DownloadScheduler;

pub enum UiMessage {
    GenerationDone {
        adapter: String,
        result: Result<(), String>,
    },
    Console(String),
}

pub struct TaskSender {
    pub tx: tokio::sync::mpsc::Sender<TaskRequest>,
}

pub enum TaskRequest {
    Prompt {
        model_id: String,
        /// GGUF file to run. `None` selects the Hermes agent adapter.
        model_path: Option<PathBuf>,
        prompt: String,
        options: InferenceOptions,
        tx: tokio::sync::mpsc::Sender<String>,
    },
    Download {
        model_id: String,
    },
}

/// Background worker loop. It runs prompts on the selected model and
/// queues download requests for the download scheduler.
pub async fn run_worker_loop(
    mut task_rx: tokio::sync::mpsc::Receiver<TaskRequest>,
    ui_tx: tokio::sync::mpsc::Sender<UiMessage>,
    hermes_base_dir: PathBuf,
    scheduler: Arc<DownloadScheduler>,
) {
    while let Some(task) = task_rx.recv().await {
        match task {
            TaskRequest::Prompt {
                model_id,
                model_path,
                prompt,
                options,
                tx,
            } => {
                let adapter: Arc<dyn ModelAdapter> = match model_path {
                    Some(path) => Arc::new(LoadedLocalModel::new(model_id, path)),
                    None => Arc::new(HermesAgentAdapter::new(hermes_base_dir.clone())),
                };
                let adapter_name = adapter.name();
                let ui_tx_done = ui_tx.clone();
                tokio::task::spawn_blocking(move || {
                    let result = adapter.generate_stream(&prompt, options, tx);
                    let _ = ui_tx_done.blocking_send(UiMessage::GenerationDone {
                        adapter: adapter_name,
                        result,
                    });
                });
            }
            TaskRequest::Download { model_id } => {
                scheduler.enqueue(model_id.clone());
                let _ = ui_tx
                    .send(UiMessage::Console(format!(
                        "Queued download for '{model_id}'. Progress is shown in the Download panel."
                    )))
                    .await;
            }
        }
    }
}

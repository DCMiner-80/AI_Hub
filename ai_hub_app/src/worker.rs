use std::sync::Arc;

use ai_hub_core::{InferenceOptions, ModelAdapter};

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
        adapter_index: usize,
        prompt: String,
        options: InferenceOptions,
        tx: tokio::sync::mpsc::Sender<String>,
    },
    Download {
        model_id: String,
    },
}

/// Background worker loop. It runs prompts on the selected model adapter and
/// queues download requests for the download scheduler.
pub async fn run_worker_loop(
    mut task_rx: tokio::sync::mpsc::Receiver<TaskRequest>,
    ui_tx: tokio::sync::mpsc::Sender<UiMessage>,
    adapters: Vec<Arc<dyn ModelAdapter>>,
    scheduler: Arc<DownloadScheduler>,
) {
    while let Some(task) = task_rx.recv().await {
        match task {
            TaskRequest::Prompt {
                adapter_index,
                prompt,
                options,
                tx,
            } => {
                let Some(adapter) = adapters.get(adapter_index).cloned() else {
                    let _ = ui_tx
                        .send(UiMessage::GenerationDone {
                            adapter: "unknown".to_string(),
                            result: Err(format!(
                                "Selected model index {adapter_index} does not exist."
                            )),
                        })
                        .await;
                    continue;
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

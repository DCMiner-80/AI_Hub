use std::sync::Arc;

mod download_scheduler;
mod downloader_ui;
mod paths;
mod ui;
mod ui_downloads;
mod worker;

use crate::ui::AppState;

impl eframe::App for AppState {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        crate::ui::ui_update(self, ctx);
    }
}

fn main() -> eframe::Result<()> {
    let manifest_path = paths::manifest_path();
    let models_dir = paths::models_dir();
    let _ = std::fs::create_dir_all(&models_dir);
    let _ = std::fs::create_dir_all(paths::sessions_dir());

    let cuda_available = ai_hub_core::CUDA_FEATURE_ENABLED;

    // Background Tokio runtime for the worker loop.
    let rt = tokio::runtime::Runtime::new().expect("Failed to create Tokio runtime");

    let (task_tx, task_rx) = tokio::sync::mpsc::channel(64);
    let (ui_tx, ui_rx) = tokio::sync::mpsc::channel(64);

    // Download scheduler: drains the queue and sends progress to the download panel.
    let (dl_tx, dl_rx) = std::sync::mpsc::channel();
    let scheduler = Arc::new(crate::download_scheduler::DownloadScheduler::new(
        manifest_path.clone(),
        models_dir.clone(),
        dl_tx,
    ));
    scheduler.clone().start();

    let hermes_base_dir = paths::app_data_dir().join("hermes");
    let worker_scheduler = scheduler.clone();
    rt.spawn(async move {
        crate::worker::run_worker_loop(task_rx, ui_tx, hermes_base_dir, worker_scheduler).await;
    });

    let mut native_options = eframe::NativeOptions::default();
    native_options.viewport =
        egui::ViewportBuilder::default().with_inner_size(egui::vec2(1024.0, 768.0));

    eframe::run_native(
        "AI Hub - Desktop Model Downloader & Chat",
        native_options,
        Box::new(move |_cc| {
            let wrapped_sender = crate::worker::TaskSender { tx: task_tx };
            let mut app_instance = AppState::new(
                manifest_path.clone(),
                models_dir.clone(),
                wrapped_sender,
                ui_rx,
                cuda_available,
            );
            app_instance.downloads_panel = Some(crate::ui_downloads::DownloadsPanel::new(
                manifest_path.clone(),
                models_dir.clone(),
                dl_rx,
                scheduler.clone(),
            ));
            Ok(Box::new(app_instance))
        }),
    )
}

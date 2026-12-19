use std::path::PathBuf;
use std::sync::mpsc::Receiver;
use std::sync::Arc;

use ai_hub_core::downloader::{verify_local_model, ModelsManifest};

use crate::download_scheduler::DownloadScheduler;
use crate::downloader_ui::DownloadMsg;
use crate::ui::{render_download_progress_bar, DownloadProgress};

pub struct DownloadsPanel {
    pub manifest_path: PathBuf,
    pub models_dir: PathBuf,
    pub rx: Option<Receiver<DownloadMsg>>,
    pub progress: Option<(u64, u64)>,
    pub downloading_id: Option<String>,
    pub scheduler: Option<Arc<DownloadScheduler>>,
    pub status: Option<(bool, String)>,
}

impl DownloadsPanel {
    pub fn new(
        manifest_path: PathBuf,
        models_dir: PathBuf,
        rx: Receiver<DownloadMsg>,
        scheduler: Arc<DownloadScheduler>,
    ) -> Self {
        Self {
            manifest_path,
            models_dir,
            rx: Some(rx),
            progress: None,
            downloading_id: None,
            scheduler: Some(scheduler),
            status: None,
        }
    }

    pub fn poll(&mut self) {
        if let Some(ref rx) = self.rx {
            while let Ok(msg) = rx.try_recv() {
                match msg {
                    DownloadMsg::Progress {
                        id,
                        downloaded,
                        total,
                    } => {
                        self.downloading_id = Some(id);
                        self.progress = Some((downloaded, total));
                    }
                    DownloadMsg::Done { id, ok } => {
                        self.progress = None;
                        self.downloading_id = None;
                        match ok {
                            Ok(()) => {
                                self.status =
                                    Some((true, format!("Download finished and verified: {id}")));
                            }
                            Err(error) => {
                                self.status = Some((false, format!("Download failed: {error}")));
                            }
                        }
                    }
                }
            }
        }
    }

    pub fn ui(&mut self, ui: &mut egui::Ui, app_state: &mut crate::ui::AppState) {
        ui.vertical(|ui| {
            ui.heading("Configuration & Deployment Hub");
            ui.separator();

            // Hermes gateway control
            ui.group(|ui| {
                ui.heading("🌐 Hermes Messaging Gateway");
                ui.small("Starts 'hermes gateway start' as a child process of this app.");
                ui.add_space(4.0);

                let old_value = app_state.gateway_active;
                let mut new_value = old_value;
                if ui
                    .checkbox(&mut new_value, "Run Hermes gateway process")
                    .changed()
                {
                    if new_value && !old_value {
                        match ai_hub_core::HermesProcessController::start_gateway() {
                            Ok(child) => {
                                let pid = child.id();
                                app_state.gateway_process = Some(child);
                                app_state.gateway_active = true;
                                app_state.append_console(&format!(
                                    "\n[GATEWAY] Started 'hermes gateway start' (process id {pid}).\n"
                                ));
                            }
                            Err(error) => {
                                app_state.gateway_process = None;
                                app_state.gateway_active = false;
                                app_state
                                    .append_console(&format!("\n[GATEWAY ERROR] {error}\n"));
                            }
                        }
                    } else if !new_value && old_value {
                        let outcome = match app_state.gateway_process.as_mut() {
                            Some(child) => {
                                ai_hub_core::HermesProcessController::stop_gateway(child)
                            }
                            None => Ok(()),
                        };
                        app_state.gateway_process = None;
                        app_state.gateway_active = false;
                        match outcome {
                            Ok(()) => app_state.append_console(
                                "\n[GATEWAY] Stopped the gateway process started by this app.\n",
                            ),
                            Err(error) => app_state
                                .append_console(&format!("\n[GATEWAY ERROR] {error}\n")),
                        }
                    }
                }

                if app_state.gateway_active {
                    let pid = app_state
                        .gateway_process
                        .as_ref()
                        .map(|child| child.id().to_string())
                        .unwrap_or_else(|| "unknown".to_string());
                    ui.colored_label(
                        egui::Color32::from_rgb(0, 200, 0),
                        format!("● Gateway process running (process id {pid})."),
                    );
                } else {
                    ui.weak("○ Gateway process is not running.");
                }
            });

            ui.add_space(10.0);

            // Static sample MCP tool list
            ui.group(|ui| {
                ui.heading("🔌 Sample MCP Tool List (Demo Only)");
                ui.small(
                    "Static sample entries for layout only. No MCP server is connected or contacted.",
                );
                ui.add_space(6.0);
                let tools = ai_hub_core::HermesProcessController::get_sample_mcp_tools();
                egui::ScrollArea::vertical()
                    .id_source("mcp_sample_scroll")
                    .max_height(120.0)
                    .show(ui, |ui| {
                        for tool in tools {
                            ui.horizontal(|ui| {
                                ui.colored_label(
                                    egui::Color32::from_rgb(0, 160, 220),
                                    format!("[{}]", tool.server_name),
                                );
                                ui.strong(format!(" {} ", tool.tool_name));
                                ui.weak(format!("- {}", tool.description));
                            });
                            ui.separator();
                        }
                    });
            });

            ui.add_space(10.0);

            ui.horizontal(|ui| {
                ui.label("Models Path:");
                ui.label(
                    egui::RichText::new(self.models_dir.to_string_lossy())
                        .color(egui::Color32::from_rgb(0, 200, 0)),
                );
            });

            ui.add_space(10.0);

            if let Some((downloaded, total)) = self.progress {
                let id = self
                    .downloading_id
                    .clone()
                    .unwrap_or_else(|| "Unknown".to_string());
                let progress_struct = DownloadProgress {
                    file_name: id,
                    bytes_downloaded: downloaded,
                    total_bytes: total,
                    speed_mbps: 0.0,
                };
                render_download_progress_bar(ui, &progress_struct);
            }

            if let Some((ok, message)) = &self.status {
                let color = if *ok {
                    egui::Color32::from_rgb(0, 200, 0)
                } else {
                    egui::Color32::from_rgb(220, 60, 60)
                };
                ui.colored_label(color, message);
                ui.add_space(6.0);
            }

            ui.add_space(6.0);
            ui.heading("Available Models");
            ui.small("Downloads are checked against the size and SHA-256 hash in the manifest.");
            ui.add_space(4.0);

            let manifest = ModelsManifest::load_or_embedded(&self.manifest_path);
            for model in manifest.models {
                ui.group(|ui| {
                    ui.label(format!("• {} ({})", model.id, model.name));
                    ui.small(format!(
                        "{:.1} MB, sha256 {}...",
                        model.size_bytes as f64 / (1024.0 * 1024.0),
                        &model.sha256[..model.sha256.len().min(12)]
                    ));
                    ui.horizontal(|ui| {
                        let verified = verify_local_model(&self.models_dir, &model);
                        match &verified {
                            Ok(_) => {
                                ui.colored_label(
                                    egui::Color32::from_rgb(0, 200, 0),
                                    "Verified locally (size and SHA-256 match)",
                                );
                            }
                            Err(reason) => {
                                ui.weak(format!("Not ready: {reason}"));
                            }
                        }
                        if ui.button("⚡ Verify / Download").clicked() {
                            let formatted_prompt =
                                ai_hub_core::ArchitectureTemplate::format_prompt(
                                    &model.id,
                                    &app_state.system_prompt,
                                    "Hello!",
                                );
                            match verified {
                                Ok(path) => {
                                    app_state.append_console(&format!(
                                        "\n[VERIFIED] {} is ready at {}.\nFormatted prompt sample:\n--------------------\n{}\n--------------------\n",
                                        model.id,
                                        path.to_string_lossy(),
                                        formatted_prompt
                                    ));
                                }
                                Err(reason) => {
                                    app_state.append_console(&format!(
                                        "\n[DOWNLOAD QUEUED] {} is not ready ({reason}).\nFormatted prompt sample:\n--------------------\n{}\n--------------------\n",
                                        model.id, formatted_prompt
                                    ));
                                    if let Some(scheduler) = &self.scheduler {
                                        scheduler.enqueue(model.id.clone());
                                    } else {
                                        app_state.append_console(
                                            "\n[ERROR] Download scheduler is not available.\n",
                                        );
                                    }
                                }
                            }
                        }
                    });
                });
            }
        });
    }
}

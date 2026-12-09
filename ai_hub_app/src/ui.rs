use crate::ui_downloads::DownloadsPanel;
use crate::worker::{TaskSender, UiMessage};
use ai_hub_core::ModelAdapter;
use eframe::egui;
use std::sync::Arc;
use std::sync::{mpsc, Mutex};

#[allow(dead_code)]
pub struct AppState {
    pub system_prompt: String,
    pub temperature: f64,
    pub top_p: f64,
    pub inference_receiver: Option<tokio::sync::mpsc::Receiver<String>>,
    pub adapters: Vec<Arc<dyn ModelAdapter>>,
    pub selected: Option<String>,
    pub agent_run_approved: bool,
    pub is_generating: bool,

    pub prompt: String,
    pub output: String,
    pub full_target_response: String,
    pub stream_index: usize,
    pub task_tx: TaskSender,
    pub ui_rx: Mutex<Option<tokio::sync::mpsc::Receiver<UiMessage>>>,
    pub use_directml: bool,
    pub downloads_panel: Option<DownloadsPanel>,
    pub show_downloads: bool,
    pub gateway_active: bool,
    pub gateway_process: Option<std::process::Child>,

    // ? Persistent Key history & HF Searching State mappings
    pub prompt_history: Vec<String>,
    pub history_index: Option<usize>,
    pub hf_search_query: String,
    pub hf_search_receiver: Option<mpsc::Receiver<Result<Vec<ai_hub_core::HFModelInfo>, String>>>,
    pub search_in_progress: bool,
    pub light_theme: bool,
}

impl AppState {
    pub fn new(
        adapters: Vec<Arc<dyn ModelAdapter>>,
        task_tx: TaskSender,
        ui_rx: tokio::sync::mpsc::Receiver<UiMessage>,
        use_directml: bool,
    ) -> Self {
        // Attempt to read terminal command history log context from disk if present
        let local_dir = dirs::data_local_dir().unwrap_or_else(|| std::path::PathBuf::from("."));
        let history_path = local_dir.join("AI_Hub_App").join("history.json");
        let loaded_history = std::fs::read_to_string(history_path)
            .ok()
            .and_then(|s| serde_json::from_str::<Vec<String>>(&s).ok())
            .unwrap_or_default();

        Self {
            system_prompt: "You are a helpful AI assistant.".to_string(),
            temperature: 0.7,
            top_p: 0.9,
            inference_receiver: None,
            adapters,
            selected: Some("hermes-agent-autonomous-loop".to_string()),
            agent_run_approved: false,
            is_generating: false,

            prompt: String::new(),
            output: String::new(),
            full_target_response: String::new(),
            stream_index: 0,
            task_tx,
            ui_rx: Mutex::new(Some(ui_rx)),
            use_directml,
            gateway_active: false,
            gateway_process: None,
            downloads_panel: None,
            show_downloads: true,
            prompt_history: loaded_history,
            history_index: None,
            hf_search_query: String::new(),
            hf_search_receiver: None,
            search_in_progress: false,
            light_theme: false,
        }
    }
}

pub fn ui_update(app: &mut AppState, ctx: &egui::Context) {
    // 1. TOP GLOBAL TASKBAR MENU CONTROL PANEL
    egui::TopBottomPanel::top("global_taskbar_menu").show(ctx, |ui| {
        egui::menu::bar(ui, |ui| {
            ui.menu_button("📁 File", |ui| {
                if ui.button("📁 Models Directory Picker").clicked() {
                    if let Some(path) = rfd::FileDialog::new().pick_folder() {
                        if let Some(panel) = &mut app.downloads_panel {
                            panel.models_dir = path;
                        }
                    }
                    ui.close_menu();
                }
                ui.separator();
                if ui.button("❌ Close Application").clicked() {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            });

            ui.menu_button("🌐 Gateway Deployments", |ui| {
                let old_status = app.gateway_active;
                if ui.checkbox(&mut app.gateway_active, "Telegram/Discord Bot Broadcast").changed() {
                    if app.gateway_active != old_status {
                        app.gateway_process = ai_hub_core::HermesProcessController::toggle_gateway(app.gateway_active);
                        app.output.clear();
                        app.stream_index = 0;
                        if app.gateway_active {
                            app.full_target_response = "\n>>> [TASKBAR ACTION] LIVE DEPLOYMENT LAUNCHED\n>>> Subprocess command executed natively over remote webhook servers.\n".to_string();
                        } else {
                            app.full_target_response = "\n>>> [TASKBAR ACTION] BROADCAST SUSPENDED\n>>> Process trees safely context shifted to offline.\n".to_string();
                        }
                    }
                }
            });

            ui.menu_button("⚙ Parameters & Tuning", |ui| {
                ui.horizontal(|ui| {
                    ui.label("Temp:");
                    ui.add(egui::Slider::new(&mut app.temperature, 0.0..=1.5).step_by(0.1));
                });
                ui.horizontal(|ui| {
                    ui.label("Top_P:");
                    ui.add(egui::Slider::new(&mut app.top_p, 0.0..=1.0).step_by(0.05));
                });
                ui.separator();
                ui.checkbox(&mut app.use_directml, "⚡ GPU Acceleration (CUDA/DirectML)");
            });

            ui.menu_button("🔌 Model Context Protocol", |ui| {
                ui.label(egui::RichText::new("Active Tool Schema Registries:").strong());
                let tools = ai_hub_core::HermesProcessController::get_active_mcp_tools();
                for tool in tools {
                    ui.small(format!("• [{}]: {}", tool.server_name, tool.tool_name));
                }
            });

            ui.menu_button("🎨 Console System Themes", |ui| {
                if ui.button("🟢 Onyx Cyber Matrix").clicked() {
                    let mut visuals = egui::Visuals::dark();
                    visuals.override_text_color = Some(egui::Color32::from_rgb(0, 255, 0));
                    app.light_theme = false;
                    ctx.set_visuals(visuals);
                    ui.close_menu();
                }
                if ui.button("⚪ High-Contrast Light").clicked() {
                    app.light_theme = true;
                    ctx.set_visuals(egui::Visuals::light());
                    ui.close_menu();
                }
            });

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if app.gateway_active {
                    ui.colored_label(egui::Color32::from_rgb(0, 255, 0), "Gateway process active");
                } else {
                    ui.weak("Gateway offline");
                }
            });
        });
    });
    let mut visuals = if app.light_theme {
        egui::Visuals::light()
    } else {
        egui::Visuals::dark()
    };
    if !app.light_theme {
        visuals.widgets.noninteractive.bg_fill = egui::Color32::from_rgb(18, 24, 34);
        visuals.widgets.inactive.bg_fill = egui::Color32::from_rgb(31, 41, 55);
        visuals.widgets.hovered.bg_fill = egui::Color32::from_rgb(45, 59, 78);
        visuals.selection.bg_fill = egui::Color32::from_rgb(20, 125, 115);
        visuals.window_shadow.spread = 0.0;
    }
    ctx.set_visuals(visuals);

    // Live Typewriter Text Streamer
    if app.stream_index < app.full_target_response.chars().count() {
        let chars: Vec<char> = app.full_target_response.chars().collect();
        app.output.push(chars[app.stream_index]);
        app.stream_index += 1;
        ctx.request_repaint(); // Explicitly force frame repaint timer event
    }
    // Actively pump message queues from background parallel workers
    if let Some(panel) = &mut app.downloads_panel {
        panel.poll();
    }
    // Set up a standard channel to catch models returning from the background thread
    let hf_rx = app.hf_search_receiver.as_ref();

    // Check for search response data sent back from the background thread without locking the frame
    if let Some(receiver) = hf_rx {
        if let Ok(result) = receiver.try_recv() {
            app.search_in_progress = false;
            let found_models = match result {
                Ok(models) => models,
                Err(error) => {
                    app.output
                        .push_str(&format!("\nModel search failed: {}\n", error));
                    Vec::new()
                }
            };
            if found_models.is_empty() {
                app.output.push_str(
                    "\n>>> No matching models located on Hugging Face database repositories.\n",
                );
            } else {
                app.output
                    .push_str("\n>>> Top Matching Live Repositories Located:\n");
                for model in found_models {
                    let downloads_count = model.downloads.unwrap_or(0);
                    let likes_count = model.likes.unwrap_or(0);
                    app.output.push_str(&format!(
                        " 📦 {} | 📥 Downloads: {} | ❤️ Likes: {}\n",
                        model.model_id, downloads_count, likes_count
                    ));
                }
            }
        }
        if app.downloads_panel.is_none() {
            let mut custom_visuals = egui::Visuals::dark();
            custom_visuals.widgets.noninteractive.bg_fill = egui::Color32::from_rgb(20, 24, 30);
            custom_visuals.widgets.inactive.bg_fill = egui::Color32::from_rgb(30, 36, 44);
            custom_visuals.window_shadow.spread = 0.0;
            ctx.set_visuals(custom_visuals);
        }
    }

    let mut request_finished = false;
    if let Some(ref mut rx) = app.inference_receiver {
        let mut got_new_tokens = false;
        loop {
            match rx.try_recv() {
                Ok(token_fragment) => {
                    app.output.push_str(&token_fragment);
                    got_new_tokens = true;
                }
                Err(tokio::sync::mpsc::error::TryRecvError::Empty) => break,
                Err(tokio::sync::mpsc::error::TryRecvError::Disconnected) => {
                    request_finished = true;
                    break;
                }
            }
        }
        if got_new_tokens {
            ctx.request_repaint();
        }
    }

    if app.is_generating || app.search_in_progress {
        ctx.request_repaint_after(std::time::Duration::from_millis(100));
    }
    if request_finished {
        app.inference_receiver = None;
        app.is_generating = false;
    }

    let local = dirs::data_local_dir().unwrap_or_else(|| std::path::PathBuf::from("."));
    let app_dir = local.join("AI_Hub_App");
    std::fs::create_dir_all(&app_dir).ok();

    let manifest = app_dir.join("models_manifest.json");
    let models_dir = app_dir.join("models");
    std::fs::create_dir_all(&models_dir).ok();

    if app.downloads_panel.is_none() {
        let initial_json = r#"{
  "models": [
    {
      "id": "gpt2-small",
      "name": "GPT-2 Small Framework",
      "url": "https://githubusercontent.com",
      "size_bytes": 100,
      "sha256": "0000000000000000000000000000000000000000000000000000000000000000"
    }
  ]
}"#;
        std::fs::write(&manifest, initial_json).ok();

        let (tx, rx) = mpsc::channel();
        let scheduler = Arc::new(crate::download_scheduler::DownloadScheduler::new(
            manifest.clone(),
            models_dir.clone(),
            tx,
        ));
        scheduler.clone().start();
        app.downloads_panel = Some(DownloadsPanel::new(
            manifest,
            models_dir.clone(),
            rx,
            scheduler,
        ));
    }

    egui::SidePanel::left("left_panel").resizable(true).default_width(270.0).show(ctx, |ui| {
        ui.add_space(5.0);
        ui.heading("AI Hub");
        ui.separator();

        ui.checkbox(&mut app.show_downloads, "Show model downloads");
        ui.add_space(15.0);

        // ?? Live Hugging Face Repository Search Bar UI Block
        ui.label("Find open models");
        ui.text_edit_singleline(&mut app.hf_search_query);
        if ui.button("Search models").clicked() && !app.hf_search_query.trim().is_empty() && !app.search_in_progress {
            let (tx, rx) = mpsc::channel();
            ai_hub_core::search_huggingface_models(app.hf_search_query.trim().to_string(), tx);
            app.hf_search_receiver = Some(rx);
            app.search_in_progress = true;
            if app.search_in_progress {
                ui.horizontal(|ui| { ui.spinner(); ui.small("Searching model catalog..."); });
            }
        }

        ui.separator();
        ui.label("Available models");
        if app.search_in_progress {
            ui.horizontal(|ui| { ui.spinner(); ui.small("Searching model catalog..."); });
        }
        for a in &app.adapters {
            let info = a.info();
            let is_selected = app.selected.as_ref().map(|s| s == &info.id).unwrap_or(false);
            if ui.selectable_label(is_selected, format!("• {}", info.name)).clicked() {
                app.selected = Some(info.id.clone());
            }
        }
        
        ui.add_space(15.0);
        ui.separator();
        
        if app.selected.as_deref() == Some("hermes-agent-autonomous-loop") {
            ui.separator();
            ui.colored_label(egui::Color32::YELLOW, "Hermes agent runs the CLI installed on this computer.");
            ui.small("It may use tools enabled in that CLI. Review its permissions and avoid sending secrets.");
            ui.checkbox(&mut app.agent_run_approved, "Approve the next agent request");
        }

        ui.collapsing("Instructions and settings", |ui| {
            ui.label("System Prompt:");
            ui.text_edit_multiline(&mut app.system_prompt);
            
            ui.separator();
            
            ui.label(format!("Temperature: {:.2}", app.temperature));
            ui.add(egui::Slider::new(&mut app.temperature, 0.0..=1.5).show_value(false));
            
            ui.label(format!("Top-P: {:.2}", app.top_p));
            ui.add(egui::Slider::new(&mut app.top_p, 0.0..=1.0).show_value(false));
        });
    });

    if app.show_downloads {
        if let Some(mut panel) = app.downloads_panel.take() {
            egui::SidePanel::right("downloads_panel")
                .resizable(true)
                .default_width(360.0)
                .show(ctx, |ui| {
                    panel.ui(ui, app);
                });
            app.downloads_panel = Some(panel);
        }
    }

    egui::CentralPanel::default().show(ctx, |ui| {
        ui.horizontal(|ui| {
            ui.heading("Chat");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if app.is_generating { ui.spinner(); ui.label("Generating..."); }
                if ui.button("Clear chat").clicked() { app.output.clear(); }
            });
        });
        ui.separator();

        let layout_height = (ui.available_height() - 130.0).max(120.0);
        egui::ScrollArea::vertical().max_height(layout_height).stick_to_bottom(true).show(ui, |ui| {
            // ?? Upgraded Markdown view renderer with true syntax code block highlighting
            render_native_markdown(ui, &app.output);
        });

        ui.horizontal(|ui| {
            // ?? Intercept Keyboard Up/Down events for terminal cycling execution
            if ui.input(|i| i.key_pressed(egui::Key::ArrowUp)) && !app.prompt_history.is_empty() {
                let current_idx = app.history_index.unwrap_or(app.prompt_history.len());
                if current_idx > 0 {
                    let next_idx = current_idx - 1;
                    app.prompt = app.prompt_history[next_idx].clone();
                    app.history_index = Some(next_idx);
                }
            }
            if ui.input(|i| i.key_pressed(egui::Key::ArrowDown)) {
                if let Some(current_idx) = app.history_index {
                    if current_idx + 1 < app.prompt_history.len() {
                        let next_idx = current_idx + 1;
                        app.prompt = app.prompt_history[next_idx].clone();
                        app.history_index = Some(next_idx);
                    } else {
                        app.prompt.clear();
                        app.history_index = None;
                    }
                }
            }

            ui.add_sized(
                [ui.available_width() - 90.0, 88.0],
                egui::TextEdit::multiline(&mut app.prompt).desired_rows(3).hint_text("Ask a question or describe a task...")
            );

            if ui.add_enabled(!app.is_generating, egui::Button::new(if app.is_generating { "Working..." } else { "Send" })).clicked() {
                if !app.prompt.is_empty() {
                    // Update the prompt history array
                    app.prompt_history.push(app.prompt.clone());
                    app.history_index = None;

                    // Persist prompt cache history to disk layout
                    let history_file = app_dir.join("history.json");
                    if let Ok(serialized) = serde_json::to_string(&app.prompt_history) {
                        let _ = std::fs::write(history_file, serialized);
                    }

                    if let Some(model_id) = &app.selected {
                        if *model_id == "hermes-agent-autonomous-loop" && !app.agent_run_approved {
                            app.output.push_str("\n>>> Agent request blocked: approve this request in the left panel first.\n");
                        } else if let Some(adapter) = app.adapters.iter().find(|a| a.info().id == *model_id) {
                            if *model_id == "hermes-agent-autonomous-loop" {
                                app.agent_run_approved = false;
                            }
                            let (tx, rx) = tokio::sync::mpsc::channel(64);
                            let error_tx = tx.clone();
                            let adapter_clone = adapter.clone();
                            let prompt_clone = if *model_id == "hermes-agent-autonomous-loop" {
                                format!("System instructions:\n{}\n\nUser task:\n{}", app.system_prompt, app.prompt)
                            } else {
                                app.prompt.clone()
                            };
                            
                            let options = ai_hub_core::InferenceOptions { prompt: prompt_clone.clone(),
                                temperature: Some(app.temperature as f32),
                                top_p: Some(app.top_p as f32),
                                max_tokens: 256,
                            };

                            std::thread::spawn(move || {
                                if let Err(error) = adapter_clone.generate_stream(&prompt_clone, options, tx) {
                                    let _ = error_tx.blocking_send(format!("\n[Request failed] {}\n", error));
                                    eprintln!("Inference generation failure: {}", error);
                                }
                            });

                            app.output.push_str(&format!("\n\n### ?? Prompt:\n> {}\n\n", app.prompt));
                            app.prompt.clear();
                            app.is_generating = true;
                            app.inference_receiver = Some(rx);
                        }
                    }
                }
            }
        });
    });
}

fn render_native_markdown(ui: &mut eframe::egui::Ui, text: &str) {
    ui.vertical(|ui| {
        for line in text.lines() {
            if line.starts_with("# ") {
                ui.heading(line.trim_start_matches("# "));
            } else if line.starts_with("## ") {
                ui.label(
                    eframe::egui::RichText::new(line.trim_start_matches("## "))
                        .strong()
                        .size(18.0),
                );
            } else if line.starts_with("### ") {
                ui.label(
                    eframe::egui::RichText::new(line.trim_start_matches("### "))
                        .strong()
                        .size(15.0),
                );
            } else if line.starts_with("- ") || line.starts_with("* ") {
                ui.horizontal(|ui| {
                    ui.label("•");
                    ui.label(line.trim_start_matches("- ").trim_start_matches("* "));
                });
            } else if line.starts_with("` ") || line.starts_with("    ") {
                ui.label(eframe::egui::RichText::new(line).code());
            } else {
                ui.horizontal_wrapped(|ui| {
                    let mut current_line = line;
                    while let Some(start) = current_line.find("**") {
                        if let Some(end) = current_line[start + 2..].find("**") {
                            let end_idx = start + 2 + end;
                            ui.label(&current_line[..start]);
                            ui.label(
                                eframe::egui::RichText::new(&current_line[start + 2..end_idx])
                                    .strong(),
                            );
                            current_line = &current_line[end_idx + 2..];
                        } else {
                            break;
                        }
                    }
                    ui.label(current_line);
                });
            }
        }
    });
}

pub struct DownloadProgress {
    pub file_name: String,
    pub bytes_downloaded: u64,
    pub total_bytes: u64,
}

/// Task 2: Custom layout component rendering parallel multi-threaded progress tracking
pub fn render_download_progress_bar(ui: &mut egui::Ui, progress: &DownloadProgress) {
    ui.vertical(|ui| {
        ui.label(format!("Downloading: {}", progress.file_name));

        let progress_fraction = if progress.total_bytes > 0 {
            progress.bytes_downloaded as f32 / progress.total_bytes as f32
        } else {
            0.0
        };

        let progress_bar = egui::ProgressBar::new(progress_fraction)
            .text(format!(
                "{:.1} MB / {:.1} MB ({:.1}%)",
                progress.bytes_downloaded as f64 / 1_048_576.0,
                progress.total_bytes as f64 / 1_048_576.0,
                progress_fraction * 100.0
            ))
            .animate(true);

        ui.add(progress_bar);
        ui.add_space(4.0);
    });
}

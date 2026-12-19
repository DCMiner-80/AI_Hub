use crate::ui_downloads::DownloadsPanel;
use crate::worker::{PromptTarget, TaskRequest, TaskSender, UiMessage};
use ai_hub_core::downloader::{discover_local_models_in, LocalModel, ModelsManifest};
use ai_hub_core::ollama::{self, OllamaModel};
use ai_hub_core::session_manager::SessionManager;
use ai_hub_core::InferenceOptions;
use eframe::egui;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

/// Model id of the Hermes agent adapter. It is not a local GGUF model.
pub const HERMES_MODEL_ID: &str = "NousResearch-Hermes-Agent-Core";

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum MainTab {
    Chat,
    Models,
}

#[derive(Clone)]
pub struct DownloadProgress {
    pub file_name: String,
    pub bytes_downloaded: u64,
    pub total_bytes: u64,
    pub speed_mbps: f64,
}

pub fn render_download_progress_bar(ui: &mut egui::Ui, progress: &DownloadProgress) {
    ui.vertical(|ui| {
        ui.label(format!("File: {}", progress.file_name));
        let pct = if progress.total_bytes > 0 {
            progress.bytes_downloaded as f32 / progress.total_bytes as f32
        } else {
            0.0
        };
        ui.horizontal(|ui| {
            let bar_width = (ui.available_width() - 80.0).max(80.0);
            ui.add(
                egui::ProgressBar::new(pct)
                    .show_percentage()
                    .desired_width(bar_width),
            );
            ui.small(format!("{:.2} MB/s", progress.speed_mbps));
        });
    });
}

pub struct AppState {
    pub system_prompt: String,
    pub temperature: f64,
    pub top_p: f64,
    pub max_tokens: usize,
    pub seed: u64,
    pub use_gpu: bool,
    pub cuda_available: bool,
    pub inference_receiver: Option<tokio::sync::mpsc::Receiver<String>>,
    pub manifest_path: PathBuf,
    pub models_dir: PathBuf,
    pub local_models: Vec<LocalModel>,
    pub ollama_models: Vec<OllamaModel>,
    pub ollama_error: Option<String>,
    pub selected_model_id: String,
    pub active_tab: MainTab,
    pub prompt: String,
    pub output: String,
    pub generating: bool,
    pub current_response: String,
    pub pending_session_id: Option<String>,
    pub cancel_flag: Arc<AtomicBool>,
    pub task_tx: TaskSender,
    pub ui_rx: Mutex<Option<tokio::sync::mpsc::Receiver<UiMessage>>>,
    pub downloads_panel: Option<DownloadsPanel>,
    pub show_downloads: bool,
    pub gateway_active: bool,
    pub gateway_process: Option<std::process::Child>,
    pub session_manager: SessionManager,
    pub new_session_title: String,
    pub new_session_model: String,
}

impl AppState {
    pub fn new(
        manifest_path: PathBuf,
        models_dir: PathBuf,
        task_tx: TaskSender,
        ui_rx: tokio::sync::mpsc::Receiver<UiMessage>,
        cuda_available: bool,
    ) -> Self {
        let mut state = Self {
            system_prompt: "You are a helpful AI assistant.".to_string(),
            temperature: 0.7,
            top_p: 0.9,
            max_tokens: 512,
            seed: 42,
            use_gpu: false,
            cuda_available,
            inference_receiver: None,
            manifest_path,
            models_dir,
            local_models: Vec::new(),
            ollama_models: Vec::new(),
            ollama_error: None,
            selected_model_id: String::new(),
            active_tab: MainTab::Chat,
            prompt: String::new(),
            output: String::new(),
            generating: false,
            current_response: String::new(),
            pending_session_id: None,
            cancel_flag: Arc::new(AtomicBool::new(false)),
            task_tx,
            ui_rx: Mutex::new(Some(ui_rx)),
            downloads_panel: None,
            show_downloads: true,
            gateway_active: false,
            gateway_process: None,
            session_manager: SessionManager::new(crate::paths::sessions_dir()),
            new_session_title: String::new(),
            new_session_model: String::new(),
        };
        state.refresh_models();
        state
    }

    /// Rescan the models folder and the Ollama app, and keep the selection valid.
    pub fn refresh_models(&mut self) {
        let manifest = ModelsManifest::load_or_embedded(&self.manifest_path);
        let search_dirs = crate::paths::models_search_dirs();
        self.local_models = discover_local_models_in(&search_dirs, &manifest);
        match ollama::list_models(&ollama::base_url()) {
            Ok(models) => {
                self.ollama_models = models;
                self.ollama_error = None;
            }
            Err(error) => {
                self.ollama_models = Vec::new();
                self.ollama_error = Some(error);
            }
        }
        let still_available = self.selected_model_id == HERMES_MODEL_ID
            || self
                .local_models
                .iter()
                .any(|model| model.id == self.selected_model_id)
            || self
                .ollama_models
                .iter()
                .any(|model| model.name == self.selected_model_id);
        if !still_available {
            self.selected_model_id = self
                .local_models
                .iter()
                .find(|model| model.ready())
                .map(|model| model.id.clone())
                .unwrap_or_default();
        }
    }

    pub fn append_console(&mut self, text: &str) {
        self.output.push_str(text);
    }
}

pub fn ui_update(app: &mut AppState, ctx: &egui::Context) {
    process_worker_messages(app, ctx);

    // --- SESSION SIDEBAR PANEL ---
    egui::SidePanel::left("session_sidebar")
        .resizable(true)
        .default_width(250.0)
        .show(ctx, |ui| {
            ui.heading("💬 Chat Sessions");
            ui.separator();
            ui.collapsing("➕ New Session", |ui| {
                ui.horizontal(|ui| {
                    ui.label("Title:");
                    ui.text_edit_singleline(&mut app.new_session_title);
                });
                ui.horizontal(|ui| {
                    ui.label("Model:");
                    ui.text_edit_singleline(&mut app.new_session_model);
                });
                if ui.button("✨ Initialize").clicked() && !app.new_session_title.trim().is_empty()
                {
                    let model_name = if app.new_session_model.trim().is_empty() {
                        if app.selected_model_id.is_empty() {
                            "local".to_string()
                        } else {
                            app.selected_model_id.clone()
                        }
                    } else {
                        app.new_session_model.clone()
                    };
                    app.session_manager
                        .create_session(app.new_session_title.trim(), &model_name);
                    app.new_session_title.clear();
                }
            });
            ui.separator();
            egui::ScrollArea::vertical()
                .id_source("session_list_scroll")
                .max_height(280.0)
                .show(ui, |ui| {
                    let mut sessions: Vec<_> =
                        app.session_manager.sessions.values().cloned().collect();
                    sessions.sort_by(|a, b| b.last_accessed.cmp(&a.last_accessed));
                    for session in sessions {
                        let is_active =
                            Some(session.id.clone()) == app.session_manager.active_session_id;
                        if ui
                            .selectable_label(is_active, format!("📂 {}", session.title))
                            .clicked()
                        {
                            app.session_manager.active_session_id = Some(session.id.clone());
                        }
                        ui.small(format!("Model: {}", session.model_name));
                    }
                });

            ui.separator();
            ui.collapsing("⚙ Generation Settings", |ui| {
                let mut chosen = app.selected_model_id.clone();
                let selected_text = if chosen.is_empty() {
                    "(no model selected)".to_string()
                } else {
                    chosen.clone()
                };
                egui::ComboBox::from_label("Model")
                    .selected_text(selected_text)
                    .show_ui(ui, |ui| {
                        for model in &app.local_models {
                            let label = if model.ready() {
                                model.id.clone()
                            } else {
                                format!("{} (not ready)", model.id)
                            };
                            ui.selectable_value(&mut chosen, model.id.clone(), label);
                        }
                        for model in &app.ollama_models {
                            ui.selectable_value(
                                &mut chosen,
                                model.name.clone(),
                                format!("{} (Ollama)", model.name),
                            );
                        }
                        ui.selectable_value(
                            &mut chosen,
                            HERMES_MODEL_ID.to_string(),
                            HERMES_MODEL_ID,
                        );
                    });
                app.selected_model_id = chosen;
                ui.label("System prompt:");
                ui.add(
                    egui::TextEdit::multiline(&mut app.system_prompt)
                        .desired_rows(2)
                        .desired_width(f32::INFINITY),
                );
                ui.add(
                    egui::Slider::new(&mut app.temperature, 0.0..=2.0)
                        .text("Temperature")
                        .fixed_decimals(2),
                );
                ui.add(
                    egui::Slider::new(&mut app.top_p, 0.0..=1.0)
                        .text("Top-p")
                        .fixed_decimals(2),
                );
                ui.horizontal(|ui| {
                    ui.label("Max tokens:");
                    ui.add(egui::DragValue::new(&mut app.max_tokens).range(1..=2048));
                });
                ui.horizontal(|ui| {
                    ui.label("Seed:");
                    ui.add(egui::DragValue::new(&mut app.seed));
                });
                ui.add_enabled(
                    app.cuda_available,
                    egui::Checkbox::new(&mut app.use_gpu, "Use CUDA GPU acceleration"),
                );
                if !app.cuda_available {
                    app.use_gpu = false;
                    ui.small("This build has no CUDA support. Rebuild with --features cuda.");
                }
            });
        });

    // 1. TOP GLOBAL MENU BAR WITH TABS
    egui::TopBottomPanel::top("global_taskbar_menu").show(ctx, |ui| {
        egui::menu::bar(ui, |ui| {
            ui.menu_button("📁 File", |ui| {
                if ui.button("❌ Close Application").clicked() {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            });
            ui.separator();
            if ui
                .selectable_label(app.active_tab == MainTab::Chat, "💬 Chat")
                .clicked()
            {
                app.active_tab = MainTab::Chat;
            }
            if ui
                .selectable_label(app.active_tab == MainTab::Models, "🧠 Models")
                .clicked()
            {
                app.active_tab = MainTab::Models;
                app.refresh_models();
            }
            ui.separator();
            ui.checkbox(&mut app.show_downloads, "📥 Show Downloader Window");
        });
    });

    // 2. ACTIVE PROGRESS QUEUE POLLING
    if let Some(panel) = &mut app.downloads_panel {
        panel.poll();
    }

    // 3. LAYOUT MANAGER PANEL SPLITTER
    egui::CentralPanel::default().show(ctx, |ui| match app.active_tab {
        MainTab::Models => render_models_tab(ui, app),
        MainTab::Chat => {
            if app.show_downloads {
                ui.columns(2, |columns| {
                    columns[0].vertical(|ui| {
                        render_chat_area(ui, app);
                    });
                    columns[1].vertical(|ui| {
                        ui.heading("📥 Download Control Management");
                        if let Some(mut panel) = app.downloads_panel.take() {
                            panel.ui(ui, app);
                            app.downloads_panel = Some(panel);
                        } else {
                            ui.weak("Download panel is not initialised.");
                        }
                    });
                });
            } else {
                render_chat_area(ui, app);
            }
        }
    });
}

fn render_models_tab(ui: &mut egui::Ui, app: &mut AppState) {
    ui.heading("🧠 Models");
    ui.horizontal(|ui| {
        ui.label("Models folder:");
        ui.monospace(app.models_dir.to_string_lossy());
    });
    for dir in crate::paths::models_search_dirs().into_iter().skip(1) {
        ui.horizontal(|ui| {
            ui.label("Also scanned:");
            ui.monospace(dir.to_string_lossy());
        });
    }
    if ui.button("🔄 Rescan models folder").clicked() {
        app.refresh_models();
    }
    ui.small(
        "This list shows models found in the models folder and models installed in the Ollama app.",
    );
    ui.separator();

    let active_id = app.selected_model_id.clone();
    let mut chosen: Option<String> = None;
    let ollama_url = ollama::base_url();
    egui::ScrollArea::vertical()
        .id_source("models_tab_scroll")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.strong("Models folder");
            if app.local_models.is_empty() {
                ui.weak("No downloaded models were found in the models folders.");
                ui.small("Copy a model file into the models folder shown above and press Rescan models folder.");
            }
            for model in &app.local_models {
                let is_selected = model.id == active_id;
                let ready = model.ready();
                ui.group(|ui| {
                    ui.horizontal(|ui| {
                        ui.strong(&model.id);
                        if is_selected {
                            ui.colored_label(
                                egui::Color32::from_rgb(0, 200, 0),
                                "✓ Selected for chat",
                            );
                        }
                    });
                    ui.small(format!(
                        "File: {} ({:.1} MB)",
                        model.gguf_path.display(),
                        model.size_bytes as f64 / (1024.0 * 1024.0)
                    ));
                    if model.has_tokenizer {
                        ui.colored_label(
                            egui::Color32::from_rgb(0, 200, 0),
                            "Tokenizer: tokenizer.json found",
                        );
                    } else {
                        ui.colored_label(
                            egui::Color32::from_rgb(220, 60, 60),
                            format!(
                                "Tokenizer: tokenizer.json is missing. Put a tokenizer.json file in {} (or download the model again).",
                                app.models_dir.display()
                            ),
                        );
                    }
                    match model.size_matches_manifest {
                        Some(true) => {
                            ui.colored_label(
                                egui::Color32::from_rgb(0, 200, 0),
                                "Size matches the models manifest.",
                            );
                        }
                        Some(false) => {
                            ui.colored_label(
                                egui::Color32::from_rgb(220, 60, 60),
                                "File size does not match the models manifest. Download the model again.",
                            );
                        }
                        None => {
                            ui.weak("Not in the models manifest. Hash was not checked.");
                        }
                    }
                    ui.horizontal(|ui| {
                        if is_selected {
                            ui.add_enabled(false, egui::Button::new("✓ Selected"));
                        } else if ui
                            .add_enabled(ready, egui::Button::new("Use this model"))
                            .clicked()
                        {
                            chosen = Some(model.id.clone());
                        }
                        if !ready {
                            ui.weak("Fix the problem above before you use this model.");
                        }
                    });
                });
            }

            ui.add_space(8.0);
            ui.separator();
            ui.strong("Ollama app");
            match &app.ollama_error {
                Some(error) => {
                    ui.weak(error);
                }
                None if app.ollama_models.is_empty() => {
                    ui.weak("No models were found in the Ollama app. Install a model in Ollama and press Rescan models folder.");
                }
                None => {}
            }
            for model in &app.ollama_models {
                let is_selected = model.name == active_id;
                ui.group(|ui| {
                    ui.horizontal(|ui| {
                        ui.strong(&model.name);
                        if is_selected {
                            ui.colored_label(
                                egui::Color32::from_rgb(0, 200, 0),
                                "✓ Selected for chat",
                            );
                        }
                    });
                    ui.small(format!(
                        "Ollama model ({:.1} MB). Runs through the Ollama app at {}.",
                        model.size_bytes as f64 / (1024.0 * 1024.0),
                        ollama_url
                    ));
                    ui.horizontal(|ui| {
                        if is_selected {
                            ui.add_enabled(false, egui::Button::new("✓ Selected"));
                        } else if ui.button("Use this model").clicked() {
                            chosen = Some(model.name.clone());
                        }
                    });
                });
            }
        });

    if let Some(id) = chosen {
        app.selected_model_id = id.clone();
        app.append_console(&format!("\n[MODEL] Selected '{id}' for chat.\n"));
    }
}

fn process_worker_messages(app: &mut AppState, ctx: &egui::Context) {
    // Drain streamed text first, so no tokens are lost when the finished message arrives.
    let mut received_any = false;
    if let Some(receiver) = app.inference_receiver.as_mut() {
        while let Ok(piece) = receiver.try_recv() {
            app.output.push_str(&piece);
            app.current_response.push_str(&piece);
            received_any = true;
        }
    }
    if received_any || app.generating {
        ctx.request_repaint();
    }

    let messages: Vec<UiMessage> = {
        let mut guard = app.ui_rx.lock().unwrap();
        match guard.as_mut() {
            Some(rx) => {
                let mut collected = Vec::new();
                while let Ok(message) = rx.try_recv() {
                    collected.push(message);
                }
                collected
            }
            None => Vec::new(),
        }
    };

    for message in messages {
        match message {
            UiMessage::Console(text) => {
                app.output.push_str(&format!("\n{text}\n"));
                ctx.request_repaint();
            }
            UiMessage::GenerationDone { adapter, result } => {
                app.generating = false;
                app.inference_receiver = None;
                match result {
                    Ok(()) => {
                        let response = std::mem::take(&mut app.current_response);
                        if let Some(session_id) = app.pending_session_id.take() {
                            if !response.trim().is_empty() {
                                app.session_manager.add_message(
                                    &session_id,
                                    "assistant",
                                    &response,
                                );
                            }
                        }
                        app.output
                            .push_str(&format!("\n--- {adapter}: generation finished ---\n"));
                    }
                    Err(error) => {
                        app.pending_session_id = None;
                        app.current_response.clear();
                        app.output.push_str(&format!("\n[ERROR] {error}\n"));
                    }
                }
                ctx.request_repaint();
            }
        }
    }
}

fn render_chat_area(ui: &mut egui::Ui, app: &mut AppState) {
    ui.heading("💻 AI Hub Chat & Console");

    // Active session messages
    let active_session = app
        .session_manager
        .active_session_id
        .as_ref()
        .and_then(|id| app.session_manager.sessions.get(id))
        .cloned();
    if let Some(session) = active_session {
        ui.horizontal(|ui| {
            ui.strong("Active session:");
            ui.label(&session.title);
            ui.weak(format!("({})", session.model_name));
        });
        egui::ScrollArea::vertical()
            .id_source("active_session_scroll")
            .stick_to_bottom(true)
            .max_height(170.0)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                if session.messages.is_empty() && app.current_response.is_empty() {
                    ui.weak("No messages yet.");
                }
                for message in &session.messages {
                    let role = if message.role == "user" {
                        "You"
                    } else {
                        "Assistant"
                    };
                    ui.horizontal_wrapped(|ui| {
                        ui.strong(format!("{role}:"));
                        ui.label(&message.content);
                    });
                }
                if app.generating && !app.current_response.is_empty() {
                    ui.horizontal_wrapped(|ui| {
                        ui.strong("Assistant:");
                        ui.label(&app.current_response);
                    });
                }
            });
    } else {
        ui.weak("No active session. Send a prompt to create one automatically.");
    }

    ui.separator();

    ui.horizontal(|ui| {
        ui.strong("Console output");
        if app.generating {
            ui.spinner();
            ui.small("Generating...");
        }
    });
    egui::ScrollArea::vertical()
        .id_source("console_scroll")
        .stick_to_bottom(true)
        .max_height(240.0)
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.add(
                egui::TextEdit::multiline(&mut app.output)
                    .font(egui::FontId::monospace(12.0))
                    .desired_rows(12)
                    .desired_width(f32::INFINITY)
                    .interactive(false),
            );
        });

    ui.separator();
    ui.horizontal(|ui| {
        let input_width = (ui.available_width() - 180.0).max(120.0);
        let res = ui.add_enabled(
            !app.generating,
            egui::TextEdit::singleline(&mut app.prompt)
                .hint_text("Ask the model, or type: download <model_id> / clear")
                .desired_width(input_width),
        );
        let enter_pressed =
            res.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) && !app.generating;
        let run_clicked = ui
            .add_enabled(!app.generating, egui::Button::new("🚀 Run"))
            .clicked();
        if run_clicked || enter_pressed {
            submit_prompt(app);
        }
        if app.generating && ui.button("⏹ Stop").clicked() {
            app.cancel_flag.store(true, Ordering::Relaxed);
            app.output.push_str("\n[Stopping generation...]\n");
        }
    });
}

fn submit_prompt(app: &mut AppState) {
    let input = app.prompt.trim().to_string();
    if input.is_empty() || app.generating {
        return;
    }
    app.prompt.clear();

    if input == "clear" {
        app.output.clear();
        return;
    }

    if let Some(rest) = input.strip_prefix("download ") {
        let model_id = rest.trim().to_string();
        if model_id.is_empty() {
            app.output
                .push_str("\n[ERROR] Usage: download <model_id>\n");
            return;
        }
        app.output.push_str(&format!("\n>>> download {model_id}\n"));
        if app
            .task_tx
            .tx
            .try_send(TaskRequest::Download { model_id })
            .is_err()
        {
            app.output
                .push_str("[ERROR] Worker queue is full or stopped.\n");
        }
        return;
    }

    let model_id = app.selected_model_id.clone();
    if model_id.is_empty() {
        app.output.push_str(
            "\n[ERROR] No model is selected. Open the Models tab and select a downloaded model.\n",
        );
        return;
    }
    let target = if model_id == HERMES_MODEL_ID {
        PromptTarget::Hermes
    } else if let Some(model) = app.local_models.iter().find(|model| model.id == model_id) {
        if !model.ready() {
            app.output.push_str(&format!(
                "\n[ERROR] Model '{model_id}' is not ready. Open the Models tab to see why.\n"
            ));
            return;
        }
        PromptTarget::Local(model.gguf_path.clone())
    } else if app.ollama_models.iter().any(|model| model.name == model_id) {
        PromptTarget::Ollama(model_id.clone())
    } else {
        app.output.push_str(&format!(
            "\n[ERROR] Model '{model_id}' is not in the models folder or the Ollama app. Select a model in the Models tab.\n"
        ));
        return;
    };
    let model_name = model_id.clone();

    let session_id = match app
        .session_manager
        .active_session_id
        .clone()
        .filter(|id| app.session_manager.sessions.contains_key(id))
    {
        Some(id) => id,
        None => {
            let title: String = input.chars().take(40).collect();
            app.session_manager.create_session(&title, &model_name)
        }
    };
    app.session_manager.add_message(&session_id, "user", &input);
    app.pending_session_id = Some(session_id);
    app.current_response.clear();
    app.output.push_str(&format!("\n>>> {input}\n"));

    let (gen_tx, gen_rx) = tokio::sync::mpsc::channel(256);
    app.inference_receiver = Some(gen_rx);
    app.cancel_flag.store(false, Ordering::Relaxed);

    let options = InferenceOptions {
        prompt: input.clone(),
        system_prompt: app.system_prompt.clone(),
        temperature: Some(app.temperature as f32),
        top_p: Some(app.top_p as f32),
        max_tokens: app.max_tokens,
        seed: app.seed,
        use_gpu: app.use_gpu && app.cuda_available,
        cancel: app.cancel_flag.clone(),
    };

    app.generating = true;
    let request = TaskRequest::Prompt {
        model_id,
        target,
        prompt: input,
        options,
        tx: gen_tx,
    };
    if app.task_tx.tx.try_send(request).is_err() {
        app.generating = false;
        app.pending_session_id = None;
        app.inference_receiver = None;
        app.output
            .push_str("\n[ERROR] Worker queue is full or stopped.\n");
    }
}

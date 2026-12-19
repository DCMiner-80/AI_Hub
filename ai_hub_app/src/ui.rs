use crate::ui_downloads::DownloadsPanel;
use crate::worker::{TaskRequest, TaskSender, UiMessage};
use ai_hub_core::session_manager::SessionManager;
use ai_hub_core::{InferenceOptions, ModelAdapter};
use eframe::egui;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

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
    pub adapters: Vec<Arc<dyn ModelAdapter>>,
    pub selected_adapter: usize,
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
        adapters: Vec<Arc<dyn ModelAdapter>>,
        task_tx: TaskSender,
        ui_rx: tokio::sync::mpsc::Receiver<UiMessage>,
        cuda_available: bool,
    ) -> Self {
        Self {
            system_prompt: "You are a helpful AI assistant.".to_string(),
            temperature: 0.7,
            top_p: 0.9,
            max_tokens: 512,
            seed: 42,
            use_gpu: false,
            cuda_available,
            inference_receiver: None,
            adapters,
            selected_adapter: 0,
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
                        app.adapters
                            .get(app.selected_adapter)
                            .map(|a| a.name())
                            .unwrap_or_else(|| "local".to_string())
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
                if !app.adapters.is_empty() {
                    let selected_name = app
                        .adapters
                        .get(app.selected_adapter)
                        .map(|a| a.name())
                        .unwrap_or_default();
                    egui::ComboBox::from_label("Model")
                        .selected_text(selected_name)
                        .show_ui(ui, |ui| {
                            for (index, adapter) in app.adapters.iter().enumerate() {
                                ui.selectable_value(
                                    &mut app.selected_adapter,
                                    index,
                                    adapter.name(),
                                );
                            }
                        });
                }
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

    // 1. TOP GLOBAL MENU BAR
    egui::TopBottomPanel::top("global_taskbar_menu").show(ctx, |ui| {
        egui::menu::bar(ui, |ui| {
            ui.menu_button("📁 File", |ui| {
                if ui.button("❌ Close Application").clicked() {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            });
            ui.checkbox(&mut app.show_downloads, "📥 Show Downloader Window");
        });
    });

    // 2. ACTIVE PROGRESS QUEUE POLLING
    if let Some(panel) = &mut app.downloads_panel {
        panel.poll();
    }

    // 3. LAYOUT MANAGER PANEL SPLITTER
    egui::CentralPanel::default().show(ctx, |ui| {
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
    });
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

    if app.adapters.is_empty() {
        app.output
            .push_str("\n[ERROR] No model adapter is available.\n");
        return;
    }
    let adapter_index = app.selected_adapter.min(app.adapters.len() - 1);
    let model_name = app.adapters[adapter_index].name();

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
        adapter_index,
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

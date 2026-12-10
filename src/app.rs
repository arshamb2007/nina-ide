use crate::agent::{spawn_agent_worker, AgentHandle, AgentToUi, UiToAgent};
use crate::config::NinaConfig;
use crate::theme::{self, *};
use crate::tools::is_ignored_dir;
use chrono::Local;
use eframe::egui::{self, Align, Color32, Layout, RichText, Rounding, Stroke, Vec2};
use std::fs;
use std::path::{Path, PathBuf};
use walkdir::WalkDir;

#[derive(Clone)]
struct FileEntry {
    rel_path: String,
    full_path: PathBuf,
    is_dir: bool,
    depth: usize,
}

#[derive(Clone)]
struct OpenTab {
    rel_path: String,
    full_path: PathBuf,
    content: String,
    dirty: bool,
}

#[derive(Clone)]
enum ChatItem {
    User(String),
    Assistant(String),
    Tool {
        name: String,
        arguments: String,
        result: String,
    },
    Error(String),
}

struct PendingApproval {
    tool_name: String,
    arguments: String,
}

pub struct NinaApp {
    config: NinaConfig,
    agent: AgentHandle,

    files: Vec<FileEntry>,
    explorer_filter: String,
    new_file_name: String,
    show_new_file_modal: bool,

    tabs: Vec<OpenTab>,
    active_tab: Option<usize>,

    chat_items: Vec<ChatItem>,
    prompt_input: String,
    is_busy: bool,
    status_text: String,
    pending_approval: Option<PendingApproval>,

    show_terminal: bool,
    terminal_input: String,
    terminal_log: String,

    show_settings: bool,
    settings_draft: NinaConfig,
    settings_feedback: String,
}

impl NinaApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        theme::apply_antigravity_theme(&cc.egui_ctx);
        let config = NinaConfig::load();
        let agent = spawn_agent_worker(config.clone());

        let mut app = Self {
            settings_draft: config.clone(),
            config,
            agent,
            files: Vec::new(),
            explorer_filter: String::new(),
            new_file_name: String::new(),
            show_new_file_modal: false,
            tabs: Vec::new(),
            active_tab: None,
            chat_items: vec![ChatItem::Assistant(
                "سلام! من نینا (Nina) هستم — ایجنت برنامه‌نویسی خودکار شما.\n\nاز بالا (Open Folder) پوشه پروژه‌تان را انتخاب کنید و در بخش Settings کلید API را وارد کنید تا شروع کنیم."
                    .to_string(),
            )],
            prompt_input: String::new(),
            is_busy: false,
            status_text: "Ready".to_string(),
            pending_approval: None,
            show_terminal: true,
            terminal_input: String::new(),
            terminal_log: "Nina Integrated Terminal ready.\n".to_string(),
            show_settings: false,
            settings_feedback: String::new(),
        };
        app.refresh_explorer();
        app
    }

    fn refresh_explorer(&mut self) {
        self.files.clear();
        let root = self.config.workspace_path();

        let walker = WalkDir::new(&root)
            .max_depth(5)
            .sort_by_file_name()
            .into_iter()
            .filter_entry(|e| {
                if e.depth() == 0 {
                    return true;
                }
                let name = e.file_name().to_string_lossy();
                !(e.file_type().is_dir() && is_ignored_dir(&name))
            });

        for entry in walker.flatten() {
            if entry.depth() == 0 {
                continue;
            }
            let full = entry.path().to_path_buf();
            let rel = full
                .strip_prefix(&root)
                .unwrap_or(&full)
                .to_string_lossy()
                .replace('\\', "/");
            self.files.push(FileEntry {
                rel_path: rel,
                full_path: full,
                is_dir: entry.file_type().is_dir(),
                depth: entry.depth().saturating_sub(1),
            });
            if self.files.len() >= 600 {
                break;
            }
        }
    }

    fn open_file(&mut self, full_path: PathBuf, rel_path: String) {
        if let Some(idx) = self.tabs.iter().position(|t| t.full_path == full_path) {
            self.active_tab = Some(idx);
            return;
        }
        match fs::read_to_string(&full_path) {
            Ok(content) => {
                self.tabs.push(OpenTab {
                    rel_path,
                    full_path,
                    content,
                    dirty: false,
                });
                self.active_tab = Some(self.tabs.len() - 1);
            }
            Err(e) => {
                self.status_text = format!("Cannot open file: {e}");
            }
        }
    }

    fn reload_open_tabs(&mut self) {
        for tab in &mut self.tabs {
            if !tab.dirty && tab.full_path.exists() {
                if let Ok(text) = fs::read_to_string(&tab.full_path) {
                    tab.content = text;
                }
            }
        }
    }

    fn save_active_tab(&mut self) {
        if let Some(idx) = self.active_tab {
            if let Some(tab) = self.tabs.get_mut(idx) {
                match fs::write(&tab.full_path, &tab.content) {
                    Ok(_) => {
                        tab.dirty = false;
                        self.status_text = format!("Saved {}", tab.rel_path);
                    }
                    Err(e) => {
                        self.status_text = format!("Save failed: {e}");
                    }
                }
            }
        }
    }

    fn send_prompt(&mut self, text: String) {
        let trimmed = text.trim().to_string();
        if trimmed.is_empty() || self.is_busy {
            return;
        }
        self.chat_items.push(ChatItem::User(trimmed.clone()));
        let _ = self.agent.tx.send(UiToAgent::SendPrompt {
            prompt: trimmed,
            config: self.config.clone(),
        });
    }

    fn poll_agent_events(&mut self) {
        while let Ok(event) = self.agent.rx.try_recv() {
            match event {
                AgentToUi::Status(s) => self.status_text = s,
                AgentToUi::Busy(b) => self.is_busy = b,
                AgentToUi::ToolApprovalRequest {
                    tool_name,
                    arguments,
                } => {
                    self.pending_approval = Some(PendingApproval {
                        tool_name,
                        arguments,
                    });
                }
                AgentToUi::ToolExecuted {
                    tool_name,
                    arguments,
                    result,
                    modified_files,
                } => {
                    self.chat_items.push(ChatItem::Tool {
                        name: tool_name,
                        arguments,
                        result,
                    });
                    if modified_files {
                        self.refresh_explorer();
                        self.reload_open_tabs();
                    }
                }
                AgentToUi::AssistantReply(reply) => {
                    self.chat_items.push(ChatItem::Assistant(reply));
                }
                AgentToUi::Error(err) => {
                    self.chat_items.push(ChatItem::Error(err));
                    self.status_text = "Error".to_string();
                }
                AgentToUi::TerminalOutput { command, output } => {
                    let ts = Local::now().format("%H:%M:%S");
                    self.terminal_log
                        .push_str(&format!("\n[{ts}] $ {command}\n{output}\n"));
                }
            }
        }
    }

    fn draw_top_bar(&mut self, ctx: &egui::Context) {
        egui::TopBottomPanel::top("top_bar")
            .exact_height(44.0)
            .frame(
                egui::Frame::none()
                    .fill(BG_DEEP)
                    .inner_margin(egui::Margin::symmetric(12.0, 6.0))
                    .stroke(Stroke::new(1.0, BORDER_SUBTLE)),
            )
            .show(ctx, |ui| {
                ui.horizontal_centered(|ui| {
                    ui.label(
                        RichText::new("⚡ NINA IDE")
                            .strong()
                            .size(16.0)
                            .color(ACCENT_CYAN),
                    );
                    ui.separator();

                    if ui.button("📂 Open Folder").clicked() {
                        if let Some(folder) = rfd::FileDialog::new().pick_folder() {
                            self.config.workspace = folder.to_string_lossy().to_string();
                            let _ = self.config.save();
                            self.tabs.clear();
                            self.active_tab = None;
                            self.refresh_explorer();
                            self.status_text = format!("Workspace: {}", self.config.workspace);
                        }
                    }

                    let ws_name = Path::new(&self.config.workspace)
                        .file_name()
                        .map(|n| n.to_string_lossy().to_string())
                        .unwrap_or_else(|| self.config.workspace.clone());
                    ui.label(RichText::new(ws_name).color(TEXT_MUTED).small());

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.button("⚙ Settings").clicked() {
                            self.settings_draft = self.config.clone();
                            self.settings_feedback.clear();
                            self.show_settings = true;
                        }

                        let term_label = if self.show_terminal {
                            "🖥 Hide Terminal"
                        } else {
                            "🖥 Terminal"
                        };
                        if ui.button(term_label).clicked() {
                            self.show_terminal = !self.show_terminal;
                        }

                        let auto_color = if self.config.auto_approve {
                            ACCENT_GREEN
                        } else {
                            TEXT_MUTED
                        };
                        if ui
                            .checkbox(
                                &mut self.config.auto_approve,
                                RichText::new("Auto-Approve").color(auto_color),
                            )
                            .changed()
                        {
                            let _ = self.config.save();
                        }

                        ui.separator();
                        ui.label(
                            RichText::new(format!("Model: {}", self.config.model))
                                .color(ACCENT_INDIGO)
                                .small(),
                        );
                    });
                });
            });
    }

    fn draw_explorer_panel(&mut self, ctx: &egui::Context) {
        let mut file_to_open: Option<(PathBuf, String)> = None;
        let mut do_refresh = false;

        egui::SidePanel::left("explorer_panel")
            .resizable(true)
            .default_width(240.0)
            .min_width(180.0)
            .frame(
                egui::Frame::none()
                    .fill(BG_PANEL)
                    .inner_margin(egui::Margin::same(8.0))
                    .stroke(Stroke::new(1.0, BORDER_SUBTLE)),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("EXPLORER").strong().size(11.0).color(TEXT_MUTED));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.small_button("🔄").on_hover_text("Refresh").clicked() {
                            do_refresh = true;
                        }
                        if ui.small_button("➕").on_hover_text("New File").clicked() {
                            self.new_file_name.clear();
                            self.show_new_file_modal = true;
                        }
                    });
                });

                ui.add_space(4.0);
                ui.add(
                    egui::TextEdit::singleline(&mut self.explorer_filter)
                        .hint_text("Filter files...")
                        .desired_width(f32::INFINITY),
                );
                ui.add_space(6.0);

                let filter = self.explorer_filter.to_lowercase();
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        for entry in &self.files {
                            if !filter.is_empty()
                                && !entry.rel_path.to_lowercase().contains(&filter)
                            {
                                continue;
                            }
                            let name = Path::new(&entry.rel_path)
                                .file_name()
                                .map(|n| n.to_string_lossy().to_string())
                                .unwrap_or_else(|| entry.rel_path.clone());

                            let indent = (entry.depth as f32) * 12.0;
                            ui.horizontal(|ui| {
                                ui.add_space(indent);
                                if entry.is_dir {
                                    ui.label(
                                        RichText::new(format!("📁 {name}"))
                                            .color(ACCENT_AMBER)
                                            .size(13.0),
                                    );
                                } else {
                                    let is_selected = self
                                        .active_tab
                                        .and_then(|i| self.tabs.get(i))
                                        .map(|t| t.full_path == entry.full_path)
                                        .unwrap_or(false);
                                    let btn = ui.selectable_label(
                                        is_selected,
                                        RichText::new(format!("📄 {name}")).size(13.0),
                                    );
                                    if btn.clicked() {
                                        file_to_open = Some((
                                            entry.full_path.clone(),
                                            entry.rel_path.clone(),
                                        ));
                                    }
                                }
                            });
                        }
                    });
            });

        if do_refresh {
            self.refresh_explorer();
        }
        if let Some((full, rel)) = file_to_open {
            self.open_file(full, rel);
        }
    }

    fn draw_agent_panel(&mut self, ctx: &egui::Context) {
        let mut quick_prompt: Option<String> = None;
        let mut approval_choice: Option<bool> = None;
        let mut clear_clicked = false;
        let mut send_clicked = false;

        egui::SidePanel::right("nina_agent_panel")
            .resizable(true)
            .default_width(430.0)
            .min_width(320.0)
            .frame(
                egui::Frame::none()
                    .fill(BG_PANEL)
                    .inner_margin(egui::Margin::same(10.0))
                    .stroke(Stroke::new(1.0, BORDER_SUBTLE)),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("✦ NINA AGENT")
                            .strong()
                            .size(13.0)
                            .color(ACCENT_CYAN),
                    );
                    if self.is_busy {
                        ui.spinner();
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.small_button("🗑 Clear").clicked() {
                            clear_clicked = true;
                        }
                    });
                });
                ui.label(RichText::new(&self.status_text).small().color(TEXT_MUTED));
                ui.separator();

                if let Some(idx) = self.active_tab {
                    if let Some(tab) = self.tabs.get(idx) {
                        let fname = tab.rel_path.clone();
                        ui.horizontal_wrapped(|ui| {
                            if ui.small_button("💡 Explain File").clicked() {
                                quick_prompt = Some(format!(
                                    "فایل `{fname}` را بررسی کن و توضیح بده چطور کار می‌کند."
                                ));
                            }
                            if ui.small_button("🐛 Find Bugs").clicked() {
                                quick_prompt = Some(format!(
                                    "فایل `{fname}` را کامل بررسی کن، باگ‌ها و مشکلاتش را پیدا و اصلاح کن."
                                ));
                            }
                            if ui.small_button("✨ Refactor").clicked() {
                                quick_prompt = Some(format!(
                                    "کد فایل `{fname}` را تمیزتر، سریع‌تر و حرفه‌ای‌تر ریفکتور کن."
                                ));
                            }
                        });
                        ui.add_space(4.0);
                    }
                }

                let input_height = 115.0;
                let scroll_height = (ui.available_height() - input_height).max(120.0);

                egui::ScrollArea::vertical()
                    .max_height(scroll_height)
                    .auto_shrink([false, false])
                    .stick_to_bottom(true)
                    .show(ui, |ui| {
                        for item in &self.chat_items {
                            match item {
                                ChatItem::User(text) => {
                                    egui::Frame::none()
                                        .fill(Color32::from_rgba_unmultiplied(99, 102, 241, 35))
                                        .stroke(Stroke::new(1.0, ACCENT_INDIGO))
                                        .rounding(Rounding::same(8.0))
                                        .inner_margin(egui::Margin::same(10.0))
                                        .show(ui, |ui| {
                                            ui.set_width(ui.available_width());
                                            ui.label(
                                                RichText::new("You")
                                                    .strong()
                                                    .small()
                                                    .color(ACCENT_INDIGO),
                                            );
                                            ui.label(RichText::new(text).color(TEXT_PRIMARY));
                                        });
                                }
                                ChatItem::Assistant(text) => {
                                    egui::Frame::none()
                                        .fill(BG_CARD)
                                        .stroke(Stroke::new(1.0, BORDER_SUBTLE))
                                        .rounding(Rounding::same(8.0))
                                        .inner_margin(egui::Margin::same(10.0))
                                        .show(ui, |ui| {
                                            ui.set_width(ui.available_width());
                                            ui.label(
                                                RichText::new("Nina")
                                                    .strong()
                                                    .small()
                                                    .color(ACCENT_CYAN),
                                            );
                                            ui.label(RichText::new(text).color(TEXT_PRIMARY));
                                        });
                                }
                                ChatItem::Tool {
                                    name,
                                    arguments,
                                    result,
                                } => {
                                    egui::Frame::none()
                                        .fill(BG_DEEP)
                                        .stroke(Stroke::new(1.0, Color32::from_rgb(35, 65, 95)))
                                        .rounding(Rounding::same(6.0))
                                        .inner_margin(egui::Margin::same(8.0))
                                        .show(ui, |ui| {
                                            ui.set_width(ui.available_width());
                                            ui.label(
                                                RichText::new(format!("🛠 Tool: {name}"))
                                                    .strong()
                                                    .small()
                                                    .color(ACCENT_AMBER),
                                            );
                                            let short_args: String =
                                                arguments.chars().take(180).collect();
                                            ui.label(
                                                RichText::new(short_args)
                                                    .monospace()
                                                    .small()
                                                    .color(TEXT_MUTED),
                                            );
                                            let short_res: String =
                                                result.chars().take(320).collect();
                                            ui.label(
                                                RichText::new(short_res)
                                                    .monospace()
                                                    .small()
                                                    .color(ACCENT_GREEN),
                                            );
                                        });
                                }
                                ChatItem::Error(err) => {
                                    egui::Frame::none()
                                        .fill(Color32::from_rgba_unmultiplied(248, 113, 113, 25))
                                        .stroke(Stroke::new(1.0, ACCENT_RED))
                                        .rounding(Rounding::same(8.0))
                                        .inner_margin(egui::Margin::same(10.0))
                                        .show(ui, |ui| {
                                            ui.set_width(ui.available_width());
                                            ui.label(
                                                RichText::new("Error")
                                                    .strong()
                                                    .small()
                                                    .color(ACCENT_RED),
                                            );
                                            ui.label(RichText::new(err).color(TEXT_PRIMARY));
                                        });
                                }
                            }
                            ui.add_space(8.0);
                        }

                        if let Some(req) = &self.pending_approval {
                            egui::Frame::none()
                                .fill(Color32::from_rgba_unmultiplied(251, 191, 36, 20))
                                .stroke(Stroke::new(1.5, ACCENT_AMBER))
                                .rounding(Rounding::same(8.0))
                                .inner_margin(egui::Margin::same(10.0))
                                .show(ui, |ui| {
                                    ui.set_width(ui.available_width());
                                    ui.label(
                                        RichText::new(format!(
                                            "⚠ Permission Required: {}",
                                            req.tool_name
                                        ))
                                        .strong()
                                        .color(ACCENT_AMBER),
                                    );
                                    let preview: String =
                                        req.arguments.chars().take(260).collect();
                                    ui.label(
                                        RichText::new(preview)
                                            .monospace()
                                            .small()
                                            .color(TEXT_PRIMARY),
                                    );
                                    ui.add_space(6.0);
                                    ui.horizontal(|ui| {
                                        if ui
                                            .button(RichText::new("✅ Allow").color(ACCENT_GREEN))
                                            .clicked()
                                        {
                                            approval_choice = Some(true);
                                        }
                                        if ui
                                            .button(RichText::new("❌ Deny").color(ACCENT_RED))
                                            .clicked()
                                        {
                                            approval_choice = Some(false);
                                        }
                                    });
                                });
                        }
                    });

                ui.separator();

                let resp = ui.add_sized(
                    Vec2::new(ui.available_width(), 64.0),
                    egui::TextEdit::multiline(&mut self.prompt_input)
                        .hint_text("به نینا دستور بده... (Ctrl+Enter برای ارسال)"),
                );
                if resp.has_focus()
                    && ui.input(|i| i.modifiers.ctrl && i.key_pressed(egui::Key::Enter))
                {
                    send_clicked = true;
                }

                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Ctrl+Enter to send").small().color(TEXT_MUTED));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let btn = ui.add_enabled(
                            !self.is_busy,
                            egui::Button::new(RichText::new("Send ➤").strong()),
                        );
                        if btn.clicked() {
                            send_clicked = true;
                        }
                    });
                });
            });

        if clear_clicked {
            self.chat_items.clear();
            let _ = self.agent.tx.send(UiToAgent::ClearHistory(self.config.clone()));
        }
        if let Some(choice) = approval_choice {
            self.pending_approval = None;
            let _ = self.agent.tx.send(UiToAgent::ApproveTool(choice));
        }
        if let Some(qp) = quick_prompt {
            self.send_prompt(qp);
        }
        if send_clicked {
            let text = std::mem::take(&mut self.prompt_input);
            self.send_prompt(text);
        }
    }

    fn draw_terminal_panel(&mut self, ctx: &egui::Context) {
        if !self.show_terminal {
            return;
        }
        let mut run_cmd: Option<String> = None;

        egui::TopBottomPanel::bottom("terminal_panel")
            .resizable(true)
            .default_height(165.0)
            .min_height(100.0)
            .frame(
                egui::Frame::none()
                    .fill(BG_DEEP)
                    .inner_margin(egui::Margin::same(8.0))
                    .stroke(Stroke::new(1.0, BORDER_SUBTLE)),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("TERMINAL").strong().size(11.0).color(ACCENT_GREEN));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.small_button("Clear").clicked() {
                            self.terminal_log.clear();
                        }
                    });
                });
                ui.separator();

                let log_height = (ui.available_height() - 32.0).max(50.0);
                egui::ScrollArea::vertical()
                    .max_height(log_height)
                    .auto_shrink([false, false])
                    .stick_to_bottom(true)
                    .show(ui, |ui| {
                        ui.add(
                            egui::TextEdit::multiline(&mut self.terminal_log)
                                .font(egui::TextStyle::Monospace)
                                .desired_width(f32::INFINITY)
                                .interactive(false),
                        );
                    });

                ui.horizontal(|ui| {
                    ui.label(RichText::new("$").monospace().color(ACCENT_CYAN));
                    let resp = ui.add(
                        egui::TextEdit::singleline(&mut self.terminal_input)
                            .font(egui::TextStyle::Monospace)
                            .hint_text("Type shell command and press Enter...")
                            .desired_width(ui.available_width() - 60.0),
                    );
                    if (resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)))
                        || ui.button("Run").clicked()
                    {
                        let cmd = std::mem::take(&mut self.terminal_input);
                        if !cmd.trim().is_empty() {
                            run_cmd = Some(cmd);
                        }
                    }
                });
            });

        if let Some(command) = run_cmd {
            let _ = self.agent.tx.send(UiToAgent::RunTerminalCommand {
                command,
                workspace: self.config.workspace.clone(),
            });
        }
    }

    fn draw_editor_panel(&mut self, ctx: &egui::Context) {
        let mut close_idx: Option<usize> = None;
        let mut save_requested = false;

        if ctx.input(|i| i.modifiers.ctrl && i.key_pressed(egui::Key::S)) {
            save_requested = true;
        }

        egui::CentralPanel::default()
            .frame(
                egui::Frame::none()
                    .fill(BG_DEEP)
                    .inner_margin(egui::Margin::same(8.0)),
            )
            .show(ctx, |ui| {
                if !self.tabs.is_empty() {
                    ui.horizontal_wrapped(|ui| {
                        for (idx, tab) in self.tabs.iter().enumerate() {
                            let is_active = self.active_tab == Some(idx);
                            let title = if tab.dirty {
                                format!("● {}", tab.rel_path)
                            } else {
                                tab.rel_path.clone()
                            };
                            if ui.selectable_label(is_active, title).clicked() {
                                self.active_tab = Some(idx);
                            }
                            if ui.small_button("×").clicked() {
                                close_idx = Some(idx);
                            }
                            ui.add_space(4.0);
                        }

                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui.small_button("💾 Save (Ctrl+S)").clicked() {
                                save_requested = true;
                            }
                        });
                    });
                    ui.separator();
                }

                if let Some(idx) = self.active_tab {
                    if let Some(tab) = self.tabs.get_mut(idx) {
                        egui::ScrollArea::both()
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                let edit = ui.add_sized(
                                    ui.available_size(),
                                    egui::TextEdit::multiline(&mut tab.content)
                                        .code_editor()
                                        .lock_focus(true),
                                );
                                if edit.changed() {
                                    tab.dirty = true;
                                }
                            });
                    }
                } else {
                    ui.centered_and_justified(|ui| {
                        ui.vertical_centered(|ui| {
                            ui.add_space(120.0);
                            ui.label(
                                RichText::new("⚡ NINA IDE")
                                    .strong()
                                    .size(32.0)
                                    .color(ACCENT_CYAN),
                            );
                            ui.add_space(8.0);
                            ui.label(
                                RichText::new("Native Rust Autonomous AI Coding Environment")
                                    .size(15.0)
                                    .color(TEXT_MUTED),
                            );
                            ui.add_space(16.0);
                            ui.label(
                                RichText::new("• Select a file from Explorer on the left to edit")
                                    .color(TEXT_MUTED),
                            );
                            ui.label(
                                RichText::new(
                                    "• Chat with Nina on the right to build, debug, or refactor any language",
                                )
                                .color(TEXT_MUTED),
                            );
                            ui.label(
                                RichText::new(
                                    "• Click ⚙ Settings at the top-right to set your AI API Key",
                                )
                                .color(TEXT_MUTED),
                            );
                        });
                    });
                }
            });

        if let Some(idx) = close_idx {
            if idx < self.tabs.len() {
                self.tabs.remove(idx);
                if self.tabs.is_empty() {
                    self.active_tab = None;
                } else {
                    self.active_tab = Some(idx.saturating_sub(1));
                }
            }
        }
        if save_requested {
            self.save_active_tab();
        }
    }

    fn draw_modals(&mut self, ctx: &egui::Context) {
        if self.show_settings {
            let mut open = self.show_settings;
            egui::Window::new("⚙ Nina API & Agent Settings")
                .open(&mut open)
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
                .default_width(480.0)
                .show(ctx, |ui| {
                    ui.label(RichText::new("Quick Provider Presets:").strong().small());
                    ui.horizontal_wrapped(|ui| {
                        if ui.small_button("OpenRouter").clicked() {
                            self.settings_draft.base_url = "https://openrouter.ai/api/v1".into();
                            self.settings_draft.model = "anthropic/claude-3.7-sonnet".into();
                        }
                        if ui.small_button("OpenAI").clicked() {
                            self.settings_draft.base_url = "https://api.openai.com/v1".into();
                            self.settings_draft.model = "gpt-4o".into();
                        }
                        if ui.small_button("DeepSeek").clicked() {
                            self.settings_draft.base_url = "https://api.deepseek.com/v1".into();
                            self.settings_draft.model = "deepseek-chat".into();
                        }
                        if ui.small_button("Gemini").clicked() {
                            self.settings_draft.base_url =
                                "https://generativelanguage.googleapis.com/v1beta/openai/".into();
                            self.settings_draft.model = "gemini-2.5-pro".into();
                        }
                        if ui.small_button("AvalAI").clicked() {
                            self.settings_draft.base_url = "https://api.avalai.ir/v1".into();
                            self.settings_draft.model = "gpt-4o".into();
                        }
                        if ui.small_button("Ollama (Local)").clicked() {
                            self.settings_draft.base_url = "http://localhost:11434/v1".into();
                            self.settings_draft.model = "qwen2.5-coder:7b".into();
                            self.settings_draft.api_key = "ollama".into();
                        }
                    });

                    ui.separator();
                    egui::Grid::new("settings_grid")
                        .num_columns(2)
                        .spacing([12.0, 8.0])
                        .show(ui, |ui| {
                            ui.label("API Key:");
                            ui.add(
                                egui::TextEdit::singleline(&mut self.settings_draft.api_key)
                                    .password(true)
                                    .desired_width(330.0),
                            );
                            ui.end_row();

                            ui.label("Base URL:");
                            ui.add(
                                egui::TextEdit::singleline(&mut self.settings_draft.base_url)
                                    .desired_width(330.0),
                            );
                            ui.end_row();

                            ui.label("Model:");
                            ui.add(
                                egui::TextEdit::singleline(&mut self.settings_draft.model)
                                    .desired_width(330.0),
                            );
                            ui.end_row();

                            ui.label("Proxy (Optional):");
                            ui.add(
                                egui::TextEdit::singleline(&mut self.settings_draft.proxy)
                                    .hint_text("http://127.0.0.1:10809 or socks5://127.0.0.1:10808")
                                    .desired_width(330.0),
                            );
                            ui.end_row();

                            ui.label("Temperature:");
                            ui.add(egui::Slider::new(&mut self.settings_draft.temperature, 0.0..=1.0));
                            ui.end_row();

                            ui.label("Max Steps:");
                            ui.add(egui::Slider::new(&mut self.settings_draft.max_steps, 1..=30));
                            ui.end_row();
                        });

                    if !self.settings_feedback.is_empty() {
                        ui.add_space(4.0);
                        ui.label(RichText::new(&self.settings_feedback).color(ACCENT_GREEN));
                    }

                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if ui.button("💾 Save Settings").clicked() {
                            self.config = self.settings_draft.clone();
                            match self.config.save() {
                                Ok(_) => {
                                    self.settings_feedback = "Settings saved!".into();
                                }
                                Err(e) => {
                                    self.settings_feedback = e;
                                }
                            }
                        }
                        if ui.button("Close").clicked() {
                            self.show_settings = false;
                        }
                    });
                });
            if !open {
                self.show_settings = false;
            }
        }

        if self.show_new_file_modal {
            let mut open = self.show_new_file_modal;
            egui::Window::new("➕ Create New File")
                .open(&mut open)
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
                .show(ctx, |ui| {
                    ui.label("Relative file path (e.g. src/utils.rs or app.py):");
                    ui.add(
                        egui::TextEdit::singleline(&mut self.new_file_name)
                            .desired_width(300.0),
                    );
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        if ui.button("Create").clicked() {
                            let rel = self.new_file_name.trim().to_string();
                            if !rel.is_empty() {
                                let target = self.config.workspace_path().join(&rel);
                                if let Some(parent) = target.parent() {
                                    let _ = fs::create_dir_all(parent);
                                }
                                if fs::write(&target, "").is_ok() {
                                    self.refresh_explorer();
                                    self.open_file(target, rel);
                                    self.show_new_file_modal = false;
                                }
                            }
                        }
                        if ui.button("Cancel").clicked() {
                            self.show_new_file_modal = false;
                        }
                    });
                });
            if !open {
                self.show_new_file_modal = false;
            }
        }
    }
}

impl eframe::App for NinaApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll_agent_events();
        if self.is_busy || self.pending_approval.is_some() {
            ctx.request_repaint_after(std::time::Duration::from_millis(60));
        }

        self.draw_top_bar(ctx);
        self.draw_explorer_panel(ctx);
        self.draw_agent_panel(ctx);
        self.draw_terminal_panel(ctx);
        self.draw_editor_panel(ctx);
        self.draw_modals(ctx);
    }
}

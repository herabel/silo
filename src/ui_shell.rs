use crate::app::{split_user_directive, RollbackTarget, SettingsTab, SiloApp};
use crate::engine::{fetch_available_models, strip_tool_tags};
use crate::runtime_env::build_configured_system_prompt;
use crate::session::{
    ChatImageAttachment, ChatMessage, ContextConfig, CustomPromptMode, MessageRole, Session,
    ToolCallRecord, ToolStatus,
};
use crate::theme::{self, *};
use crate::ui_render::{render_message_content, render_welcome_hero};
use eframe::egui::{self, Color32, Frame, Margin, Pos2, Rect, RichText, Rounding, Stroke, Vec2};

enum TurnStepKind<'a> {
    Thinking(&'a str),
    ToolCall(&'a ToolCallRecord),
}

struct TurnStep<'a> {
    step_kind: TurnStepKind<'a>,
}

enum UiTurnItem<'a> {
    User {
        msg: &'a ChatMessage,
        idx: usize,
    },
    AssistantTurn {
        first_msg_id: String,
        last_msg_id: String,
        is_last_in_session: bool,
        process_steps: Vec<TurnStep<'a>>,
        content: String,
    },
}

fn summarize_tool_call(tc: &ToolCallRecord) -> (String, String) {
    let action = match tc.name.as_str() {
        "read_file" => "Read",
        "search_files" | "search" => "Search",
        "list_dir" => "List dir",
        "execute_python" | "python" => "Python",
        "run_command" => "Shell",
        "web_search" => "Web search",
        "arxiv_search" | "arxiv" => "arXiv search",
        "fetch_arxiv_paper" | "fetch_arxiv" | "arxiv_paper" => "arXiv paper",
        "fetch_page" | "fetch" => "Fetch",
        "run_skill" | "skill" => "Skill",
        _ => "Tool",
    }
    .to_string();

    let mut detail = String::new();

    if let Ok(v) = serde_json::from_str::<serde_json::Value>(&tc.arguments) {
        match tc.name.as_str() {
            "read_file" => {
                let p = v
                    .get("path")
                    .or_else(|| v.get("file_path"))
                    .or_else(|| v.get("Path"))
                    .and_then(|s| s.as_str())
                    .unwrap_or("");
                let file_name = std::path::Path::new(p)
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or(p);
                let start = v
                    .get("start")
                    .or_else(|| v.get("StartLine"))
                    .and_then(|n| n.as_u64());
                let end = v
                    .get("end")
                    .or_else(|| v.get("EndLine"))
                    .and_then(|n| n.as_u64());
                if let (Some(s), Some(e)) = (start, end) {
                    detail = format!("{} L{}-{}", file_name, s, e);
                } else if let Some(s) = start {
                    detail = format!("{} L{}", file_name, s);
                } else {
                    detail = file_name.to_string();
                }
            }
            "search_files" | "search" => {
                if let Some(pat) = v
                    .get("pattern")
                    .or_else(|| v.get("query"))
                    .and_then(|s| s.as_str())
                {
                    detail = format!("\"{}\"", pat);
                }
            }
            "web_search" | "arxiv_search" | "arxiv" => {
                if let Some(q) = v
                    .get("query")
                    .or_else(|| v.get("q"))
                    .and_then(|s| s.as_str())
                {
                    detail = format!("\"{}\"", q);
                }
            }
            "fetch_page" | "fetch" => {
                if let Some(u) = v.get("url").and_then(|s| s.as_str()) {
                    detail = u.to_string();
                }
            }
            "list_dir" => {
                if let Some(p) = v.get("path").and_then(|s| s.as_str()) {
                    detail = p.to_string();
                }
            }
            "execute_python" | "python" => {
                if let Some(c) = v.get("code").and_then(|s| s.as_str()) {
                    let first_line = c.lines().find(|l| !l.trim().is_empty()).unwrap_or("");
                    let end_pos = first_line
                        .char_indices()
                        .nth(54)
                        .map(|(i, _)| i)
                        .unwrap_or(first_line.len());
                    if first_line.len() > end_pos {
                        detail = format!("{}...", &first_line[..end_pos]);
                    } else if !first_line.is_empty() {
                        detail = first_line.to_string();
                    } else {
                        detail = "script".to_string();
                    }
                }
            }
            "run_command" => {
                if let Some(c) = v.get("cmd").and_then(|s| s.as_str()) {
                    let end_pos = c.char_indices().nth(54).map(|(i, _)| i).unwrap_or(c.len());
                    if c.len() > end_pos {
                        detail = format!("{}...", &c[..end_pos]);
                    } else {
                        detail = c.to_string();
                    }
                }
            }
            "run_skill" | "skill" => {
                let skill = v.get("skill").and_then(|s| s.as_str()).unwrap_or("");
                let script = v.get("script").and_then(|s| s.as_str()).unwrap_or("");
                if !skill.is_empty() {
                    detail = format!("{}/{}", skill, script);
                }
            }
            _ => {
                detail = tc.name.clone();
            }
        }
    }

    if detail.is_empty() {
        detail = tc.name.clone();
    }

    (action, detail)
}

impl SiloApp {
    pub fn render_ui(&mut self, ctx: &egui::Context) {
        self.handle_agent_events();

        // 0. Lock screen if vault is locked
        if !self.vault_unlocked {
            self.render_lock_screen(ctx);
            return;
        }

        // Global drag-and-drop and clipboard image paste + background channel polling
        self.poll_inputs_and_channels(ctx);

        // 1. Clean single-line top bar
        self.render_top_bar(ctx);

        // 2. Left session sidebar
        if self.show_sidebar {
            self.render_sidebar(ctx);
        }

        // 3. Bottom floating composer dock
        self.render_composer(ctx);

        // 4. Right runtime logs panel
        if self.show_process_panel {
            self.render_process_panel(ctx);
        }

        // 5. Main central chat canvas
        self.render_chat_area(ctx);

        // 6. Unified settings modal
        self.render_settings_modal(ctx);
    }

    fn poll_inputs_and_channels(&mut self, ctx: &egui::Context) {
        let dropped_files = ctx.input(|i| i.raw.dropped_files.clone());
        if !dropped_files.is_empty() {
            for file in dropped_files {
                if let Some(path) = file.path {
                    let is_img = path
                        .extension()
                        .and_then(|e| e.to_str())
                        .map(|ext| {
                            matches!(
                                ext.to_lowercase().as_str(),
                                "png" | "jpg" | "jpeg" | "webp" | "bmp" | "gif"
                            )
                        })
                        .unwrap_or(false);
                    if is_img {
                        self.attach_image_from_path(&path);
                    }
                } else if let Some(bytes) = file.bytes {
                    if let Ok(att) = ChatImageAttachment::from_image_bytes(&bytes) {
                        self.status_message =
                            format!("Attached image ({}x{} px)", att.width, att.height);
                        self.staged_images.push(att);
                    }
                }
            }
        }

        if ctx.input(|i| i.modifiers.ctrl && i.key_pressed(egui::Key::V)) {
            if let Ok(att) = ChatImageAttachment::from_clipboard() {
                let dims = format!("{}x{}", att.width, att.height);
                let kb = att.byte_size / 1024;
                self.status_message =
                    format!("Pasted image from clipboard ({} px, {} KB)", dims, kb);
                self.staged_images.push(att);
            }
        }

        if let Some(rx) = &mut self.tool_rx {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
            let mut completed = Vec::new();
            loop {
                match rx.try_recv() {
                    Ok(res) => completed.push(res),
                    Err(_) => break,
                }
            }
            for (tool_id, tool_name, ok, output) in completed {
                self.on_manual_tool_completed(tool_id, tool_name, ok, output);
            }
        }

        if let Some(rx) = &mut self.models_rx {
            if let Ok(models) = rx.try_recv() {
                if !models.is_empty() {
                    if self.selected_model.trim().is_empty() {
                        if let Some(loaded) = models.iter().find(|m| m.is_loaded) {
                            self.selected_model = loaded.id.clone();
                        } else if let Some(first) = models.first() {
                            self.selected_model = first.id.clone();
                        }
                    }
                    self.server_status_msg =
                        Some(format!("Connected. Found {} model(s).", models.len()));
                    self.available_models = models;
                } else {
                    self.server_status_msg = Some(
                        "Connection check returned 0 models (host unreachable or invalid endpoint)."
                            .to_string(),
                    );
                }
            }
        }

        if self.is_generating {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }
    }

    fn render_lock_screen(&mut self, ctx: &egui::Context) {
        egui::CentralPanel::default()
            .frame(Frame::none().fill(BG_SIDEBAR))
            .show(ctx, |ui| {
                let avail_w = ui.available_width();
                let avail_h = ui.available_height();
                let card_w = 380.0_f32.min(avail_w - 32.0);
                let pad_x = ((avail_w - card_w) / 2.0).max(16.0);
                let pad_y = ((avail_h - 290.0) * 0.42).max(24.0);

                ui.add_space(pad_y);
                ui.horizontal(|ui| {
                    ui.add_space(pad_x);
                    Frame::none()
                        .fill(BG_SURFACE)
                        .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                        .rounding(Rounding::same(14.0))
                        .shadow(egui::epaint::Shadow {
                            offset: Vec2::new(0.0, 12.0),
                            blur: 32.0,
                            spread: 0.0,
                            color: Color32::from_black_alpha(110),
                        })
                        .inner_margin(Margin::same(28.0))
                        .show(ui, |ui| {
                            ui.set_width(card_w - 56.0);

                            ui.horizontal(|ui| {
                                let (r, _) =
                                    ui.allocate_exact_size(Vec2::splat(30.0), egui::Sense::hover());
                                theme::draw_silo_mark(ui.painter(), r.center(), 12.0, ACCENT);
                                ui.add_space(8.0);
                                ui.label(
                                    RichText::new("Unlock Silo")
                                        .size(20.0)
                                        .strong()
                                        .color(TEXT_PRIMARY),
                                );
                            });

                            ui.add_space(8.0);
                            ui.label(
                                RichText::new(
                                    "Sessions are encrypted with ChaCha20-Poly1305 and Argon2id.",
                                )
                                .size(SIZE_UI)
                                .color(TEXT_MUTED),
                            );

                            ui.add_space(20.0);

                            let mut submit = false;
                            let edit = ui.add_sized(
                                [ui.available_width(), 38.0],
                                egui::TextEdit::singleline(&mut self.master_password_input)
                                    .password(true)
                                    .margin(Margin::symmetric(12.0, 9.0))
                                    .hint_text("Master password"),
                            );
                            if edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                                submit = true;
                            }

                            ui.add_space(14.0);

                            let can_submit = !self.master_password_input.is_empty();
                            if theme::primary_button(
                                ui,
                                "Unlock vault",
                                can_submit,
                                Vec2::new(ui.available_width(), 38.0),
                            )
                            .clicked()
                            {
                                submit = true;
                            }

                            if submit {
                                match self
                                    .vault_manager
                                    .unlock_with_password(&self.master_password_input)
                                {
                                    Ok(key) => {
                                        self.session_manager.set_vault_key(key);
                                        self.sessions = self.session_manager.load_all_sessions();
                                        if self.active_session_id.is_none() {
                                            if let Some(first) = self.sessions.first() {
                                                self.active_session_id = Some(first.id.clone());
                                            } else {
                                                let new_sess = Session::new(&self.selected_model);
                                                let _ = self.session_manager.save_session(&new_sess);
                                                self.active_session_id = Some(new_sess.id.clone());
                                                self.sessions.push(new_sess);
                                            }
                                        }
                                        self.vault_unlocked = true;
                                        if let Some(sess) = self.active_session() {
                                            let scratch = sess.scratchpad.clone();
                                            let board = sess.research_board.clone();
                                            crate::engine::set_active_scratchpad(&scratch);
                                            crate::engine::restore_global_research_board(board);
                                        }
                                        if let Some(enc_bytes) = &self.encrypted_api_key_backup {
                                            if self.api_key.is_empty() {
                                                if let Some(key) = &self.session_manager.vault_key {
                                                    if let Ok(dec) = key.decrypt(enc_bytes) {
                                                        self.api_key =
                                                            String::from_utf8_lossy(&dec).to_string();
                                                    }
                                                }
                                            }
                                        }
                                        self.master_password_input.clear();
                                        self.password_error = None;
                                    }
                                    Err(err) => {
                                        self.password_error = Some(err);
                                    }
                                }
                            }

                            if let Some(err) = &self.password_error {
                                ui.add_space(12.0);
                                ui.label(
                                    RichText::new(err).color(STATUS_ERR).size(SIZE_UI),
                                );
                            }
                        });
                });
            });
    }

    fn render_top_bar(&mut self, ctx: &egui::Context) {
        egui::TopBottomPanel::top("top_bar")
            .exact_height(46.0)
            .frame(
                Frame::none()
                    .fill(BG_TOPBAR)
                    .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                    .inner_margin(Margin::symmetric(12.0, 6.0)),
            )
            .show(ctx, |ui| {
                let mut open_ctx_settings = false;

                ui.horizontal_centered(|ui| {
                    // Right-aligned utilities first so they never clip
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        // Logs panel icon toggle
                        let logs_count = self.process_logs.len();
                        let logs_tip = if logs_count > 0 {
                            format!("Runtime logs ({})", logs_count)
                        } else {
                            "Toggle runtime logs".to_string()
                        };
                        let logs_resp = theme::icon_button(
                            ui,
                            Vec2::new(30.0, 28.0),
                            self.show_process_panel,
                            &logs_tip,
                            theme::draw_terminal_icon,
                        );
                        if logs_count > 0 && !self.show_process_panel {
                            let dot_pos = Pos2::new(
                                logs_resp.rect.right() - 5.0,
                                logs_resp.rect.top() + 5.0,
                            );
                            ui.painter().circle_filled(dot_pos, 3.0, ACCENT);
                        }
                        if logs_resp.clicked() {
                            self.show_process_panel = !self.show_process_panel;
                        }

                        ui.add_space(6.0);

                        // Model selector or inline model text override
                        let edit_label = if self.editing_model_inline { "Done" } else { "Edit" };
                        if theme::ghost_button(ui, edit_label, self.editing_model_inline)
                            .on_hover_text("Edit model identifier manually")
                            .clicked()
                        {
                            self.editing_model_inline = !self.editing_model_inline;
                        }

                        if self.editing_model_inline {
                            let re = ui.add(
                                egui::TextEdit::singleline(&mut self.selected_model)
                                    .desired_width(180.0)
                                    .font(egui::TextStyle::Monospace)
                                    .hint_text("model-id"),
                            );
                            if re.lost_focus()
                                || (re.changed() && ui.input(|i| i.key_pressed(egui::Key::Enter)))
                            {
                                self.editing_model_inline = false;
                                let new_m = self.selected_model.clone();
                                if let Some(sess) = self.active_session_mut() {
                                    sess.active_model = new_m;
                                }
                                self.save_active_session();
                                self.save_config();
                            }
                        } else if !self.available_models.is_empty() {
                            let prev_model = self.selected_model.clone();
                            egui::ComboBox::from_id_salt("model_selector")
                                .width(190.0)
                                .selected_text(
                                    RichText::new(&self.selected_model)
                                        .color(TEXT_PRIMARY)
                                        .monospace()
                                        .size(12.0),
                                )
                                .show_ui(ui, |ui| {
                                    for m in &self.available_models {
                                        let label = if m.is_loaded {
                                            format!("● {}", m.id)
                                        } else {
                                            format!("○ {}", m.id)
                                        };
                                        ui.selectable_value(
                                            &mut self.selected_model,
                                            m.id.clone(),
                                            label,
                                        );
                                    }
                                });
                            if self.selected_model != prev_model {
                                let new_m = self.selected_model.clone();
                                if let Some(sess) = self.active_session_mut() {
                                    sess.active_model = new_m;
                                }
                                self.save_active_session();
                                self.save_config();
                            }
                        } else {
                            let model_btn = ui
                                .add(
                                    egui::Button::new(
                                        RichText::new(&self.selected_model)
                                            .color(TEXT_PRIMARY)
                                            .monospace()
                                            .size(12.0),
                                    )
                                    .fill(BG_SURFACE)
                                    .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                                    .rounding(Rounding::same(7.0)),
                                )
                                .on_hover_text("Click to edit model identifier");
                            if model_btn.clicked() {
                                self.editing_model_inline = true;
                            }
                        }

                        ui.add_space(10.0);

                        // Compact Context Usage indicator (clicks open Context settings)
                        if let Some(sess) = self.active_session() {
                            let ctx_max = sess.context_config.context_window_tokens.max(1);
                            let est_tokens: usize = sess
                                .messages
                                .iter()
                                .map(|m| m.content.len() / 4 + 12)
                                .sum();
                            let (used_tok, is_exact) = match self.last_prompt_tokens {
                                Some(pt) => (pt + self.last_completion_tokens.unwrap_or(0), true),
                                None => (est_tokens, false),
                            };
                            let pct = ((used_tok as f32 / ctx_max as f32) * 100.0).min(100.0);
                            let ctx_color = if pct >= 85.0 {
                                STATUS_ERR
                            } else if pct >= 65.0 {
                                STATUS_WARN
                            } else {
                                TEXT_MUTED
                            };
                            let fmt_k = |n: usize| -> String {
                                if n >= 1000 {
                                    format!("{:.1}k", n as f32 / 1000.0)
                                } else {
                                    n.to_string()
                                }
                            };
                            let prefix = if is_exact { "" } else { "~" };
                            let ctx_text = format!(
                                "{}{}/{} ({:.0}%)",
                                prefix,
                                fmt_k(used_tok),
                                fmt_k(ctx_max),
                                pct
                            );
                            let hover = format!(
                                "{}: {} / {} tokens ({:.1}%)\nLast completion: {} tok | TPS: {} | TTFT: {} ms\nSubagent concurrency: {}\nClick to open Context settings",
                                if is_exact {
                                    "Server-reported context"
                                } else {
                                    "Estimated context"
                                },
                                used_tok,
                                ctx_max,
                                pct,
                                self.last_completion_tokens
                                    .map(|x| x.to_string())
                                    .unwrap_or_else(|| "N/A".to_string()),
                                self.last_tps
                                    .map(|t| format!("{:.1} tok/s", t))
                                    .unwrap_or_else(|| "N/A".to_string()),
                                self.last_ttft_ms
                                    .map(|ms| ms.to_string())
                                    .unwrap_or_else(|| "N/A".to_string()),
                                self.subagent_concurrency
                            );

                            let ctx_resp = ui
                                .add(
                                    egui::Button::new(
                                        RichText::new(ctx_text)
                                            .color(ctx_color)
                                            .monospace()
                                            .size(11.5),
                                    )
                                    .fill(Color32::TRANSPARENT)
                                    .stroke(Stroke::NONE)
                                    .rounding(Rounding::same(6.0)),
                                )
                                .on_hover_text(hover);
                            if ctx_resp.clicked() {
                                open_ctx_settings = true;
                            }
                        }

                        ui.add_space(6.0);

                        // Minimal live status indicator (dot + label, no heavy box)
                        let (status_dot, status_label) = if self.is_generating {
                            (STATUS_WARN, "Working")
                        } else {
                            (STATUS_OK, "Ready")
                        };
                        ui.label(
                            RichText::new(status_label)
                                .color(if self.is_generating {
                                    STATUS_WARN
                                } else {
                                    TEXT_MUTED
                                })
                                .size(12.0),
                        );
                        let (dot_r, _) =
                            ui.allocate_exact_size(Vec2::splat(8.0), egui::Sense::hover());
                        ui.painter()
                            .circle_filled(dot_r.center(), 3.2, status_dot);

                        // Left-aligned group in remaining space
                        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                            let sb_resp = theme::icon_button(
                                ui,
                                Vec2::new(30.0, 28.0),
                                false,
                                if self.show_sidebar {
                                    "Hide sidebar"
                                } else {
                                    "Show sidebar"
                                },
                                |p, r, c| theme::draw_sidebar_icon(p, r, c, self.show_sidebar),
                            );
                            if sb_resp.clicked() {
                                self.show_sidebar = !self.show_sidebar;
                            }

                            ui.add_space(6.0);

                            // Brand mark + Wordmark
                            let (mark_r, _) =
                                ui.allocate_exact_size(Vec2::splat(20.0), egui::Sense::hover());
                            theme::draw_silo_mark(ui.painter(), mark_r.center(), 7.5, ACCENT);
                            ui.add_space(2.0);
                            ui.label(
                                RichText::new("Silo")
                                    .color(TEXT_PRIMARY)
                                    .strong()
                                    .size(15.0),
                            );

                            // Subtle separator & active session title (pixel-accurate truncation)
                            if let Some(sess) = self.active_session() {
                                ui.add_space(6.0);
                                ui.label(RichText::new("/").color(TEXT_FAINT).size(13.0));
                                ui.add_space(6.0);

                                ui.add(
                                    egui::Label::new(
                                        RichText::new(&sess.title)
                                            .color(TEXT_MUTED)
                                            .size(SIZE_UI),
                                    )
                                    .truncate(),
                                );
                            }
                        });
                    });
                });

                if open_ctx_settings {
                    if self.show_settings_modal && self.settings_tab == SettingsTab::Context {
                        self.show_settings_modal = false;
                    } else {
                        self.show_settings_modal = true;
                        self.settings_tab = SettingsTab::Context;
                    }
                }
            });
    }

    fn render_sidebar(&mut self, ctx: &egui::Context) {
        egui::SidePanel::left("sessions_sidebar")
            .frame(
                Frame::none()
                    .fill(BG_SIDEBAR)
                    .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                    .inner_margin(Margin::symmetric(10.0, 12.0)),
            )
            .default_width(256.0)
            .width_range(210.0..=340.0)
            .show(ctx, |ui| {
                let side_w = ui.available_width();

                ui.with_layout(egui::Layout::bottom_up(egui::Align::LEFT), |ui| {
                    // Bottom pinned footer: Settings & Host status
                    let is_settings_open = self.show_settings_modal;
                    let (rect, resp) =
                        ui.allocate_exact_size(Vec2::new(side_w, 34.0), egui::Sense::click());
                    let hovered = resp.hovered();
                    let bg = if is_settings_open {
                        BG_SURFACE_ACTIVE
                    } else if hovered {
                        BG_SURFACE
                    } else {
                        Color32::TRANSPARENT
                    };
                    ui.painter().rect_filled(rect, Rounding::same(8.0), bg);

                    let icon_rect = Rect::from_center_size(
                        Pos2::new(rect.left() + 18.0, rect.center().y),
                        Vec2::splat(16.0),
                    );
                    let fg = if is_settings_open {
                        ACCENT
                    } else if hovered {
                        TEXT_PRIMARY
                    } else {
                        TEXT_MUTED
                    };
                    theme::draw_settings_icon(ui.painter(), icon_rect, fg);
                    ui.painter().text(
                        Pos2::new(rect.left() + 34.0, rect.center().y),
                        egui::Align2::LEFT_CENTER,
                        "Settings",
                        egui::FontId::new(SIZE_UI, egui::FontFamily::Proportional),
                        if is_settings_open || hovered {
                            TEXT_PRIMARY
                        } else {
                            TEXT_MUTED
                        },
                    );
                    if resp.clicked() {
                        self.show_settings_modal = !self.show_settings_modal;
                    }

                    ui.add_space(2.0);

                    // Host endpoint quick link
                    let host_label = if self.server_url.contains("127.0.0.1")
                        || self.server_url.contains("localhost")
                    {
                        if let Some(port_idx) = self.server_url.rfind(':') {
                            format!(
                                "Localhost :{}",
                                &self.server_url[port_idx + 1..].trim_end_matches('/')
                            )
                        } else {
                            "Local host".to_string()
                        }
                    } else {
                        "Remote endpoint".to_string()
                    };
                    let (h_rect, h_resp) =
                        ui.allocate_exact_size(Vec2::new(side_w, 32.0), egui::Sense::click());
                    if h_resp.hovered() {
                        ui.painter()
                            .rect_filled(h_rect, Rounding::same(8.0), BG_SURFACE);
                    }
                    let h_icon = Rect::from_center_size(
                        Pos2::new(h_rect.left() + 18.0, h_rect.center().y),
                        Vec2::splat(15.0),
                    );
                    theme::draw_server_icon(
                        ui.painter(),
                        h_icon,
                        if h_resp.hovered() {
                            TEXT_PRIMARY
                        } else {
                            TEXT_FAINT
                        },
                    );
                    ui.painter().text(
                        Pos2::new(h_rect.left() + 34.0, h_rect.center().y),
                        egui::Align2::LEFT_CENTER,
                        host_label,
                        egui::FontId::new(12.0, egui::FontFamily::Monospace),
                        if h_resp.hovered() {
                            TEXT_PRIMARY
                        } else {
                            TEXT_MUTED
                        },
                    );
                    if h_resp.clicked() {
                        self.show_settings_modal = true;
                        self.settings_tab = SettingsTab::Server;
                    }

                    ui.add_space(6.0);
                    theme::hairline_divider(ui);
                    ui.add_space(6.0);

                    // Top + Session list filling remaining space
                    ui.with_layout(egui::Layout::top_down(egui::Align::LEFT), |ui| {
                        // New session button
                        let (new_rect, new_resp) =
                            ui.allocate_exact_size(Vec2::new(side_w, 34.0), egui::Sense::click());
                        let new_hov = new_resp.hovered();
                        ui.painter().rect(
                            new_rect,
                            Rounding::same(8.0),
                            if new_hov {
                                BG_SURFACE_HOVER
                            } else {
                                BG_SURFACE
                            },
                            Stroke::new(1.0_f32,
                                if new_hov {
                                    BORDER_STRONG
                                } else {
                                    BORDER_SUBTLE
                                },
                            ),
                        );
                        let plus_r = Rect::from_center_size(
                            Pos2::new(new_rect.left() + 18.0, new_rect.center().y),
                            Vec2::splat(14.0),
                        );
                        theme::draw_plus_icon(
                            ui.painter(),
                            plus_r,
                            if new_hov { ACCENT } else { TEXT_PRIMARY },
                        );
                        ui.painter().text(
                            Pos2::new(new_rect.left() + 34.0, new_rect.center().y),
                            egui::Align2::LEFT_CENTER,
                            "New session",
                            egui::FontId::new(SIZE_UI, egui::FontFamily::Name("bold".into())),
                            TEXT_PRIMARY,
                        );
                        if new_resp.clicked() {
                            self.new_chat();
                        }

                        ui.add_space(8.0);

                        // Search box with painted magnifying glass
                        Frame::none()
                            .fill(BG_INPUT)
                            .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                            .rounding(Rounding::same(8.0))
                            .inner_margin(Margin::symmetric(8.0, 5.0))
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    let (sr, _) = ui.allocate_exact_size(
                                        Vec2::splat(15.0),
                                        egui::Sense::hover(),
                                    );
                                    theme::draw_search_icon(ui.painter(), sr, TEXT_FAINT);
                                    let filter_w = ui.available_width();
                                    crate::unicode_text::show_unicode_text_edit(
                                        ui,
                                        "session_filter_input",
                                        &mut self.session_filter,
                                        false,
                                        |e| {
                                            e.hint_text("Search sessions")
                                                .desired_width(filter_w)
                                                .font(egui::TextStyle::Small)
                                                .frame(false)
                                        },
                                    );
                                });
                            });

                        ui.add_space(10.0);

                        // Scrollable session list
                        egui::ScrollArea::vertical()
                            .auto_shrink([false; 2])
                            .show(ui, |ui| {
                                let filter = self.session_filter.to_lowercase();
                                let active_id = self.active_session_id.clone();
                                let mut to_switch = None;
                                let mut to_delete = None;
                                let total_w = ui.available_width();

                                for sess in &self.sessions {
                                    if !filter.is_empty()
                                        && !sess.title.to_lowercase().contains(&filter)
                                    {
                                        continue;
                                    }

                                    let is_active = Some(&sess.id) == active_id.as_ref();
                                    let (rect, resp) = ui.allocate_exact_size(
                                        Vec2::new(total_w, 34.0),
                                        egui::Sense::click(),
                                    );
                                    let is_hovered = resp.hovered();

                                    let bg_color = if is_active {
                                        BG_SURFACE
                                    } else if is_hovered {
                                        Color32::from_rgb(19, 19, 23)
                                    } else {
                                        Color32::TRANSPARENT
                                    };

                                    let painter = ui.painter();
                                    painter.rect_filled(rect, Rounding::same(7.0), bg_color);

                                    // Subtle warm amber left indicator for active session
                                    if is_active {
                                        let bar = Rect::from_min_max(
                                            Pos2::new(rect.left() + 2.0, rect.top() + 8.0),
                                            Pos2::new(rect.left() + 4.5, rect.bottom() - 8.0),
                                        );
                                        painter.rect_filled(bar, Rounding::same(1.5), ACCENT);
                                    }

                                    let text_color = if is_active {
                                        TEXT_PRIMARY
                                    } else if is_hovered {
                                        TEXT_BODY
                                    } else {
                                        TEXT_MUTED
                                    };

                                    let max_title_chars =
                                        ((total_w - 44.0) / 7.2).max(10.0) as usize;
                                    let title_text =
                                        if sess.title.chars().count() > max_title_chars {
                                            format!(
                                                "{}...",
                                                sess.title
                                                    .chars()
                                                    .take(max_title_chars.saturating_sub(3))
                                                    .collect::<String>()
                                            )
                                        } else {
                                            sess.title.clone()
                                        };

                                    painter.text(
                                        Pos2::new(rect.left() + 12.0, rect.center().y),
                                        egui::Align2::LEFT_CENTER,
                                        title_text,
                                        egui::FontId::new(
                                            SIZE_UI,
                                            if is_active {
                                                egui::FontFamily::Name("bold".into())
                                            } else {
                                                egui::FontFamily::Proportional
                                            },
                                        ),
                                        text_color,
                                    );

                                    // Delete button revealed on hover
                                    let del_rect = Rect::from_center_size(
                                        Pos2::new(rect.right() - 14.0, rect.center().y),
                                        Vec2::splat(20.0),
                                    );
                                    let del_resp = ui.interact(
                                        del_rect,
                                        ui.id().with(&sess.id).with("del"),
                                        egui::Sense::click(),
                                    );
                                    if del_resp.hovered() {
                                        painter.rect_filled(
                                            del_rect,
                                            Rounding::same(5.0),
                                            STATUS_ERR_SOFT,
                                        );
                                        theme::draw_close_icon(painter, del_rect, STATUS_ERR);
                                    } else if is_hovered {
                                        theme::draw_close_icon(painter, del_rect, TEXT_FAINT);
                                    }

                                    if del_resp.clicked() {
                                        to_delete = Some(sess.id.clone());
                                    } else if resp.clicked() {
                                        to_switch = Some(sess.id.clone());
                                    }

                                    ui.add_space(2.0);
                                }

                                if let Some(id) = to_switch {
                                    self.switch_session(id);
                                }
                                if let Some(id) = to_delete {
                                    self.session_manager.delete_session(&id);
                                    self.sessions.retain(|s| s.id != id);
                                    if self.active_session_id.as_deref() == Some(&id) {
                                        self.active_session_id =
                                            self.sessions.first().map(|s| s.id.clone());
                                    }
                                }
                            });
                    });
                });
            });
    }

    fn render_composer(&mut self, ctx: &egui::Context) {
        egui::TopBottomPanel::bottom("bottom_input_v4")
            .resizable(false)
            .max_height(210.0)
            .frame(
                Frame::none()
                    .fill(BG_CANVAS)
                    .inner_margin(Margin {
                        left: 16.0,
                        right: 16.0,
                        top: 4.0,
                        bottom: 14.0,
                    }),
            )
            .show(ctx, |ui| {
                let max_dock_w = 780.0;
                let avail_w = ui.available_width();
                let pad_x = ((avail_w - max_dock_w) / 2.0).max(4.0);
                let mut toggle_deep = false;

                ui.horizontal(|ui| {
                    ui.add_space(pad_x);
                    ui.vertical(|ui| {
                        ui.set_max_width(max_dock_w.min(avail_w - 8.0));

                        // Check if input has focus for subtle warm accent border
                        let input_id = ui.make_persistent_id("main_chat_input");
                        let has_focus = ctx.memory(|m| m.has_focus(input_id));

                        Frame::none()
                            .fill(BG_SURFACE)
                            .stroke(Stroke::new(1.0_f32,
                                if has_focus {
                                    ACCENT_BORDER
                                } else {
                                    BORDER_DEFAULT
                                },
                            ))
                            .rounding(Rounding::same(14.0))
                            .shadow(egui::epaint::Shadow {
                                offset: Vec2::new(0.0, 4.0),
                                blur: 16.0,
                                spread: 0.0,
                                color: Color32::from_black_alpha(55),
                            })
                            .inner_margin(Margin::symmetric(14.0, 10.0))
                            .show(ui, |ui| {
                                // Staged image attachments
                                if !self.staged_images.is_empty() {
                                    let mut remove_idx = None;
                                    ui.horizontal_wrapped(|ui| {
                                        for (idx, att) in self.staged_images.iter().enumerate() {
                                            Frame::none()
                                                .fill(BG_INPUT)
                                                .stroke(Stroke::new(1.0_f32, BORDER_DEFAULT))
                                                .rounding(Rounding::same(8.0))
                                                .inner_margin(Margin::same(5.0))
                                                .show(ui, |ui| {
                                                    ui.horizontal(|ui| {
                                                        if let Some(bytes) = att.raw_bytes() {
                                                            ui.add(
                                                                egui::Image::from_bytes(
                                                                    format!(
                                                                        "bytes://staged_{}.png",
                                                                        att.id
                                                                    ),
                                                                    bytes,
                                                                )
                                                                .max_height(40.0)
                                                                .max_width(60.0)
                                                                .rounding(Rounding::same(5.0)),
                                                            );
                                                        }
                                                        ui.vertical(|ui| {
                                                            ui.label(
                                                                RichText::new(format!(
                                                                    "{}x{}",
                                                                    att.width, att.height
                                                                ))
                                                                .size(11.0)
                                                                .strong()
                                                                .color(TEXT_PRIMARY),
                                                            );
                                                            ui.label(
                                                                RichText::new(format!(
                                                                    "{} KB",
                                                                    att.byte_size / 1024
                                                                ))
                                                                .size(10.5)
                                                                .color(TEXT_MUTED),
                                                            );
                                                        });
                                                        if theme::icon_button(
                                                            ui,
                                                            Vec2::splat(20.0),
                                                            false,
                                                            "Remove image",
                                                            theme::draw_close_icon,
                                                        )
                                                        .clicked()
                                                        {
                                                            remove_idx = Some(idx);
                                                        }
                                                    });
                                                });
                                            ui.add_space(4.0);
                                        }
                                    });
                                    if let Some(idx) = remove_idx {
                                        self.staged_images.remove(idx);
                                    }
                                    ui.add_space(6.0);
                                }

                                // Multiline input
                                let input_response = egui::ScrollArea::vertical()
                                    .id_salt("bottom_input_text_scroll")
                                    .max_height(104.0)
                                    .auto_shrink([false, true])
                                    .show(ui, |ui| {
                                        crate::unicode_text::show_unicode_text_edit(
                                            ui,
                                            "main_chat_input",
                                            &mut self.input_text,
                                            true,
                                            |e| {
                                                e.hint_text(
                                                    "Ask Silo, or type /deep, /calc, /run, /skill (Ctrl+Enter to send)",
                                                )
                                                .desired_rows(2)
                                                .desired_width(f32::INFINITY)
                                                .font(egui::TextStyle::Body)
                                                .frame(false)
                                            },
                                        )
                                    })
                                    .inner;

                                if input_response.has_focus()
                                    && ui.input(|i| i.modifiers.ctrl && i.key_pressed(egui::Key::V))
                                {
                                    if let Ok(att) = ChatImageAttachment::from_clipboard() {
                                        let dims = format!("{}x{}", att.width, att.height);
                                        let kb = att.byte_size / 1024;
                                        self.status_message = format!(
                                            "Attached clipboard image ({} px, {} KB)",
                                            dims, kb
                                        );
                                        self.staged_images.push(att);
                                    }
                                }

                                if input_response.has_focus()
                                    && ui.input(|i| {
                                        i.key_pressed(egui::Key::Enter) && i.modifiers.ctrl
                                    })
                                {
                                    self.send_message();
                                }

                                ui.add_space(8.0);

                                // Composer bottom toolbar (vertically centered row)
                                ui.allocate_ui_with_layout(
                                    Vec2::new(ui.available_width(), 28.0),
                                    egui::Layout::left_to_right(egui::Align::Center),
                                    |ui| {
                                    // Attach image icon button
                                    if theme::icon_button(
                                        ui,
                                        Vec2::new(28.0, 26.0),
                                        false,
                                        "Paste image from clipboard (Ctrl+V) or drag & drop",
                                        theme::draw_image_icon,
                                    )
                                    .clicked()
                                    {
                                        self.paste_image_from_clipboard();
                                    }

                                    // Deep Research toggle
                                    let is_deep = self
                                        .active_session()
                                        .map(|s| s.is_deep_research)
                                        .unwrap_or(false);
                                    if theme::toggle_chip(
                                        ui,
                                        "Deep",
                                        is_deep,
                                        "Iterative multi-turn web & academic research mode",
                                    )
                                    .clicked()
                                    {
                                        toggle_deep = true;
                                    }

                                    // Persistent Manager toggle
                                    if theme::toggle_chip(
                                        ui,
                                        "Persistent",
                                        self.persistent_mode,
                                        "Manager / Worker / Verifier loop with isolated subagents",
                                    )
                                    .clicked()
                                    {
                                        self.persistent_mode = !self.persistent_mode;
                                        self.save_config();
                                    }

                                    // Compact Effort selector
                                    let effort_label = match self.reasoning_effort.as_deref() {
                                        Some("off") => "Effort: Off",
                                        Some("low") => "Effort: Low",
                                        Some("high") => "Effort: High",
                                        Some("xhigh") => "Effort: XHigh",
                                        _ => "Effort: Auto",
                                    };
                                    let prev_effort = self.reasoning_effort.clone();
                                    egui::ComboBox::from_id_salt("composer_effort_combo")
                                        .selected_text(
                                            RichText::new(effort_label)
                                                .color(TEXT_MUTED)
                                                .size(12.0),
                                        )
                                        .width(96.0)
                                        .show_ui(ui, |ui| {
                                            ui.selectable_value(
                                                &mut self.reasoning_effort,
                                                None,
                                                "Auto (Default)",
                                            );
                                            ui.selectable_value(
                                                &mut self.reasoning_effort,
                                                Some("off".to_string()),
                                                "Off",
                                            );
                                            ui.selectable_value(
                                                &mut self.reasoning_effort,
                                                Some("low".to_string()),
                                                "Low",
                                            );
                                            ui.selectable_value(
                                                &mut self.reasoning_effort,
                                                Some("high".to_string()),
                                                "High",
                                            );
                                            ui.selectable_value(
                                                &mut self.reasoning_effort,
                                                Some("xhigh".to_string()),
                                                "XHigh",
                                            );
                                        });
                                    if self.reasoning_effort != prev_effort {
                                        self.save_config();
                                    }

                                    // Quick command menu button
                                    ui.menu_button(
                                        RichText::new("/ Commands").color(TEXT_MUTED).size(12.0),
                                        |ui| {
                                            if ui.button("/deep   Deep technical research").clicked()
                                            {
                                                self.input_text = "/deep ".to_string();
                                                ui.close_menu();
                                            }
                                            if ui.button("/calc   Python sandbox").clicked() {
                                                self.input_text = "/calc ".to_string();
                                                ui.close_menu();
                                            }
                                            if ui.button("/run    Host shell command").clicked() {
                                                self.input_text = "/run ".to_string();
                                                ui.close_menu();
                                            }
                                            if ui.button("/skill  Run agent skill").clicked() {
                                                self.input_text = "/skill ".to_string();
                                                ui.close_menu();
                                            }
                                            ui.separator();
                                            if ui.button("Clear conversation").clicked() {
                                                if let Some(sess) = self.active_session_mut() {
                                                    sess.messages.clear();
                                                }
                                                self.save_active_session();
                                                ui.close_menu();
                                            }
                                        },
                                    );

                                    // Right side: Send / Stop primary action + subtle telemetry
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            if self.is_generating {
                                                let (rect, resp) = ui.allocate_exact_size(
                                                    Vec2::new(76.0, 28.0),
                                                    egui::Sense::click(),
                                                );
                                                let fill = if resp.hovered() {
                                                    Color32::from_rgb(64, 24, 28)
                                                } else {
                                                    STATUS_ERR_SOFT
                                                };
                                                ui.painter().rect(
                                                    rect,
                                                    Rounding::same(8.0),
                                                    fill,
                                                    Stroke::new(1.0_f32, STATUS_ERR_BORDER),
                                                );
                                                let sq = Rect::from_center_size(
                                                    Pos2::new(rect.left() + 18.0, rect.center().y),
                                                    Vec2::splat(14.0),
                                                );
                                                theme::draw_stop_icon(ui.painter(), sq, STATUS_ERR);
                                                ui.painter().text(
                                                    Pos2::new(rect.left() + 32.0, rect.center().y),
                                                    egui::Align2::LEFT_CENTER,
                                                    "Stop",
                                                    egui::FontId::new(
                                                        SIZE_UI,
                                                        egui::FontFamily::Name("bold".into()),
                                                    ),
                                                    STATUS_ERR,
                                                );
                                                if resp.clicked() {
                                                    self.cancel_current_generation();
                                                }
                                            } else {
                                                let can_send = !self.input_text.trim().is_empty()
                                                    || !self.staged_images.is_empty();
                                                let (rect, resp) = ui.allocate_exact_size(
                                                    Vec2::new(32.0, 28.0),
                                                    if can_send {
                                                        egui::Sense::click()
                                                    } else {
                                                        egui::Sense::hover()
                                                    },
                                                );
                                                let fill = if !can_send {
                                                    BG_SURFACE_HOVER
                                                } else if resp.hovered() {
                                                    ACCENT_HOVER
                                                } else {
                                                    ACCENT
                                                };
                                                let fg = if can_send {
                                                    ACCENT_ON_FILL
                                                } else {
                                                    TEXT_FAINT
                                                };
                                                ui.painter().rect_filled(
                                                    rect,
                                                    Rounding::same(8.0),
                                                    fill,
                                                );
                                                let arrow_r = Rect::from_center_size(
                                                    rect.center(),
                                                    Vec2::splat(16.0),
                                                );
                                                theme::draw_send_icon(ui.painter(), arrow_r, fg);
                                                let resp = resp.on_hover_text("Send (Ctrl+Enter)");
                                                if can_send && resp.clicked() {
                                                    self.send_message();
                                                }
                                            }

                                            ui.add_space(8.0);

                                            // Compact speed / affinity telemetry (clickable to reset affinity)
                                            if let Some(sess) = self.active_session() {
                                                let speed_text = match (
                                                    sess.routing.last_tps,
                                                    sess.routing.last_ttft_ms,
                                                ) {
                                                    (Some(tps), Some(ttft)) => {
                                                        format!("{:.1} t/s · {}ms", tps, ttft)
                                                    }
                                                    (Some(tps), None) => format!("{:.1} t/s", tps),
                                                    _ => String::new(),
                                                };
                                                if !speed_text.is_empty() {
                                                    let speed_col =
                                                        if sess.routing.consecutive_slow_turns > 0 {
                                                            STATUS_WARN
                                                        } else {
                                                            TEXT_FAINT
                                                        };
                                                    let r = ui
                                                        .add(
                                                            egui::Label::new(
                                                                RichText::new(speed_text)
                                                                    .monospace()
                                                                    .size(11.5)
                                                                    .color(speed_col),
                                                            )
                                                            .sense(egui::Sense::click()),
                                                        )
                                                        .on_hover_text(
                                                            "Sticky instance routing telemetry. Click to reset affinity.",
                                                        );
                                                    if r.clicked() {
                                                        if let Some(s) = self.active_session_mut() {
                                                            s.routing.pinned_instance_id = None;
                                                            s.routing.consecutive_slow_turns = 0;
                                                            s.routing.manual_override = false;
                                                        }
                                                        self.save_active_session();
                                                        self.process_logs.push(
                                                            "[Router] Session affinity reset by user."
                                                                .to_string(),
                                                        );
                                                    }
                                                } else if self.status_message != "Ready" {
                                                    ui.label(
                                                        RichText::new(&self.status_message)
                                                            .color(TEXT_FAINT)
                                                            .size(11.5),
                                                    );
                                                }
                                            }
                                        },
                                    );
                                });
                            });
                    });
                    ui.add_space(pad_x);
                });

                if toggle_deep {
                    let new_val = if let Some(s) = self.active_session_mut() {
                        s.is_deep_research = !s.is_deep_research;
                        s.is_deep_research
                    } else {
                        false
                    };
                    self.is_deep_active = new_val;
                    self.save_active_session();
                }
            });
    }

    fn render_process_panel(&mut self, ctx: &egui::Context) {
        egui::SidePanel::right("process_panel")
            .frame(
                Frame::none()
                    .fill(BG_SIDEBAR)
                    .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                    .inner_margin(Margin::symmetric(14.0, 12.0)),
            )
            .default_width(370.0)
            .width_range(290.0..=580.0)
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    let (tr, _) =
                        ui.allocate_exact_size(Vec2::splat(16.0), egui::Sense::hover());
                    theme::draw_terminal_icon(ui.painter(), tr, ACCENT);
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new("Runtime logs")
                            .color(TEXT_PRIMARY)
                            .strong()
                            .size(SIZE_BODY),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if theme::icon_button(
                            ui,
                            Vec2::splat(24.0),
                            false,
                            "Close panel",
                            theme::draw_close_icon,
                        )
                        .clicked()
                        {
                            self.show_process_panel = false;
                        }
                        if theme::ghost_button(ui, "Clear", false).clicked() {
                            self.process_logs.clear();
                        }
                        if let Some(payload) = &self.last_request_payload {
                            if theme::ghost_button(ui, "Copy JSON", false)
                                .on_hover_text("Copy last request payload sent to inference server")
                                .clicked()
                            {
                                ui.output_mut(|o| o.copied_text = payload.clone());
                                self.status_message = "Copied request JSON payload".to_string();
                            }
                        }
                    });
                });

                ui.add_space(8.0);
                theme::hairline_divider(ui);
                ui.add_space(10.0);

                egui::ScrollArea::vertical()
                    .stick_to_bottom(true)
                    .auto_shrink([false; 2])
                    .show(ui, |ui| {
                        if self.process_logs.is_empty() {
                            ui.label(
                                RichText::new(
                                    "No runtime logs yet.\nRun /deep, /calc, or /run to inspect live tool execution and stream telemetry.",
                                )
                                .color(TEXT_FAINT)
                                .size(SIZE_UI),
                            );
                        } else {
                            for (i, log) in self.process_logs.iter().enumerate() {
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(log)
                                            .monospace()
                                            .color(TEXT_BODY)
                                            .size(11.5),
                                    )
                                    .selectable(true)
                                    .wrap(),
                                );
                                if i + 1 < self.process_logs.len() {
                                    ui.add_space(8.0);
                                    theme::hairline_divider(ui);
                                    ui.add_space(8.0);
                                }
                            }
                        }
                    });
            });
    }

    fn render_chat_area(&mut self, ctx: &egui::Context) {
        egui::CentralPanel::default()
            .frame(
                Frame::none()
                    .fill(BG_CANVAS)
                    .inner_margin(Margin::symmetric(20.0, 12.0)),
            )
            .show(ctx, |ui| {
                let has_messages = self
                    .active_session()
                    .map(|s| !s.messages.is_empty())
                    .unwrap_or(false);

                if !has_messages && !self.is_generating {
                    egui::ScrollArea::vertical()
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            if let Some(action) =
                                render_welcome_hero(ui, &self.selected_model, &self.server_url)
                            {
                                self.input_text = action;
                            }
                        });
                    return;
                }

                let mut manual_tool_action = None;
                let mut pending_rollback = None;
                let mut next_confirm_rollback = self.confirm_rollback.clone();

                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .stick_to_bottom(true)
                    .show(ui, |ui| {
                        let max_content_w = 780.0;
                        let avail_w = ui.available_width();
                        let side_pad = ((avail_w - max_content_w) / 2.0).max(4.0);
                        let col_w = max_content_w.min(avail_w - 8.0);

                        ui.horizontal(|ui| {
                            ui.add_space(side_pad);
                            ui.vertical(|ui| {
                                ui.set_max_width(col_w);
                                ui.add_space(8.0);

                                if let Some(sess) = self.active_session() {
                                    let total_messages = sess.messages.len();
                                    let mut turn_items: Vec<UiTurnItem> = Vec::new();
                                    let mut i = 0;
                                    while i < total_messages {
                                        let msg = &sess.messages[i];
                                        match msg.role {
                                            MessageRole::User => {
                                                if msg.content.starts_with("[INSTRUCTION]")
                                                    || msg.content.starts_with("[DEEP RESEARCH")
                                                    || msg.content.starts_with("[FINAL DOSSIER")
                                                {
                                                    i += 1;
                                                    continue;
                                                }
                                                turn_items.push(UiTurnItem::User { msg, idx: i });
                                                i += 1;
                                            }
                                            MessageRole::Assistant => {
                                                let first_msg_id = msg.id.clone();
                                                let mut last_msg_id = msg.id.clone();
                                                let mut process_steps = Vec::new();
                                                let mut final_content = String::new();

                                                while i < total_messages {
                                                    let m = &sess.messages[i];
                                                    if m.role == MessageRole::User {
                                                        break;
                                                    }
                                                    if m.role == MessageRole::Assistant {
                                                        last_msg_id = m.id.clone();
                                                        if let Some(th) = &m.thinking {
                                                            let th_trim = th.trim();
                                                            if !th_trim.is_empty() {
                                                                process_steps.push(TurnStep {
                                                                    step_kind:
                                                                        TurnStepKind::Thinking(
                                                                            th_trim,
                                                                        ),
                                                                });
                                                            }
                                                        }
                                                        for tc in &m.tool_calls {
                                                            process_steps.push(TurnStep {
                                                                step_kind: TurnStepKind::ToolCall(
                                                                    tc,
                                                                ),
                                                            });
                                                        }
                                                        let clean = strip_tool_tags(&m.content);
                                                        let trimmed = clean.trim();
                                                        if !trimmed.is_empty()
                                                            && !trimmed.starts_with("Running `")
                                                        {
                                                            if !final_content.is_empty() {
                                                                final_content.push_str("\n\n");
                                                            }
                                                            final_content.push_str(&clean);
                                                        }
                                                    }
                                                    i += 1;
                                                }

                                                let is_last_in_session = i >= total_messages;
                                                turn_items.push(UiTurnItem::AssistantTurn {
                                                    first_msg_id,
                                                    last_msg_id,
                                                    is_last_in_session,
                                                    process_steps,
                                                    content: final_content,
                                                });
                                            }
                                            MessageRole::Tool | MessageRole::System => {
                                                i += 1;
                                            }
                                        }
                                    }

                                    for item in &turn_items {
                                        match item {
                                            UiTurnItem::User { msg, idx } => {
                                                ui.push_id(&msg.id, |ui| {
                                                    ui.with_layout(
                                                        egui::Layout::right_to_left(
                                                            egui::Align::TOP,
                                                        ),
                                                        |ui| {
                                                            let max_user_w = (col_w * 0.84).max(260.0);
                                                            Frame::none()
                                                                .fill(BG_SURFACE)
                                                                .stroke(Stroke::new(1.0_f32,
                                                                    BORDER_SUBTLE,
                                                                ))
                                                                .rounding(Rounding::same(12.0))
                                                                .inner_margin(Margin::symmetric(
                                                                    16.0, 12.0,
                                                                ))
                                                                .show(ui, |ui| {
                                                                    ui.set_max_width(max_user_w);
                                                                    ui.with_layout(
                                                                        egui::Layout::top_down(
                                                                            egui::Align::LEFT,
                                                                        ),
                                                                        |ui| {
                                                                            if !msg.images.is_empty()
                                                                            {
                                                                                ui.horizontal_wrapped(
                                                                                    |ui| {
                                                                                        for (
                                                                                            img_i,
                                                                                            att,
                                                                                        ) in msg
                                                                                            .images
                                                                                            .iter()
                                                                                            .enumerate(
                                                                                            )
                                                                                        {
                                                                                            if let Some(
                                                                                                bytes,
                                                                                            ) = att
                                                                                                .raw_bytes(
                                                                                                )
                                                                                            {
                                                                                                ui.add(
                                                                                                    egui::Image::from_bytes(
                                                                                                        format!(
                                                                                                            "bytes://user_msg_{}_{}.png",
                                                                                                            msg.id, img_i
                                                                                                        ),
                                                                                                        bytes,
                                                                                                    )
                                                                                                    .max_width(480.0)
                                                                                                    .max_height(360.0)
                                                                                                    .rounding(Rounding::same(8.0)),
                                                                                                );
                                                                                            }
                                                                                        }
                                                                                    },
                                                                                );
                                                                                ui.add_space(8.0);
                                                                            }

                                                                            ui.push_id(
                                                                                (
                                                                                    "user_body",
                                                                                    &msg.id,
                                                                                ),
                                                                                |ui| {
                                                                                    if let Some((
                                                                                        tag,
                                                                                        title,
                                                                                        directive_body,
                                                                                        user_prompt,
                                                                                    )) = split_user_directive(
                                                                                        &msg.content,
                                                                                    ) {
                                                                                        egui::CollapsingHeader::new(
                                                                                            RichText::new(format!(
                                                                                                "{} · {}",
                                                                                                tag, title
                                                                                            ))
                                                                                            .color(TEXT_MUTED)
                                                                                            .size(12.0),
                                                                                        )
                                                                                        .default_open(false)
                                                                                        .show(ui, |ui| {
                                                                                            ui.add_space(4.0);
                                                                                            render_message_content(
                                                                                                ui,
                                                                                                directive_body,
                                                                                            );
                                                                                        });
                                                                                        ui.add_space(6.0);
                                                                                        render_message_content(
                                                                                            ui,
                                                                                            user_prompt,
                                                                                        );
                                                                                    } else {
                                                                                        render_message_content(
                                                                                            ui,
                                                                                            &msg.content,
                                                                                        );
                                                                                    }
                                                                                },
                                                                            );

                                                                            // Quiet action footer
                                                                            ui.horizontal(|ui| {
                                                                                let is_confirm_edit =
                                                                                    self.confirm_rollback
                                                                                        .as_deref()
                                                                                        == Some(&format!(
                                                                                            "edit_{}",
                                                                                            msg.id
                                                                                        ));
                                                                                if theme::danger_confirm_button(
                                                                                    ui,
                                                                                    if is_confirm_edit {
                                                                                        "Confirm edit"
                                                                                    } else {
                                                                                        "Edit"
                                                                                    },
                                                                                    is_confirm_edit,
                                                                                )
                                                                                .clicked()
                                                                                {
                                                                                    if is_confirm_edit
                                                                                        || *idx + 1
                                                                                            >= total_messages
                                                                                    {
                                                                                        next_confirm_rollback =
                                                                                            None;
                                                                                        pending_rollback =
                                                                                            Some(RollbackTarget::EditUser(
                                                                                                msg.id.clone(),
                                                                                            ));
                                                                                    } else {
                                                                                        next_confirm_rollback = Some(format!(
                                                                                            "edit_{}",
                                                                                            msg.id
                                                                                        ));
                                                                                    }
                                                                                }

                                                                                let is_confirm_retry =
                                                                                    self.confirm_rollback
                                                                                        .as_deref()
                                                                                        == Some(&format!(
                                                                                            "retry_{}",
                                                                                            msg.id
                                                                                        ));
                                                                                if theme::danger_confirm_button(
                                                                                    ui,
                                                                                    if is_confirm_retry {
                                                                                        "Confirm retry"
                                                                                    } else {
                                                                                        "Retry"
                                                                                    },
                                                                                    is_confirm_retry,
                                                                                )
                                                                                .clicked()
                                                                                {
                                                                                    if is_confirm_retry
                                                                                        || *idx + 1
                                                                                            >= total_messages
                                                                                    {
                                                                                        next_confirm_rollback =
                                                                                            None;
                                                                                        pending_rollback =
                                                                                            Some(RollbackTarget::RetryUser(
                                                                                                msg.id.clone(),
                                                                                            ));
                                                                                    } else {
                                                                                        next_confirm_rollback = Some(format!(
                                                                                            "retry_{}",
                                                                                            msg.id
                                                                                        ));
                                                                                    }
                                                                                }
                                                                            });
                                                                        },
                                                                    );
                                                                });
                                                        },
                                                    );
                                                    ui.add_space(18.0);
                                                });
                                            }
                                            UiTurnItem::AssistantTurn {
                                                first_msg_id,
                                                last_msg_id,
                                                is_last_in_session,
                                                process_steps,
                                                content,
                                            } => {
                                                ui.push_id(first_msg_id, |ui| {
                                                    // Editorial header row (borderless on canvas)
                                                    ui.horizontal(|ui| {
                                                        let (mr, _) = ui.allocate_exact_size(
                                                            Vec2::splat(18.0),
                                                            egui::Sense::hover(),
                                                        );
                                                        theme::draw_silo_mark(
                                                            ui.painter(),
                                                            mr.center(),
                                                            6.5,
                                                            ACCENT,
                                                        );
                                                        ui.label(
                                                            RichText::new("Assistant")
                                                                .color(TEXT_PRIMARY)
                                                                .strong()
                                                                .size(SIZE_UI),
                                                        );

                                                        ui.with_layout(
                                                            egui::Layout::right_to_left(
                                                                egui::Align::Center,
                                                            ),
                                                            |ui| {
                                                                if theme::ghost_button(
                                                                    ui, "Copy", false,
                                                                )
                                                                .clicked()
                                                                {
                                                                    ui.output_mut(|o| {
                                                                        o.copied_text =
                                                                            content.clone();
                                                                    });
                                                                }

                                                                let is_confirm_regen =
                                                                    self.confirm_rollback
                                                                        .as_deref()
                                                                        == Some(&format!(
                                                                            "regen_{}",
                                                                            first_msg_id
                                                                        ));
                                                                if theme::danger_confirm_button(
                                                                    ui,
                                                                    if is_confirm_regen {
                                                                        "Confirm"
                                                                    } else {
                                                                        "Regenerate"
                                                                    },
                                                                    is_confirm_regen,
                                                                )
                                                                .clicked()
                                                                {
                                                                    if is_confirm_regen
                                                                        || *is_last_in_session
                                                                    {
                                                                        next_confirm_rollback =
                                                                            None;
                                                                        pending_rollback = Some(
                                                                            RollbackTarget::RegenerateAssistant(
                                                                                first_msg_id.clone(),
                                                                            ),
                                                                        );
                                                                    } else {
                                                                        next_confirm_rollback =
                                                                            Some(format!(
                                                                                "regen_{}",
                                                                                first_msg_id
                                                                            ));
                                                                    }
                                                                }

                                                                if !*is_last_in_session {
                                                                    let is_confirm_rewind =
                                                                        self.confirm_rollback
                                                                            .as_deref()
                                                                            == Some(&format!(
                                                                                "rewind_{}",
                                                                                last_msg_id
                                                                            ));
                                                                    if theme::danger_confirm_button(
                                                                        ui,
                                                                        if is_confirm_rewind {
                                                                            "Confirm"
                                                                        } else {
                                                                            "Rewind"
                                                                        },
                                                                        is_confirm_rewind,
                                                                    )
                                                                    .clicked()
                                                                    {
                                                                        if is_confirm_rewind {
                                                                            next_confirm_rollback =
                                                                                None;
                                                                            pending_rollback = Some(
                                                                                RollbackTarget::RewindAssistant(
                                                                                    last_msg_id.clone(),
                                                                                ),
                                                                            );
                                                                        } else {
                                                                            next_confirm_rollback =
                                                                                Some(format!(
                                                                                    "rewind_{}",
                                                                                    last_msg_id
                                                                                ));
                                                                        }
                                                                    }
                                                                }
                                                            },
                                                        );
                                                    });

                                                    ui.add_space(6.0);

                                                    // Clean left-accented Process Timeline (zero nested box cages)
                                                    if !process_steps.is_empty() {
                                                        let step_count = process_steps.len();
                                                        let running_tools: Vec<String> =
                                                            process_steps
                                                                .iter()
                                                                .filter_map(|s| match s.step_kind {
                                                                    TurnStepKind::ToolCall(tc)
                                                                        if tc.status
                                                                            == ToolStatus::Running =>
                                                                    {
                                                                        let (action, detail) =
                                                                            summarize_tool_call(tc);
                                                                        Some(format!(
                                                                            "{} {}",
                                                                            action, detail
                                                                        ))
                                                                    }
                                                                    _ => None,
                                                                })
                                                                .collect();

                                                        let (hdr_title, hdr_color, is_active_run) =
                                                            if running_tools.len() > 1 {
                                                                (
                                                                    format!(
                                                                        "Running {} tools in parallel ({} steps)",
                                                                        running_tools.len(),
                                                                        step_count
                                                                    ),
                                                                    ACCENT,
                                                                    true,
                                                                )
                                                            } else if let Some(current) =
                                                                running_tools.first()
                                                            {
                                                                (
                                                                    format!(
                                                                        "Running {} ({} steps)",
                                                                        current, step_count
                                                                    ),
                                                                    ACCENT,
                                                                    true,
                                                                )
                                                            } else if *is_last_in_session
                                                                && self.is_generating
                                                            {
                                                                (
                                                                    format!(
                                                                        "Working ({} steps)",
                                                                        step_count
                                                                    ),
                                                                    ACCENT,
                                                                    true,
                                                                )
                                                            } else {
                                                                (
                                                                    format!(
                                                                        "Reasoning & tools ({} steps)",
                                                                        step_count
                                                                    ),
                                                                    TEXT_MUTED,
                                                                    false,
                                                                )
                                                            };

                                                        ui.push_id(
                                                            ("process_hdr", first_msg_id),
                                                            |ui| {
                                                                let resp = egui::CollapsingHeader::new(
                                                                    RichText::new(&hdr_title)
                                                                        .color(hdr_color)
                                                                        .size(SIZE_UI),
                                                                )
                                                                .id_salt((
                                                                    "process_accordion",
                                                                    first_msg_id,
                                                                ))
                                                                .default_open(false)
                                                                .show(ui, |ui| {
                                                                    ui.add_space(4.0);
                                                                    let inner = ui.horizontal(|ui| {
                                                                        ui.add_space(12.0);
                                                                        ui.vertical(|ui| {
                                                                            for (step_i, step) in
                                                                                process_steps
                                                                                    .iter()
                                                                                    .enumerate()
                                                                            {
                                                                                match step.step_kind
                                                                                {
                                                                                    TurnStepKind::Thinking(th) => {
                                                                                        let words = th.split_whitespace().count();
                                                                                        let th_title = format!("Thought · {} words", words);
                                                                                        ui.push_id(("step_th", first_msg_id, step_i), |ui| {
                                                                                            egui::CollapsingHeader::new(
                                                                                                RichText::new(&th_title)
                                                                                                    .color(TEXT_MUTED)
                                                                                                    .size(12.0),
                                                                                            )
                                                                                            .id_salt(("step_th_salt", first_msg_id, step_i))
                                                                                            .default_open(false)
                                                                                            .show(ui, |ui| {
                                                                                                ui.add(
                                                                                                    egui::Label::new(
                                                                                                        RichText::new(th)
                                                                                                            .color(TEXT_MUTED)
                                                                                                            .monospace()
                                                                                                            .size(11.5),
                                                                                                    )
                                                                                                    .selectable(true)
                                                                                                    .wrap(),
                                                                                                );
                                                                                            });
                                                                                        });
                                                                                    }
                                                                                    TurnStepKind::ToolCall(tc) => {
                                                                                        let (action, detail) = summarize_tool_call(tc);
                                                                                        let (status_label, status_color) = match tc.status {
                                                                                            ToolStatus::Pending => ("Queued", TEXT_MUTED),
                                                                                            ToolStatus::Running => ("Running", ACCENT),
                                                                                            ToolStatus::Success => ("Done", STATUS_OK),
                                                                                            ToolStatus::Failed => ("Failed", STATUS_ERR),
                                                                                            ToolStatus::Cancelled => ("Cancelled", TEXT_FAINT),
                                                                                        };

                                                                                        let step_title = format!("{} · {} · {}", action, detail, status_label);
                                                                                        ui.push_id(("step_tc", &tc.id, step_i), |ui| {
                                                                                            egui::CollapsingHeader::new(
                                                                                                RichText::new(&step_title)
                                                                                                    .color(status_color)
                                                                                                    .monospace()
                                                                                                    .size(12.0),
                                                                                            )
                                                                                            .id_salt(("step_tc_salt", &tc.id, step_i))
                                                                                            .default_open(false)
                                                                                            .show(ui, |ui| {
                                                                                                let lang = if tc.name == "execute_python" {
                                                                                                    "python"
                                                                                                } else if tc.name == "run_command" {
                                                                                                    "bash"
                                                                                                } else {
                                                                                                    "json"
                                                                                                };

                                                                                                let code_body = if let Ok(v) = serde_json::from_str::<serde_json::Value>(&tc.arguments) {
                                                                                                    if let Some(c) = v.get("code").and_then(|s| s.as_str()) {
                                                                                                        c.to_string()
                                                                                                    } else if let Some(cmd) = v.get("cmd").and_then(|s| s.as_str()) {
                                                                                                        cmd.to_string()
                                                                                                    } else {
                                                                                                        serde_json::to_string_pretty(&v).unwrap_or_else(|_| tc.arguments.clone())
                                                                                                    }
                                                                                                } else {
                                                                                                    tc.arguments.clone()
                                                                                                };

                                                                                                render_message_content(ui, &format!("```{}\n{}\n```", lang, code_body));

                                                                                                if let Some(out) = &tc.output {
                                                                                                    ui.label(RichText::new("Output").color(TEXT_MUTED).size(11.5));
                                                                                                    render_message_content(ui, &format!("```text\n{}\n```", out));
                                                                                                }
                                                                                            });
                                                                                        });
                                                                                    }
                                                                                }
                                                                                ui.add_space(2.0);
                                                                            }
                                                                        });
                                                                    });
                                                                    let r = inner.response.rect;
                                                                    ui.painter().rect_filled(
                                                                        Rect::from_min_max(
                                                                            Pos2::new(r.left() + 2.0, r.top()),
                                                                            Pos2::new(r.left() + 4.0, r.bottom()),
                                                                        ),
                                                                        Rounding::same(1.0),
                                                                        if is_active_run {
                                                                            ACCENT_BORDER
                                                                        } else {
                                                                            BORDER_DEFAULT
                                                                        },
                                                                    );
                                                                });
                                                                let _ = resp;
                                                            },
                                                        );
                                                        ui.add_space(8.0);
                                                    }

                                                    // Assistant markdown body
                                                    let clean_content = strip_tool_tags(content);
                                                    if !clean_content.trim().is_empty() {
                                                        ui.push_id(
                                                            ("assistant_content_body", first_msg_id),
                                                            |ui| {
                                                                if let Some(act) =
                                                                    render_message_content(
                                                                        ui,
                                                                        &clean_content,
                                                                    )
                                                                {
                                                                    manual_tool_action = Some(act);
                                                                }
                                                            },
                                                        );
                                                    } else if process_steps.is_empty() {
                                                        ui.label(
                                                            RichText::new("(Empty response)")
                                                                .color(TEXT_FAINT)
                                                                .italics(),
                                                        );
                                                    }

                                                    ui.add_space(16.0);
                                                    if !*is_last_in_session || self.is_generating {
                                                        theme::hairline_divider(ui);
                                                        ui.add_space(16.0);
                                                    }
                                                });
                                            }
                                        }
                                    }
                                }

                                // Live generation stream (clean left-accented editorial block)
                                if self.is_generating {
                                    ui.push_id("live_gen_container", |ui| {
                                        ui.horizontal(|ui| {
                                            ui.spinner();
                                            ui.add_space(4.0);
                                            ui.label(
                                                RichText::new("Assistant")
                                                    .color(TEXT_PRIMARY)
                                                    .strong()
                                                    .size(SIZE_UI),
                                            );
                                            ui.label(
                                                RichText::new("Generating")
                                                    .color(ACCENT)
                                                    .size(SIZE_UI),
                                            );
                                        });
                                        ui.add_space(8.0);

                                        if !self.live_thinking.is_empty() {
                                            let words =
                                                self.live_thinking.split_whitespace().count();
                                            egui::CollapsingHeader::new(
                                                RichText::new(format!(
                                                    "Thinking live · {} words",
                                                    words
                                                ))
                                                .color(ACCENT)
                                                .size(SIZE_UI),
                                            )
                                            .id_salt("live_think_hdr")
                                            .default_open(false)
                                            .show(ui, |ui| {
                                                ui.add(
                                                    egui::Label::new(
                                                        RichText::new(&self.live_thinking)
                                                            .color(TEXT_MUTED)
                                                            .monospace()
                                                            .size(11.5),
                                                    )
                                                    .selectable(true)
                                                    .wrap(),
                                                );
                                            });
                                            ui.add_space(6.0);
                                        }

                                        if !self.live_tool_draft.is_empty() {
                                            ui.label(
                                                RichText::new("Drafting tool call")
                                                    .color(ACCENT)
                                                    .strong()
                                                    .size(SIZE_UI),
                                            );
                                            ui.push_id("live_tool_draft_body", |ui| {
                                                render_message_content(
                                                    ui,
                                                    &format!(
                                                        "```python\n{}\n```",
                                                        &self.live_tool_draft
                                                    ),
                                                );
                                            });
                                            ui.add_space(6.0);
                                        }

                                        if !self.live_content.is_empty() {
                                            let clean_live = strip_tool_tags(&self.live_content);
                                            if !clean_live.is_empty() {
                                                ui.push_id("live_content_body", |ui| {
                                                    render_message_content(ui, &clean_live);
                                                });
                                            }
                                        }

                                        ui.add_space(20.0);
                                    });
                                }
                            });
                            ui.add_space(side_pad);
                        });
                    });

                if let Some((tool_name, code_or_cmd)) = manual_tool_action {
                    self.dispatch_manual_tool_execution(tool_name, code_or_cmd);
                }

                self.confirm_rollback = next_confirm_rollback;

                if let Some(target) = pending_rollback {
                    self.execute_rollback(target);
                }
            });
    }

    fn render_settings_modal(&mut self, ctx: &egui::Context) {
        if !(self.show_settings_modal
            || self.show_server_modal
            || self.show_context_settings
            || self.show_vault_modal)
        {
            return;
        }

        if self.show_server_modal {
            self.settings_tab = SettingsTab::Server;
            self.show_server_modal = false;
            self.show_settings_modal = true;
        } else if self.show_context_settings {
            self.settings_tab = SettingsTab::Context;
            self.show_context_settings = false;
            self.show_settings_modal = true;
        } else if self.show_vault_modal {
            self.settings_tab = SettingsTab::Vault;
            self.show_vault_modal = false;
            self.show_settings_modal = true;
        }

        let mut open = true;
        let mut save_needed = false;
        let mut close_clicked = false;

        let screen = ctx.screen_rect();
        let initial_pos = Pos2::new(
            (screen.center().x - 390.0).max(20.0),
            (screen.center().y - 290.0).max(20.0),
        );

        egui::Window::new("Settings")
            .id(egui::Id::new("silo_unified_settings_window"))
            .open(&mut open)
            .collapsible(false)
            .resizable(true)
            .default_pos(initial_pos)
            .default_size(Vec2::new(780.0, 580.0))
            .min_width(660.0)
            .min_height(480.0)
            .show(ctx, |ui| {
                let avail_h = ui.available_height().max(460.0);
                ui.horizontal(|ui| {
                    // Left master navigation
                    ui.vertical(|ui| {
                        ui.set_width(184.0);
                        ui.set_min_height(avail_h);
                        ui.add_space(4.0);

                        let tabs: [(
                            SettingsTab,
                            &str,
                            fn(&egui::Painter, Rect, Color32),
                        ); 3] = [
                            (SettingsTab::Server, "Inference server", theme::draw_server_icon),
                            (
                                SettingsTab::Context,
                                "Context & privacy",
                                theme::draw_shield_icon,
                            ),
                            (SettingsTab::Vault, "Security vault", theme::draw_lock_icon),
                        ];

                        for (tab, label, draw_fn) in tabs {
                            let active = self.settings_tab == tab;
                            let (rect, resp) = ui.allocate_exact_size(
                                Vec2::new(178.0, 34.0),
                                egui::Sense::click(),
                            );
                            let hovered = resp.hovered();
                            let bg = if active {
                                ACCENT_SOFT
                            } else if hovered {
                                BG_SURFACE_HOVER
                            } else {
                                Color32::TRANSPARENT
                            };
                            let stroke = if active {
                                Stroke::new(1.0_f32, ACCENT_BORDER)
                            } else {
                                Stroke::NONE
                            };
                            ui.painter().rect(rect, Rounding::same(8.0), bg, stroke);
                            let ir = Rect::from_center_size(
                                Pos2::new(rect.left() + 18.0, rect.center().y),
                                Vec2::splat(16.0),
                            );
                            draw_fn(
                                ui.painter(),
                                ir,
                                if active {
                                    ACCENT
                                } else if hovered {
                                    TEXT_PRIMARY
                                } else {
                                    TEXT_MUTED
                                },
                            );
                            ui.painter().text(
                                Pos2::new(rect.left() + 34.0, rect.center().y),
                                egui::Align2::LEFT_CENTER,
                                label,
                                egui::FontId::new(
                                    SIZE_UI,
                                    if active {
                                        egui::FontFamily::Name("bold".into())
                                    } else {
                                        egui::FontFamily::Proportional
                                    },
                                ),
                                if active || hovered {
                                    TEXT_PRIMARY
                                } else {
                                    TEXT_MUTED
                                },
                            );
                            if resp.clicked() {
                                self.settings_tab = tab;
                            }
                            ui.add_space(4.0);
                        }

                        ui.add_space((ui.available_height() - 40.0).max(0.0));
                        ui.label(
                            RichText::new("Silo Workbench\nNative Rust · egui")
                                .color(TEXT_FAINT)
                                .size(11.5),
                        );
                    });

                    ui.add_space(6.0);
                    ui.separator();
                    ui.add_space(12.0);

                    // Right detail pane
                    ui.vertical(|ui| {
                        ui.set_min_height(avail_h);
                        egui::ScrollArea::vertical()
                            .auto_shrink([false, false])
                            .show(ui, |ui| match self.settings_tab {
                                SettingsTab::Server => {
                                    theme::section_heading(ui, "Inference endpoint");
                                    ui.add_space(4.0);
                                    theme::muted_caption(
                                        ui,
                                        "Connect to local engines (LM Studio, llama.cpp, Ollama, vLLM) or remote OpenAI-compatible providers.",
                                    );
                                    ui.add_space(12.0);

                                    let mut connect_trigger = false;
                                    theme::surface_section(ui, |ui| {
                                        ui.label(
                                            RichText::new("Quick presets")
                                                .color(TEXT_PRIMARY)
                                                .strong()
                                                .size(SIZE_UI),
                                        );
                                        ui.add_space(6.0);
                                        ui.horizontal_wrapped(|ui| {
                                            for (label, url, auto_connect) in [
                                                ("LM Studio (:1234)", "http://127.0.0.1:1234", true),
                                                ("llama.cpp (:8080)", "http://127.0.0.1:8080", true),
                                                ("Ollama (:11434)", "http://127.0.0.1:11434", true),
                                                ("vLLM (:8000)", "http://127.0.0.1:8000", true),
                                                ("OpenRouter", "https://openrouter.ai/api/v1", false),
                                            ] {
                                                if theme::subtle_button(ui, label).clicked() {
                                                    self.server_url = url.to_string();
                                                    if auto_connect {
                                                        connect_trigger = true;
                                                    }
                                                }
                                            }
                                        });
                                    });

                                    ui.add_space(12.0);

                                    theme::surface_section(ui, |ui| {
                                        ui.label(
                                            RichText::new("Server base URL")
                                                .color(TEXT_PRIMARY)
                                                .strong()
                                                .size(SIZE_UI),
                                        );
                                        ui.add_space(4.0);
                                        ui.add(
                                            egui::TextEdit::singleline(&mut self.server_url)
                                                .desired_width(f32::INFINITY)
                                                .margin(Margin::symmetric(10.0, 7.0))
                                                .hint_text("http://127.0.0.1:1234"),
                                        );
                                        ui.add_space(10.0);

                                        ui.label(
                                            RichText::new("Active model identifier")
                                                .color(TEXT_PRIMARY)
                                                .strong()
                                                .size(SIZE_UI),
                                        );
                                        ui.add_space(4.0);
                                        ui.add(
                                            egui::TextEdit::singleline(&mut self.selected_model)
                                                .desired_width(f32::INFINITY)
                                                .margin(Margin::symmetric(10.0, 7.0))
                                                .hint_text("e.g. glm-4.7-flash, deepseek-chat"),
                                        );
                                        ui.add_space(10.0);

                                        ui.label(
                                            RichText::new("API key / Bearer token (optional)")
                                                .color(TEXT_PRIMARY)
                                                .strong()
                                                .size(SIZE_UI),
                                        );
                                        ui.add_space(4.0);
                                        ui.add(
                                            egui::TextEdit::singleline(&mut self.api_key)
                                                .desired_width(f32::INFINITY)
                                                .password(true)
                                                .margin(Margin::symmetric(10.0, 7.0))
                                                .hint_text("Leave empty for local engines"),
                                        );
                                    });

                                    if let Some(msg) = &self.server_status_msg {
                                        ui.add_space(10.0);
                                        let is_err = msg.contains("0 model")
                                            || msg.contains("failed")
                                            || msg.contains("unreachable");
                                        ui.label(
                                            RichText::new(msg)
                                                .color(if is_err { STATUS_ERR } else { STATUS_OK })
                                                .size(SIZE_UI),
                                        );
                                    }

                                    ui.add_space(14.0);
                                    ui.horizontal(|ui| {
                                        if theme::primary_button(
                                            ui,
                                            "Connect & refresh models",
                                            true,
                                            Vec2::new(180.0, 34.0),
                                        )
                                        .clicked()
                                            || connect_trigger
                                        {
                                            self.save_config();
                                            let tx = self.models_tx.clone();
                                            let url = self.server_url.clone();
                                            let key = if self.api_key.trim().is_empty() {
                                                None
                                            } else {
                                                Some(self.api_key.trim().to_string())
                                            };
                                            self.server_status_msg =
                                                Some("Querying host models...".to_string());
                                            self.tokio_handle.spawn(async move {
                                                let m =
                                                    fetch_available_models(&url, key.as_deref())
                                                        .await;
                                                let _ = tx.send(m);
                                            });
                                        }

                                        ui.add_space(6.0);
                                        if theme::subtle_button(ui, "Done").clicked() {
                                            close_clicked = true;
                                        }
                                    });
                                }
                                SettingsTab::Context => {
                                    let mut selected_conc = self.subagent_concurrency;
                                    if let Some(sess) = self.active_session_mut() {
                                        theme::section_heading(ui, "Context & host privacy");
                                        ui.add_space(4.0);
                                        theme::muted_caption(
                                            ui,
                                            "Control or mask host environment, timestamps, tools, and token limits for this session.",
                                        );
                                        ui.add_space(10.0);

                                        theme::surface_section(ui, |ui| {
                                            ui.label(
                                                RichText::new("Privacy presets")
                                                    .color(TEXT_PRIMARY)
                                                    .strong()
                                                    .size(SIZE_UI),
                                            );
                                            ui.add_space(6.0);
                                            ui.horizontal_wrapped(|ui| {
                                                if theme::subtle_button(ui, "Default host").clicked()
                                                {
                                                    sess.context_config = ContextConfig::default();
                                                    save_needed = true;
                                                }
                                                if theme::subtle_button(ui, "Stealth Linux")
                                                    .clicked()
                                                {
                                                    sess.context_config.enable_system_prompt = true;
                                                    sess.context_config.enable_temporal_anchor =
                                                        true;
                                                    sess.context_config.spoof_datetime =
                                                        "Monday, Jan 15, 2024, 12:00:00 (UTC)"
                                                            .to_string();
                                                    sess.context_config.enable_host_env = true;
                                                    sess.context_config.spoof_os =
                                                        "linux".to_string();
                                                    sess.context_config.spoof_arch =
                                                        "x86_64".to_string();
                                                    sess.context_config.spoof_cwd =
                                                        "/home/developer/workspace".to_string();
                                                    sess.context_config.spoof_user_home =
                                                        "/home/developer".to_string();
                                                    sess.context_config.mask_tool_outputs = true;
                                                    save_needed = true;
                                                }
                                                if theme::subtle_button(ui, "macOS ARM64").clicked()
                                                {
                                                    sess.context_config.enable_system_prompt = true;
                                                    sess.context_config.enable_temporal_anchor =
                                                        true;
                                                    sess.context_config.enable_host_env = true;
                                                    sess.context_config.spoof_os =
                                                        "macos".to_string();
                                                    sess.context_config.spoof_arch =
                                                        "aarch64".to_string();
                                                    sess.context_config.spoof_cwd =
                                                        "/Users/developer/code".to_string();
                                                    sess.context_config.spoof_user_home =
                                                        "/Users/developer".to_string();
                                                    sess.context_config.mask_tool_outputs = true;
                                                    save_needed = true;
                                                }
                                                if theme::subtle_button(ui, "Zero host data")
                                                    .clicked()
                                                {
                                                    sess.context_config.enable_system_prompt = true;
                                                    sess.context_config.enable_temporal_anchor =
                                                        false;
                                                    sess.context_config.enable_host_env = false;
                                                    sess.context_config.enable_tools = false;
                                                    sess.context_config.mask_tool_outputs = true;
                                                    save_needed = true;
                                                }
                                                if theme::subtle_button(
                                                    ui,
                                                    "Disable system prompt",
                                                )
                                                .clicked()
                                                {
                                                    sess.context_config.enable_system_prompt =
                                                        false;
                                                    save_needed = true;
                                                }
                                            });
                                        });

                                        ui.add_space(10.0);

                                        if ui
                                            .checkbox(
                                                &mut sess.context_config.enable_system_prompt,
                                                RichText::new("Enable system prompt")
                                                    .color(TEXT_PRIMARY)
                                                    .strong(),
                                            )
                                            .changed()
                                        {
                                            save_needed = true;
                                        }
                                        if !sess.context_config.enable_system_prompt {
                                            ui.label(
                                                RichText::new(
                                                    "System prompt is disabled. No host data, timestamps, or directives will be sent.",
                                                )
                                                .color(STATUS_WARN)
                                                .size(SIZE_UI),
                                            );
                                        }

                                        ui.add_space(10.0);

                                        // Temporal anchor
                                        theme::surface_section(ui, |ui| {
                                            theme::section_heading(ui, "Temporal anchor");
                                            ui.add_space(4.0);
                                            if ui
                                                .checkbox(
                                                    &mut sess.context_config.enable_temporal_anchor,
                                                    "Send date and time to model",
                                                )
                                                .changed()
                                            {
                                                save_needed = true;
                                            }
                                            if sess.context_config.enable_temporal_anchor {
                                                ui.add_space(4.0);
                                                ui.horizontal(|ui| {
                                                    ui.label(
                                                        RichText::new("Spoofed time:")
                                                            .color(TEXT_MUTED)
                                                            .size(SIZE_UI),
                                                    );
                                                    if ui
                                                        .add(
                                                            egui::TextEdit::singleline(
                                                                &mut sess
                                                                    .context_config
                                                                    .spoof_datetime,
                                                            )
                                                            .hint_text("Leave empty for real time")
                                                            .desired_width(ui.available_width()),
                                                        )
                                                        .changed()
                                                    {
                                                        save_needed = true;
                                                    }
                                                });
                                            }
                                        });

                                        ui.add_space(10.0);

                                        // Host environment
                                        theme::surface_section(ui, |ui| {
                                            theme::section_heading(
                                                ui,
                                                "Host environment & path masking",
                                            );
                                            ui.add_space(4.0);
                                            if ui
                                                .checkbox(
                                                    &mut sess.context_config.enable_host_env,
                                                    "Send host environment block (OS, CWD, Home)",
                                                )
                                                .changed()
                                            {
                                                save_needed = true;
                                            }
                                            if sess.context_config.enable_host_env {
                                                ui.add_space(6.0);
                                                ui.horizontal(|ui| {
                                                    ui.label(
                                                        RichText::new("OS:")
                                                            .color(TEXT_MUTED)
                                                            .size(SIZE_UI),
                                                    );
                                                    if ui
                                                        .add(
                                                            egui::TextEdit::singleline(
                                                                &mut sess.context_config.spoof_os,
                                                            )
                                                            .hint_text("linux / windows / macos")
                                                            .desired_width(130.0),
                                                        )
                                                        .changed()
                                                    {
                                                        save_needed = true;
                                                    }
                                                    ui.add_space(8.0);
                                                    ui.label(
                                                        RichText::new("Arch:")
                                                            .color(TEXT_MUTED)
                                                            .size(SIZE_UI),
                                                    );
                                                    if ui
                                                        .add(
                                                            egui::TextEdit::singleline(
                                                                &mut sess.context_config.spoof_arch,
                                                            )
                                                            .hint_text("x86_64 / aarch64")
                                                            .desired_width(ui.available_width()),
                                                        )
                                                        .changed()
                                                    {
                                                        save_needed = true;
                                                    }
                                                });
                                                ui.add_space(4.0);
                                                ui.horizontal(|ui| {
                                                    ui.label(
                                                        RichText::new("CWD:")
                                                            .color(TEXT_MUTED)
                                                            .size(SIZE_UI),
                                                    );
                                                    if ui
                                                        .add(
                                                            egui::TextEdit::singleline(
                                                                &mut sess.context_config.spoof_cwd,
                                                            )
                                                            .hint_text("/home/user/project")
                                                            .desired_width(ui.available_width()),
                                                        )
                                                        .changed()
                                                    {
                                                        save_needed = true;
                                                    }
                                                });
                                                ui.add_space(4.0);
                                                ui.horizontal(|ui| {
                                                    ui.label(
                                                        RichText::new("Home:")
                                                            .color(TEXT_MUTED)
                                                            .size(SIZE_UI),
                                                    );
                                                    if ui
                                                        .add(
                                                            egui::TextEdit::singleline(
                                                                &mut sess
                                                                    .context_config
                                                                    .spoof_user_home,
                                                            )
                                                            .hint_text("/home/developer")
                                                            .desired_width(ui.available_width()),
                                                        )
                                                        .changed()
                                                    {
                                                        save_needed = true;
                                                    }
                                                });
                                            }
                                            ui.add_space(6.0);
                                            if ui
                                                .checkbox(
                                                    &mut sess.context_config.mask_tool_outputs,
                                                    "Sanitize user paths and username in tool I/O",
                                                )
                                                .changed()
                                            {
                                                save_needed = true;
                                            }
                                        });

                                        ui.add_space(10.0);

                                        // Tools & security
                                        theme::surface_section(ui, |ui| {
                                            theme::section_heading(ui, "Tools & execution policy");
                                            ui.add_space(4.0);
                                            if ui
                                                .checkbox(
                                                    &mut sess.context_config.enable_tools,
                                                    "Enable tool calling (Python, Shell, Web, Filesystem)",
                                                )
                                                .changed()
                                            {
                                                save_needed = true;
                                            }
                                            ui.add_space(6.0);
                                            ui.horizontal(|ui| {
                                                ui.label(
                                                    RichText::new("Security level:")
                                                        .color(TEXT_MUTED)
                                                        .size(SIZE_UI),
                                                );
                                                for (lvl, label) in [
                                                    (
                                                        crate::session::SecurityLevel::Unrestricted,
                                                        "Unrestricted",
                                                    ),
                                                    (
                                                        crate::session::SecurityLevel::Workspace,
                                                        "Workspace",
                                                    ),
                                                    (
                                                        crate::session::SecurityLevel::ReadOnly,
                                                        "Read-only",
                                                    ),
                                                ] {
                                                    if ui
                                                        .selectable_value(
                                                            &mut sess.context_config.security_level,
                                                            lvl,
                                                            label,
                                                        )
                                                        .changed()
                                                    {
                                                        save_needed = true;
                                                    }
                                                }
                                            });
                                            let sec_hint = match sess.context_config.security_level {
                                                crate::session::SecurityLevel::Unrestricted => {
                                                    "Full host access across tools and paths."
                                                }
                                                crate::session::SecurityLevel::Workspace => {
                                                    "Writes and shell cwd locked to workspace; destructive commands blocked."
                                                }
                                                crate::session::SecurityLevel::ReadOnly => {
                                                    "Read-only inspection; writes, shell, and Python disabled."
                                                }
                                            };
                                            theme::muted_caption(ui, sec_hint);
                                            ui.add_space(6.0);
                                            ui.horizontal(|ui| {
                                                ui.label(
                                                    RichText::new("Workspace dir:")
                                                        .color(TEXT_MUTED)
                                                        .size(SIZE_UI),
                                                );
                                                if ui
                                                    .add(
                                                        egui::TextEdit::singleline(
                                                            &mut sess.context_config.workspace_dir,
                                                        )
                                                        .hint_text("Empty = current directory")
                                                        .desired_width(ui.available_width()),
                                                    )
                                                    .changed()
                                                {
                                                    save_needed = true;
                                                }
                                            });
                                        });

                                        ui.add_space(10.0);

                                        // Custom directives
                                        theme::surface_section(ui, |ui| {
                                            theme::section_heading(ui, "Custom directives");
                                            ui.add_space(4.0);
                                            ui.horizontal(|ui| {
                                                let mut is_override =
                                                    sess.context_config.custom_prompt_mode
                                                        == CustomPromptMode::Override;
                                                if ui
                                                    .radio_value(
                                                        &mut is_override,
                                                        false,
                                                        "Append to default",
                                                    )
                                                    .changed()
                                                {
                                                    sess.context_config.custom_prompt_mode =
                                                        CustomPromptMode::Append;
                                                    save_needed = true;
                                                }
                                                if ui
                                                    .radio_value(
                                                        &mut is_override,
                                                        true,
                                                        "Override entirely",
                                                    )
                                                    .changed()
                                                {
                                                    sess.context_config.custom_prompt_mode =
                                                        CustomPromptMode::Override;
                                                    save_needed = true;
                                                }
                                            });
                                            ui.add_space(6.0);
                                            let avail_w = ui.available_width();
                                            if crate::unicode_text::show_unicode_text_edit(
                                                ui,
                                                "custom_system_prompt_input",
                                                &mut sess.context_config.custom_system_prompt,
                                                true,
                                                |e| {
                                                    e.hint_text(
                                                        "Enter custom instructions or persona rules",
                                                    )
                                                    .desired_rows(4)
                                                    .desired_width(avail_w)
                                                },
                                            )
                                            .changed()
                                            {
                                                save_needed = true;
                                            }
                                        });

                                        ui.add_space(10.0);

                                        // Context window & concurrency
                                        theme::surface_section(ui, |ui| {
                                            theme::section_heading(
                                                ui,
                                                "Context window & concurrency",
                                            );
                                            ui.add_space(4.0);
                                            ui.horizontal_wrapped(|ui| {
                                                for (label, ctx_tok, out_tok) in [
                                                    ("8k", 8192, 2048),
                                                    ("16k", 16384, 4096),
                                                    ("32k", 32768, 8192),
                                                    ("64k", 65536, 12288),
                                                    ("128k", 131072, 16384),
                                                    ("1M", 1048576, 32768),
                                                ] {
                                                    let active = sess
                                                        .context_config
                                                        .context_window_tokens
                                                        == ctx_tok;
                                                    if ui.selectable_label(active, label).clicked()
                                                    {
                                                        sess.context_config.context_window_tokens =
                                                            ctx_tok;
                                                        sess.context_config.max_output_tokens =
                                                            out_tok;
                                                        save_needed = true;
                                                    }
                                                }
                                            });
                                            ui.add_space(8.0);
                                            ui.horizontal(|ui| {
                                                ui.label("Context:");
                                                let mut ctx_val =
                                                    sess.context_config.context_window_tokens as i64;
                                                if ui
                                                    .add(
                                                        egui::DragValue::new(&mut ctx_val)
                                                            .range(2048..=2097152)
                                                            .speed(1024),
                                                    )
                                                    .changed()
                                                {
                                                    sess.context_config.context_window_tokens =
                                                        ctx_val.max(2048) as usize;
                                                    save_needed = true;
                                                }
                                                ui.add_space(16.0);
                                                ui.label("Max output:");
                                                let mut out_val =
                                                    sess.context_config.max_output_tokens as i64;
                                                if ui
                                                    .add(
                                                        egui::DragValue::new(&mut out_val)
                                                            .range(512..=65536)
                                                            .speed(512),
                                                    )
                                                    .changed()
                                                {
                                                    sess.context_config.max_output_tokens =
                                                        out_val.max(512) as usize;
                                                    save_needed = true;
                                                }
                                            });
                                            ui.add_space(8.0);
                                            ui.horizontal(|ui| {
                                                ui.label("Subagent concurrency:");
                                                for (n, label) in [
                                                    (1usize, "1 (Sequential)"),
                                                    (2usize, "2"),
                                                    (3usize, "3"),
                                                    (4usize, "4"),
                                                ] {
                                                    if ui
                                                        .selectable_label(selected_conc == n, label)
                                                        .clicked()
                                                    {
                                                        selected_conc = n;
                                                    }
                                                }
                                            });
                                            theme::muted_caption(
                                                ui,
                                                "Sequential (1) avoids saturating single-GPU KV caches; >1 auto-falls back if parallel slots are rejected.",
                                            );
                                        });

                                        ui.add_space(10.0);

                                        // Live inspector
                                        let preview_prompt =
                                            build_configured_system_prompt(&sess.context_config);
                                        egui::CollapsingHeader::new(
                                            RichText::new(format!(
                                                "Inspect exact system prompt ({} chars)",
                                                preview_prompt.len()
                                            ))
                                            .color(ACCENT)
                                            .size(SIZE_UI),
                                        )
                                        .default_open(false)
                                        .show(ui, |ui| {
                                            Frame::none()
                                                .fill(BG_CODE)
                                                .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                                                .rounding(Rounding::same(8.0))
                                                .inner_margin(Margin::same(10.0))
                                                .show(ui, |ui| {
                                                    if preview_prompt.is_empty() {
                                                        ui.label(
                                                            RichText::new("<No system prompt sent>")
                                                                .color(TEXT_FAINT)
                                                                .italics(),
                                                        );
                                                    } else {
                                                        ui.add(
                                                            egui::Label::new(
                                                                RichText::new(&preview_prompt)
                                                                    .monospace()
                                                                    .color(TEXT_BODY)
                                                                    .size(11.5),
                                                            )
                                                            .selectable(true)
                                                            .wrap(),
                                                        );
                                                    }
                                                });
                                        });

                                        ui.add_space(12.0);
                                        if theme::subtle_button(ui, "Done").clicked() {
                                            close_clicked = true;
                                        }
                                    } else {
                                        theme::muted_caption(ui, "No active session selected.");
                                    }

                                    if selected_conc != self.subagent_concurrency {
                                        self.subagent_concurrency = selected_conc;
                                        self.save_config();
                                    }
                                }
                                SettingsTab::Vault => {
                                    theme::section_heading(ui, "Cryptographic vault");
                                    ui.add_space(4.0);
                                    theme::muted_caption(
                                        ui,
                                        "Sessions are serialized with Postcard and encrypted via ChaCha20-Poly1305 AEAD using hardware entropy (shake-entropy).",
                                    );
                                    ui.add_space(12.0);

                                    let is_protected = self.vault_manager.is_password_protected();
                                    theme::surface_section(ui, |ui| {
                                        ui.horizontal(|ui| {
                                            ui.label(
                                                RichText::new("Active key mode:")
                                                    .color(TEXT_MUTED)
                                                    .size(SIZE_UI),
                                            );
                                            if is_protected {
                                                ui.label(
                                                    RichText::new(
                                                        "Master password (Argon2id KEK)",
                                                    )
                                                    .color(STATUS_OK)
                                                    .strong()
                                                    .size(SIZE_UI),
                                                );
                                            } else {
                                                ui.label(
                                                    RichText::new("Machine key (~/.silo/silo.key)")
                                                        .color(ACCENT)
                                                        .strong()
                                                        .size(SIZE_UI),
                                                );
                                            }
                                        });
                                    });

                                    ui.add_space(12.0);

                                    theme::surface_section(ui, |ui| {
                                        if is_protected {
                                            theme::section_heading(
                                                ui,
                                                "Switch to transparent machine key",
                                            );
                                            ui.add_space(4.0);
                                            theme::muted_caption(
                                                ui,
                                                "Removes the startup password prompt while keeping sessions encrypted on disk.",
                                            );
                                            ui.add_space(10.0);
                                            if let Some(key) = &self.session_manager.vault_key {
                                                if theme::subtle_button(
                                                    ui,
                                                    "Revert to machine key",
                                                )
                                                .clicked()
                                                {
                                                    if let Err(e) = self
                                                        .vault_manager
                                                        .remove_master_password(key)
                                                    {
                                                        self.vault_status_msg =
                                                            Some(format!("Error: {}", e));
                                                    } else {
                                                        self.vault_status_msg = Some(
                                                            "Reverted to transparent machine key."
                                                                .to_string(),
                                                        );
                                                    }
                                                }
                                            }
                                        } else {
                                            theme::section_heading(ui, "Set master password");
                                            ui.add_space(4.0);
                                            theme::muted_caption(
                                                ui,
                                                "Protects the vault key with Argon2id. You will be prompted to unlock on launch.",
                                            );
                                            ui.add_space(10.0);

                                            ui.label(
                                                RichText::new("New password")
                                                    .color(TEXT_MUTED)
                                                    .size(SIZE_UI),
                                            );
                                            ui.add_space(2.0);
                                            ui.add(
                                                egui::TextEdit::singleline(
                                                    &mut self.new_password_input,
                                                )
                                                .password(true)
                                                .desired_width(280.0)
                                                .margin(Margin::symmetric(10.0, 7.0)),
                                            );
                                            ui.add_space(8.0);
                                            ui.label(
                                                RichText::new("Confirm password")
                                                    .color(TEXT_MUTED)
                                                    .size(SIZE_UI),
                                            );
                                            ui.add_space(2.0);
                                            ui.add(
                                                egui::TextEdit::singleline(
                                                    &mut self.confirm_password_input,
                                                )
                                                .password(true)
                                                .desired_width(280.0)
                                                .margin(Margin::symmetric(10.0, 7.0)),
                                            );

                                            ui.add_space(12.0);
                                            if theme::primary_button(
                                                ui,
                                                "Enable master password",
                                                !self.new_password_input.is_empty(),
                                                Vec2::new(190.0, 34.0),
                                            )
                                            .clicked()
                                            {
                                                if self.new_password_input.is_empty() {
                                                    self.vault_status_msg = Some(
                                                        "Password cannot be empty.".to_string(),
                                                    );
                                                } else if self.new_password_input
                                                    != self.confirm_password_input
                                                {
                                                    self.vault_status_msg = Some(
                                                        "Passwords do not match.".to_string(),
                                                    );
                                                } else if let Some(key) =
                                                    &self.session_manager.vault_key
                                                {
                                                    match self.vault_manager.set_master_password(
                                                        key,
                                                        &self.new_password_input,
                                                    ) {
                                                        Ok(_) => {
                                                            self.new_password_input.clear();
                                                            self.confirm_password_input.clear();
                                                            self.vault_status_msg = Some(
                                                                "Master password enabled."
                                                                    .to_string(),
                                                            );
                                                        }
                                                        Err(e) => {
                                                            self.vault_status_msg =
                                                                Some(format!("Error: {}", e));
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                    });

                                    if let Some(msg) = &self.vault_status_msg {
                                        ui.add_space(10.0);
                                        let is_err =
                                            msg.starts_with("Error") || msg.contains("not match");
                                        ui.label(
                                            RichText::new(msg)
                                                .color(if is_err { STATUS_ERR } else { STATUS_OK })
                                                .size(SIZE_UI),
                                        );
                                    }

                                    ui.add_space(14.0);
                                    if theme::subtle_button(ui, "Done").clicked() {
                                        close_clicked = true;
                                    }
                                }
                            });
                    });
                });
            });

        if !open || close_clicked {
            self.show_settings_modal = false;
            self.show_server_modal = false;
            self.show_context_settings = false;
            self.show_vault_modal = false;
            self.save_config();
            if save_needed {
                self.save_active_session();
            }
        }
    }
}

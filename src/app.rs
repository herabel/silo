use crate::engine::{
    execute_tool_with_context, fetch_available_models, run_agent_loop, strip_tool_tags, AgentConfig,
    AgentEvent, ModelInfo, StreamUpdate, DEEP_RESEARCH_DIRECTIVE,
};
use crate::runtime_env::build_configured_system_prompt;
use crate::session::{
    ChatImageAttachment, ChatMessage, ContextConfig, CustomPromptMode, MessageRole, Session,
    SessionManager, ToolCallRecord, ToolStatus,
};
use crate::ui_render::{render_message_content, render_welcome_hero};
use eframe::egui::{self, Color32, Frame, Margin, Pos2, Rect, RichText, Rounding, Stroke, Vec2};
use std::path::PathBuf;
use tokio::runtime::Handle;
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver, UnboundedSender};
use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct AppConfig {
    pub server_url: String,
    pub selected_model: String,
    pub encrypted_api_key: Option<Vec<u8>>,
    pub last_session_id: Option<String>,
    #[serde(default = "default_app_context_window")]
    pub default_context_window_tokens: usize,
    #[serde(default = "default_app_max_output")]
    pub default_max_output_tokens: usize,
    #[serde(default)]
    pub reasoning_effort: Option<String>,
    #[serde(default)]
    pub persistent_mode: bool,
    #[serde(default = "default_subagent_concurrency")]
    pub subagent_concurrency: usize,
}

fn default_app_context_window() -> usize {
    32768
}

fn default_app_max_output() -> usize {
    8192
}

fn default_subagent_concurrency() -> usize {
    1
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            server_url: "http://127.0.0.1:1234".to_string(),
            selected_model: "glm-4.7-flash".to_string(),
            encrypted_api_key: None,
            last_session_id: None,
            default_context_window_tokens: 32768,
            default_max_output_tokens: 8192,
            reasoning_effort: None,
            persistent_mode: false,
            subagent_concurrency: 1,
        }
    }
}

impl AppConfig {
    pub fn config_path() -> PathBuf {
        let dir = if let Ok(home) = std::env::var("USERPROFILE").or_else(|_| std::env::var("HOME"))
        {
            PathBuf::from(home).join(".silo")
        } else {
            PathBuf::from(".silo")
        };
        let _ = std::fs::create_dir_all(&dir);
        dir.join("config.json")
    }

    pub fn load() -> Self {
        let path = Self::config_path();
        if let Ok(bytes) = std::fs::read(&path) {
            if let Ok(cfg) = serde_json::from_slice::<AppConfig>(&bytes) {
                return cfg;
            }
        }
        Self::default()
    }

    pub fn save(&self) {
        let path = Self::config_path();
        if let Ok(data) = serde_json::to_string_pretty(self) {
            let _ = std::fs::write(&path, data);
        }
    }
}

const FONT_INTER_REGULAR: &[u8] = include_bytes!("../assets/fonts/Inter-Regular.ttf");
const FONT_INTER_SEMIBOLD: &[u8] = include_bytes!("../assets/fonts/Inter-SemiBold.ttf");
const FONT_JETBRAINS_MONO: &[u8] = include_bytes!("../assets/fonts/JetBrainsMono-Regular.ttf");

const CALC_DIRECTIVE: &str = r#"[CALC DIRECTIVE]:
The user requested a Python calculation or script execution. You MUST immediately invoke `execute_python(code)` to compute the exact result.
Do NOT write raw Python code blocks in chat without calling the `execute_python` tool.
Once the execution result is returned, present the verified numerical answer."#;

const RUN_DIRECTIVE: &str = r#"[RUN DIRECTIVE]:
The user requested a host command execution. You MUST immediately invoke `run_command(cmd)` to execute this command on the host.
Do NOT write shell commands in chat without calling the `run_command` tool.
Once the execution output is returned, inspect stdout/stderr and present the results."#;

const SKILL_DIRECTIVE: &str = r#"[SKILL DIRECTIVE]:
The user requested an agent skill execution. You MUST immediately invoke `run_skill(skill, script, args)` to execute the skill script.
Do NOT write manual code or output conversational filler when a dedicated skill is invoked.
Once the skill output is returned, review the output and present the result to the user."#;

pub fn split_user_directive(content: &str) -> Option<(&'static str, &'static str, &str, &str)> {
    let (icon, title) = if content.starts_with("DEEP RESEARCH DIRECTIVE:") {
        ("🔬", "Deep Research Protocol")
    } else if content.starts_with("[CALC DIRECTIVE]:") {
        ("🧮", "Python Calculation Directive")
    } else if content.starts_with("[RUN DIRECTIVE]:") {
        ("💻", "Host Command Directive")
    } else if content.starts_with("[SKILL DIRECTIVE]:") {
        ("⚡", "Skill Execution Directive")
    } else {
        return None;
    };

    if let Some((directive_part, user_part)) = content.split_once("\n\n---\n\n") {
        return Some((icon, title, directive_part.trim(), user_part.trim()));
    }

    if let Some(end_idx) =
        content.find("7. Verified Citation Matrix (DOIs, URLs, and source attribution).")
    {
        let split_pos =
            end_idx + "7. Verified Citation Matrix (DOIs, URLs, and source attribution).".len();
        let directive_part = content[..split_pos].trim();
        let user_part = content[split_pos..].trim().trim_start_matches("---").trim();
        return Some((icon, title, directive_part, user_part));
    }

    if let Some(end_idx) = content
        .find("Once the execution result is returned, present the verified numerical answer.")
    {
        let split_pos = end_idx
            + "Once the execution result is returned, present the verified numerical answer.".len();
        let directive_part = content[..split_pos].trim();
        let user_part = content[split_pos..].trim().trim_start_matches("---").trim();
        return Some((icon, title, directive_part, user_part));
    }

    if let Some(end_idx) = content.find(
        "Once the execution output is returned, inspect stdout/stderr and present the results.",
    ) {
        let split_pos = end_idx + "Once the execution output is returned, inspect stdout/stderr and present the results.".len();
        let directive_part = content[..split_pos].trim();
        let user_part = content[split_pos..].trim().trim_start_matches("---").trim();
        return Some((icon, title, directive_part, user_part));
    }

    if let Some(end_idx) = content.find(
        "Once the skill output is returned, review the output and present the result to the user.",
    ) {
        let split_pos = end_idx + "Once the skill output is returned, review the output and present the result to the user.".len();
        let directive_part = content[..split_pos].trim();
        let user_part = content[split_pos..].trim().trim_start_matches("---").trim();
        return Some((icon, title, directive_part, user_part));
    }

    None
}

#[derive(Debug, Clone, PartialEq)]
pub enum RollbackTarget {
    EditUser(String),
    RetryUser(String),
    RewindAssistant(String),
    RegenerateAssistant(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsTab {
    Server,
    Context,
    Vault,
}

pub struct SiloApp {
    pub session_manager: SessionManager,
    pub sessions: Vec<Session>,
    pub active_session_id: Option<String>,
    pub available_models: Vec<ModelInfo>,
    pub models_rx: Option<UnboundedReceiver<Vec<ModelInfo>>>,
    pub selected_model: String,
    pub input_text: String,
    pub session_filter: String,
    pub show_sidebar: bool,
    pub show_process_panel: bool,
    pub show_settings_modal: bool,
    pub settings_tab: SettingsTab,
    pub show_context_settings: bool,
    pub is_generating: bool,
    pub is_deep_active: bool,
    pub forced_tool: Option<String>,
    pub confirm_rollback: Option<String>,
    pub cancel_token: Option<CancellationToken>,
    pub agent_rx: Option<UnboundedReceiver<AgentEvent>>,
    pub tool_rx: Option<UnboundedReceiver<(String, String, bool, String)>>,
    pub tool_tx: Option<UnboundedSender<(String, String, bool, String)>>,
    pub live_thinking: String,
    pub live_content: String,
    pub live_tool_draft: String,
    pub pending_tool_calls: Vec<ToolCallRecord>,
    pub process_logs: Vec<String>,
    pub last_request_payload: Option<String>,
    pub staged_images: Vec<ChatImageAttachment>,
    pub status_message: String,
    pub tokio_handle: Handle,
    pub vault_manager: crate::vault::VaultManager,
    pub vault_unlocked: bool,
    pub master_password_input: String,
    pub password_error: Option<String>,
    pub show_vault_modal: bool,
    pub new_password_input: String,
    pub confirm_password_input: String,
    pub vault_status_msg: Option<String>,
    pub server_url: String,
    pub api_key: String,
    pub encrypted_api_key_backup: Option<Vec<u8>>,
    pub show_server_modal: bool,
    pub server_status_msg: Option<String>,
    pub models_tx: UnboundedSender<Vec<ModelInfo>>,
    pub editing_model_inline: bool,
    pub routing_policy: crate::engine::router::RoutingPolicy,
    pub default_context_window_tokens: usize,
    pub default_max_output_tokens: usize,
    pub reasoning_effort: Option<String>,
    pub persistent_mode: bool,
    pub subagent_concurrency: usize,
    pub last_prompt_tokens: Option<usize>,
    pub last_completion_tokens: Option<usize>,
    pub last_tps: Option<f64>,
    pub last_ttft_ms: Option<u64>,
}

impl SiloApp {
    pub fn new(cc: &eframe::CreationContext<'_>, handle: Handle) -> Self {
        egui_extras::install_image_loaders(&cc.egui_ctx);

        // Linear / Raycast Aesthetic Dark Theme
        let mut visuals = egui::Visuals::dark();
        visuals.panel_fill = Color32::from_rgb(11, 13, 19);
        visuals.window_fill = Color32::from_rgb(15, 18, 26);
        visuals.extreme_bg_color = Color32::from_rgb(8, 10, 15);

        // Widget colors & refined borders
        visuals.widgets.noninteractive.bg_fill = Color32::from_rgb(17, 21, 30);
        visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, Color32::from_rgb(28, 35, 48));
        visuals.widgets.noninteractive.rounding = Rounding::same(7.0);

        visuals.widgets.inactive.bg_fill = Color32::from_rgb(19, 23, 33);
        visuals.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, Color32::from_rgb(32, 40, 56));
        visuals.widgets.inactive.rounding = Rounding::same(7.0);

        visuals.widgets.hovered.bg_fill = Color32::from_rgb(27, 34, 49);
        visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, Color32::from_rgb(52, 65, 92));
        visuals.widgets.hovered.rounding = Rounding::same(7.0);

        visuals.widgets.active.bg_fill = Color32::from_rgb(36, 46, 68);
        visuals.widgets.active.bg_stroke = Stroke::new(1.0_f32, Color32::from_rgb(75, 96, 140));
        visuals.widgets.active.rounding = Rounding::same(7.0);

        visuals.selection.bg_fill = Color32::from_rgb(35, 60, 110);
        visuals.selection.stroke = Stroke::new(1.0_f32, Color32::from_rgb(96, 165, 250));

        cc.egui_ctx.set_visuals(visuals);

        // Embedded Inter & JetBrains Mono Fonts (Zero external dependencies, zero tofu)
        let mut fonts = egui::FontDefinitions::default();
        fonts.font_data.insert(
            "inter_regular".to_owned(),
            egui::FontData::from_static(FONT_INTER_REGULAR),
        );
        fonts.font_data.insert(
            "inter_semibold".to_owned(),
            egui::FontData::from_static(FONT_INTER_SEMIBOLD),
        );
        fonts.font_data.insert(
            "jetbrains_mono".to_owned(),
            egui::FontData::from_static(FONT_JETBRAINS_MONO),
        );

        // Proportional (UI text)
        fonts
            .families
            .get_mut(&egui::FontFamily::Proportional)
            .unwrap()
            .splice(
                0..0,
                vec!["inter_regular".to_owned(), "inter_semibold".to_owned()],
            );

        // Monospace (Code, Terminal, Statuses)
        fonts
            .families
            .get_mut(&egui::FontFamily::Monospace)
            .unwrap()
            .splice(0..0, vec!["jetbrains_mono".to_owned()]);

        // Bold
        fonts.families.insert(
            egui::FontFamily::Name("bold".into()),
            vec!["inter_semibold".to_owned(), "inter_regular".to_owned()],
        );

        // System symbol fallbacks
        if let Ok(data) = std::fs::read("C:\\Windows\\Fonts\\seguisym.ttf") {
            fonts
                .font_data
                .insert("segoe_sym".to_owned(), egui::FontData::from_owned(data));
            fonts
                .families
                .get_mut(&egui::FontFamily::Proportional)
                .unwrap()
                .push("segoe_sym".to_owned());
            fonts
                .families
                .get_mut(&egui::FontFamily::Monospace)
                .unwrap()
                .push("segoe_sym".to_owned());
        }
        if let Ok(data) = std::fs::read("C:\\Windows\\Fonts\\arial.ttf") {
            fonts
                .font_data
                .insert("arial".to_owned(), egui::FontData::from_owned(data));
            fonts
                .families
                .get_mut(&egui::FontFamily::Proportional)
                .unwrap()
                .push("arial".to_owned());
        }
        cc.egui_ctx.set_fonts(fonts);

        // Linear spacing & typography scale
        let mut style = (*cc.egui_ctx.style()).clone();
        style.spacing.item_spacing = Vec2::new(8.0, 8.0);
        style.spacing.button_padding = Vec2::new(10.0, 6.0);
        style.spacing.scroll.bar_width = 5.0;

        let mut text_styles = std::collections::BTreeMap::new();
        text_styles.insert(
            egui::TextStyle::Heading,
            egui::FontId::new(16.0, egui::FontFamily::Name("bold".into())),
        );
        text_styles.insert(
            egui::TextStyle::Body,
            egui::FontId::new(13.5, egui::FontFamily::Proportional),
        );
        text_styles.insert(
            egui::TextStyle::Monospace,
            egui::FontId::new(12.0, egui::FontFamily::Monospace),
        );
        text_styles.insert(
            egui::TextStyle::Button,
            egui::FontId::new(12.5, egui::FontFamily::Proportional),
        );
        text_styles.insert(
            egui::TextStyle::Small,
            egui::FontId::new(11.0, egui::FontFamily::Proportional),
        );
        style.text_styles = text_styles;
        cc.egui_ctx.set_style(style);

        let current_dir = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        let mut manager = SessionManager::new(current_dir);
        let vault_manager = crate::vault::VaultManager::new();

        let is_pass_protected = vault_manager.is_password_protected();
        let (vault_unlocked, mut sessions) = if is_pass_protected {
            (false, Vec::new())
        } else {
            if let Ok(key) = vault_manager.get_or_create_auto_key() {
                manager.set_vault_key(key);
            }
            (true, manager.load_all_sessions())
        };

        let config = AppConfig::load();
        let default_model = config.selected_model.clone();
        let server_url = config.server_url.clone();

        if let Ok(mut reg) = crate::engine::router::GLOBAL_INSTANCE_REGISTRY.write() {
            reg.register(crate::engine::router::InstanceMetrics::new(
                "primary",
                "Primary Endpoint",
                &server_url,
            ));
        }

        // Decrypt API key strictly in RAM via active VaultKey (ChaCha20-Poly1305)
        let mut api_key = String::new();
        if let Some(enc_bytes) = &config.encrypted_api_key {
            if let Some(key) = &manager.vault_key {
                if let Ok(dec) = key.decrypt(enc_bytes) {
                    api_key = String::from_utf8_lossy(&dec).to_string();
                }
            }
        }

        let active_id = if let Some(last_id) = &config.last_session_id {
            if sessions.iter().any(|s| &s.id == last_id) {
                Some(last_id.clone())
            } else {
                sessions.first().map(|f| f.id.clone())
            }
        } else if let Some(first) = sessions.first() {
            Some(first.id.clone())
        } else if vault_unlocked {
            let new_sess = Session::new(&default_model);
            let _ = manager.save_session(&new_sess);
            let id = new_sess.id.clone();
            sessions.push(new_sess);
            Some(id)
        } else {
            None
        };

        let selected_model = if let Some(aid) = &active_id {
            if let Some(sess) = sessions.iter().find(|s| &s.id == aid) {
                if !sess.active_model.is_empty() {
                    sess.active_model.clone()
                } else {
                    default_model
                }
            } else {
                default_model
            }
        } else {
            default_model
        };

        let (models_tx, models_rx) = unbounded_channel();
        let models_tx_init = models_tx.clone();
        let handle_clone = handle.clone();
        let url_clone = server_url.clone();
        let key_clone = if api_key.trim().is_empty() {
            None
        } else {
            Some(api_key.trim().to_string())
        };
        handle_clone.spawn(async move {
            let m = fetch_available_models(&url_clone, key_clone.as_deref()).await;
            let _ = models_tx_init.send(m);
        });

        Self {
            session_manager: manager,
            sessions,
            active_session_id: active_id,
            available_models: Vec::new(),
            models_rx: Some(models_rx),
            models_tx,
            selected_model,
            server_url,
            api_key,
            encrypted_api_key_backup: config.encrypted_api_key,
            show_server_modal: false,
            server_status_msg: None,
            editing_model_inline: false,
            input_text: String::new(),
            session_filter: String::new(),
            show_sidebar: true,
            show_process_panel: false,
            show_settings_modal: false,
            settings_tab: SettingsTab::Server,
            show_context_settings: false,
            is_generating: false,
            is_deep_active: false,
            forced_tool: None,
            confirm_rollback: None,
            cancel_token: None,
            agent_rx: None,
            tool_rx: None,
            tool_tx: None,
            live_thinking: String::new(),
            live_content: String::new(),
            live_tool_draft: String::new(),
            pending_tool_calls: Vec::new(),
            process_logs: Vec::new(),
            last_request_payload: None,
            staged_images: Vec::new(),
            status_message: "Ready".to_string(),
            tokio_handle: handle,
            vault_manager,
            vault_unlocked,
            master_password_input: String::new(),
            password_error: None,
            show_vault_modal: false,
            new_password_input: String::new(),
            confirm_password_input: String::new(),
            vault_status_msg: None,
            routing_policy: crate::engine::router::RoutingPolicy::default(),
            default_context_window_tokens: config.default_context_window_tokens,
            default_max_output_tokens: config.default_max_output_tokens,
            reasoning_effort: config.reasoning_effort,
            persistent_mode: config.persistent_mode,
            subagent_concurrency: config.subagent_concurrency.max(1),
            last_prompt_tokens: None,
            last_completion_tokens: None,
            last_tps: None,
            last_ttft_ms: None,
        }
    }

    pub fn active_session(&self) -> Option<&Session> {
        if let Some(id) = &self.active_session_id {
            self.sessions.iter().find(|s| &s.id == id)
        } else {
            None
        }
    }

    pub fn active_session_mut(&mut self) -> Option<&mut Session> {
        if let Some(id) = &self.active_session_id {
            self.sessions.iter_mut().find(|s| &s.id == id)
        } else {
            None
        }
    }

    pub fn save_active_session(&mut self) {
        let scratch = crate::engine::get_active_scratchpad();
        let board = crate::engine::snapshot_global_research_board();
        if let Some(sess) = self.active_session_mut() {
            sess.scratchpad = scratch;
            sess.research_board = board;
        }
        if let Some(sess) = self.active_session().cloned() {
            let mgr = self.session_manager.clone();
            self.tokio_handle.spawn_blocking(move || {
                let _ = mgr.save_session(&sess);
            });
        }
    }

    pub fn save_config(&self) {
        let encrypted_key = if self.api_key.trim().is_empty() {
            None
        } else if let Some(key) = &self.session_manager.vault_key {
            key.encrypt(self.api_key.trim().as_bytes()).ok()
        } else {
            self.encrypted_api_key_backup.clone()
        };

        let cfg = AppConfig {
            server_url: self.server_url.clone(),
            selected_model: self.selected_model.clone(),
            encrypted_api_key: encrypted_key,
            last_session_id: self.active_session_id.clone(),
            default_context_window_tokens: self.default_context_window_tokens,
            default_max_output_tokens: self.default_max_output_tokens,
            reasoning_effort: self.reasoning_effort.clone(),
            persistent_mode: self.persistent_mode,
            subagent_concurrency: self.subagent_concurrency.max(1),
        };
        cfg.save();

        // Keep router registry primary instance synchronized with current server URL
        if let Ok(mut reg) = crate::engine::router::GLOBAL_INSTANCE_REGISTRY.write() {
            reg.register(crate::engine::router::InstanceMetrics::new(
                "primary",
                "Primary Endpoint",
                &self.server_url,
            ));
        }
    }

    pub fn new_chat(&mut self) {
        let mut new_sess = Session::new(&self.selected_model);
        new_sess.context_config.context_window_tokens = self.default_context_window_tokens;
        new_sess.context_config.max_output_tokens = self.default_max_output_tokens;
        let id = new_sess.id.clone();
        let _ = self.session_manager.save_session(&new_sess);
        self.sessions.insert(0, new_sess);
        self.active_session_id = Some(id);
        self.is_deep_active = false;
        crate::engine::set_active_scratchpad("");
        crate::engine::restore_global_research_board(None);
        self.save_config();
        self.live_content.clear();
        self.live_thinking.clear();
        self.last_prompt_tokens = None;
        self.last_completion_tokens = None;
        self.last_tps = None;
        self.last_ttft_ms = None;
        self.status_message = "New chat created".to_string();
    }

    pub fn switch_session(&mut self, id: String) {
        if self.is_generating {
            self.cancel_current_generation();
        }
        self.save_active_session();
        self.active_session_id = Some(id);
        let (scratch, board, model) = if let Some(sess) = self.active_session() {
            (
                sess.scratchpad.clone(),
                sess.research_board.clone(),
                sess.active_model.clone(),
            )
        } else {
            (String::new(), None, String::new())
        };
        if !model.is_empty() {
            self.selected_model = model;
        }
        crate::engine::set_active_scratchpad(&scratch);
        crate::engine::restore_global_research_board(board);
        self.is_deep_active = self.active_session().is_some_and(|s| s.is_deep_research);
        self.live_content.clear();
        self.live_thinking.clear();
        self.last_prompt_tokens = None;
        self.last_completion_tokens = None;
        self.last_tps = None;
        self.last_ttft_ms = None;
        self.save_config();
    }

    pub fn cancel_current_generation(&mut self) {
        if let Some(token) = self.cancel_token.take() {
            token.cancel();
        }
        self.is_generating = false;
        self.agent_rx = None;
        self.tool_rx = None;
        self.tool_tx = None;
        self.pending_tool_calls.clear();
        self.status_message = "Cancelled".to_string();
    }

    pub fn execute_rollback(&mut self, target: RollbackTarget) {
        self.cancel_current_generation();
        self.confirm_rollback = None;

        let mut edit_content = None;
        let mut edit_images = None;
        let mut status_update = None;
        let mut trigger_generation = false;

        if let Some(sess) = self.active_session_mut() {
            match target {
                RollbackTarget::EditUser(msg_id) => {
                    if let Some(idx) = sess.messages.iter().position(|m| m.id == msg_id) {
                        let clean_text = if let Some((_, _, _, user_p)) =
                            split_user_directive(&sess.messages[idx].content)
                        {
                            user_p.to_string()
                        } else {
                            sess.messages[idx].content.clone()
                        };
                        edit_content = Some(clean_text);
                        edit_images = Some(sess.messages[idx].images.clone());
                        sess.messages.truncate(idx);
                        sess.updated_at = chrono::Utc::now();
                        status_update = Some(format!("Rolled back to message #{}", idx + 1));
                    }
                }
                RollbackTarget::RetryUser(msg_id) => {
                    if let Some(idx) = sess.messages.iter().position(|m| m.id == msg_id) {
                        sess.messages.truncate(idx + 1);
                        sess.updated_at = chrono::Utc::now();
                        trigger_generation = true;
                    }
                }
                RollbackTarget::RewindAssistant(msg_id) => {
                    if let Some(idx) = sess.messages.iter().position(|m| m.id == msg_id) {
                        sess.messages.truncate(idx + 1);
                        sess.updated_at = chrono::Utc::now();
                        status_update =
                            Some(format!("Rewound conversation to checkpoint #{}", idx + 1));
                    }
                }
                RollbackTarget::RegenerateAssistant(msg_id) => {
                    if let Some(idx) = sess.messages.iter().position(|m| m.id == msg_id) {
                        sess.messages.truncate(idx);
                        sess.updated_at = chrono::Utc::now();
                        trigger_generation = true;
                    }
                }
            }
        }

        if let Some(text) = edit_content {
            self.input_text = text;
        }
        if let Some(imgs) = edit_images {
            self.staged_images = imgs;
        }
        if let Some(status) = status_update {
            self.status_message = status;
        }

        self.save_active_session();

        if trigger_generation {
            self.start_generation();
        }
    }

    pub fn paste_image_from_clipboard(&mut self) {
        match ChatImageAttachment::from_clipboard() {
            Ok(att) => {
                let dims = format!("{}x{}", att.width, att.height);
                let kb = att.byte_size / 1024;
                self.status_message = format!("Attached clipboard image ({} px, {} KB)", dims, kb);
                self.staged_images.push(att);
            }
            Err(err) => {
                self.status_message = format!("Clipboard paste: {}", err);
            }
        }
    }

    pub fn attach_image_from_path(&mut self, path: &std::path::Path) {
        match ChatImageAttachment::from_file_path(path) {
            Ok(att) => {
                let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("image");
                let dims = format!("{}x{}", att.width, att.height);
                let kb = att.byte_size / 1024;
                self.status_message = format!("Attached {} ({} px, {} KB)", name, dims, kb);
                self.staged_images.push(att);
            }
            Err(err) => {
                self.status_message = format!("Failed to attach image: {}", err);
            }
        }
    }

    pub fn send_message(&mut self) {
        let raw_text = self.input_text.trim().to_string();
        let images = std::mem::take(&mut self.staged_images);
        if (raw_text.is_empty() && images.is_empty()) || self.is_generating {
            return;
        }

        self.input_text.clear();

        let lower = raw_text.to_lowercase();
        let is_deep = lower.starts_with("/deep");
        let is_calc = lower.starts_with("/calc");
        let is_run = lower.starts_with("/run");
        let is_skill = lower.starts_with("/skill");

        let session_is_deep = self.active_session().is_some_and(|s| s.is_deep_research);
        let effective_deep = is_deep || session_is_deep;

        let (user_text, directive_opt, forced_tool) = if is_deep {
            let topic = raw_text[5..].trim().to_string();
            let effective = if topic.is_empty() {
                "Conduct a deep technical investigation".to_string()
            } else {
                topic
            };
            (effective, Some(DEEP_RESEARCH_DIRECTIVE), None)
        } else if is_skill {
            let topic = raw_text[6..].trim().to_string();
            let effective = if topic.is_empty() {
                "Execute the installed skill".to_string()
            } else {
                topic
            };
            (
                effective,
                Some(SKILL_DIRECTIVE),
                Some("run_skill".to_string()),
            )
        } else if session_is_deep {
            // Continuation turn in a persistent Deep Research session:
            // don't reinject the massive directive, keep user input natural while preserving tool mode
            (raw_text, None, None)
        } else if is_calc {
            let code_or_topic = raw_text[5..].trim().to_string();
            let effective = if code_or_topic.is_empty() {
                "Calculate and run Python computation".to_string()
            } else {
                code_or_topic
            };
            (
                effective,
                Some(CALC_DIRECTIVE),
                Some("execute_python".to_string()),
            )
        } else if is_run {
            let cmd_or_topic = raw_text[4..].trim().to_string();
            let effective = if cmd_or_topic.is_empty() {
                "Execute host shell command".to_string()
            } else {
                cmd_or_topic
            };
            (
                effective,
                Some(RUN_DIRECTIVE),
                Some("run_command".to_string()),
            )
        } else if raw_text.is_empty() && !images.is_empty() {
            ("Please analyze the attached image.".to_string(), None, None)
        } else {
            (raw_text, None, None)
        };

        self.is_deep_active = effective_deep;
        self.forced_tool = forced_tool;

        if effective_deep {
            crate::engine::init_global_research_board(&user_text);
        }

        // Append user message (and directive if applicable)
        if let Some(sess) = self.active_session_mut() {
            if effective_deep {
                sess.is_deep_research = true;
            }
            let final_user_text = if let Some(directive) = directive_opt {
                format!("{}\n\n---\n\n{}", directive, user_text)
            } else {
                user_text
            };
            sess.messages
                .push(ChatMessage::user_with_images(&final_user_text, images));
            sess.update_title_from_first_message();
            sess.updated_at = chrono::Utc::now();
        }
        self.save_active_session();

        self.start_generation();
    }

    pub fn start_generation(&mut self) {
        let mut sess = match self.active_session() {
            Some(s) => s.clone(),
            None => return,
        };

        self.is_generating = true;
        self.live_content.clear();
        self.live_thinking.clear();
        self.live_tool_draft.clear();
        self.pending_tool_calls.clear();

        let cancel_token = CancellationToken::new();
        self.cancel_token = Some(cancel_token.clone());

        let (tx, rx) = unbounded_channel();
        self.agent_rx = Some(rx);

        let model = self.selected_model.clone();
        let system_prompt = build_configured_system_prompt(&sess.context_config);
        let messages = sess.messages.clone();

        // Register active image bytes in secure in-memory context for tools
        let active_img_bytes = sess
            .messages
            .iter()
            .rev()
            .find_map(|m| m.images.first().and_then(|img| img.raw_bytes()));
        crate::engine::set_active_session_image(active_img_bytes);

        let forced_tool = self.forced_tool.take();

        let approx_context_tokens =
            sess.messages.iter().map(|m| m.content.len()).sum::<usize>() / 4;
        let route_action = if let Ok(reg) = crate::engine::router::GLOBAL_INSTANCE_REGISTRY.read() {
            self.routing_policy
                .decide_route(&sess.routing, &reg, approx_context_tokens)
        } else {
            crate::engine::router::RoutingAction::FallbackDefault {
                reason: "Registry lock poisoned",
            }
        };

        let (base_url, api_key) = match route_action {
            crate::engine::router::RoutingAction::UsePinned {
                instance_id,
                reason,
            } => {
                sess.routing.pinned_instance_id = Some(instance_id.clone());
                self.process_logs
                    .push(format!("◈ [Router] Affinity: {} ({})", instance_id, reason));
                if let Ok(reg) = crate::engine::router::GLOBAL_INSTANCE_REGISTRY.read() {
                    if let Some(inst) = reg.get(&instance_id) {
                        if instance_id == "primary" {
                            (
                                self.server_url.clone(),
                                if self.api_key.trim().is_empty() {
                                    None
                                } else {
                                    Some(self.api_key.trim().to_string())
                                },
                            )
                        } else {
                            (
                                inst.base_url.clone(),
                                inst.api_key.clone().or_else(|| {
                                    if self.api_key.trim().is_empty() {
                                        None
                                    } else {
                                        Some(self.api_key.trim().to_string())
                                    }
                                }),
                            )
                        }
                    } else {
                        (
                            self.server_url.clone(),
                            if self.api_key.trim().is_empty() {
                                None
                            } else {
                                Some(self.api_key.trim().to_string())
                            },
                        )
                    }
                } else {
                    (
                        self.server_url.clone(),
                        if self.api_key.trim().is_empty() {
                            None
                        } else {
                            Some(self.api_key.trim().to_string())
                        },
                    )
                }
            }
            crate::engine::router::RoutingAction::EvictAndSwitch {
                old_instance_id,
                new_instance_id,
                reason,
            } => {
                self.process_logs.push(format!(
                    "◈ [Router] SLA Eviction: {} -> {} ({:?})",
                    old_instance_id, new_instance_id, reason
                ));
                sess.routing.pinned_instance_id = Some(new_instance_id.clone());
                sess.routing.consecutive_slow_turns = 0;
                if let Ok(reg) = crate::engine::router::GLOBAL_INSTANCE_REGISTRY.read() {
                    if let Some(inst) = reg.get(&new_instance_id) {
                        if new_instance_id == "primary" {
                            (
                                self.server_url.clone(),
                                if self.api_key.trim().is_empty() {
                                    None
                                } else {
                                    Some(self.api_key.trim().to_string())
                                },
                            )
                        } else {
                            (
                                inst.base_url.clone(),
                                inst.api_key.clone().or_else(|| {
                                    if self.api_key.trim().is_empty() {
                                        None
                                    } else {
                                        Some(self.api_key.trim().to_string())
                                    }
                                }),
                            )
                        }
                    } else {
                        (
                            self.server_url.clone(),
                            if self.api_key.trim().is_empty() {
                                None
                            } else {
                                Some(self.api_key.trim().to_string())
                            },
                        )
                    }
                } else {
                    (
                        self.server_url.clone(),
                        if self.api_key.trim().is_empty() {
                            None
                        } else {
                            Some(self.api_key.trim().to_string())
                        },
                    )
                }
            }
            crate::engine::router::RoutingAction::InitialSelection { instance_id } => {
                sess.routing.pinned_instance_id = Some(instance_id.clone());
                self.process_logs
                    .push(format!("◈ [Router] Instance selection: {}", instance_id));
                if let Ok(reg) = crate::engine::router::GLOBAL_INSTANCE_REGISTRY.read() {
                    if let Some(inst) = reg.get(&instance_id) {
                        if instance_id == "primary" {
                            (
                                self.server_url.clone(),
                                if self.api_key.trim().is_empty() {
                                    None
                                } else {
                                    Some(self.api_key.trim().to_string())
                                },
                            )
                        } else {
                            (
                                inst.base_url.clone(),
                                inst.api_key.clone().or_else(|| {
                                    if self.api_key.trim().is_empty() {
                                        None
                                    } else {
                                        Some(self.api_key.trim().to_string())
                                    }
                                }),
                            )
                        }
                    } else {
                        (
                            self.server_url.clone(),
                            if self.api_key.trim().is_empty() {
                                None
                            } else {
                                Some(self.api_key.trim().to_string())
                            },
                        )
                    }
                } else {
                    (
                        self.server_url.clone(),
                        if self.api_key.trim().is_empty() {
                            None
                        } else {
                            Some(self.api_key.trim().to_string())
                        },
                    )
                }
            }
            crate::engine::router::RoutingAction::FallbackDefault { reason } => {
                self.process_logs
                    .push(format!("◈ [Router] Default endpoint ({})", reason));
                (
                    self.server_url.clone(),
                    if self.api_key.trim().is_empty() {
                        None
                    } else {
                        Some(self.api_key.trim().to_string())
                    },
                )
            }
        };

        if let Some(active) = self.active_session_mut() {
            active.routing = sess.routing.clone();
        }

        let mut agent_cfg = AgentConfig::new(
            base_url,
            api_key,
            model,
            system_prompt,
            sess.context_config.clone(),
            self.is_deep_active,
            None,
        );
        agent_cfg.initial_forced_tool = forced_tool;
        agent_cfg.reasoning_effort = self.reasoning_effort.clone();
        agent_cfg.subagent_concurrency = self.subagent_concurrency.max(1);

        let is_persistent = self.persistent_mode;
        let persistent_query = messages
            .iter()
            .rev()
            .find(|m| m.role == crate::session::MessageRole::User)
            .map(|m| m.content.clone())
            .unwrap_or_default();

        self.tokio_handle.spawn(async move {
            if is_persistent && !persistent_query.trim().is_empty() {
                crate::engine::run_persistent_loop(&persistent_query, agent_cfg, 4, tx, cancel_token).await;
            } else {
                run_agent_loop(messages, agent_cfg, tx, cancel_token).await;
            }
        });

        self.status_message = "Generating...".to_string();
    }

    pub fn dispatch_manual_tool_execution(&mut self, tool_name: String, code_or_cmd: String) {
        if self.is_generating {
            return;
        }

        let id = uuid::Uuid::new_v4().to_string();
        let args_json = if tool_name == "execute_python" {
            serde_json::json!({ "code": code_or_cmd }).to_string()
        } else {
            serde_json::json!({ "cmd": code_or_cmd }).to_string()
        };

        let tc = ToolCallRecord {
            id: id.clone(),
            name: tool_name.clone(),
            arguments: args_json.clone(),
            output: None,
            status: ToolStatus::Running,
        };

        self.pending_tool_calls = vec![tc.clone()];
        if let Some(sess) = self.active_session_mut() {
            let mut assistant_msg =
                ChatMessage::assistant(format!("Running `{}`...", tool_name), None);
            assistant_msg.tool_calls.push(tc);
            sess.messages.push(assistant_msg);
        }
        self.save_active_session();

        let (tx, rx) = unbounded_channel();
        self.tool_rx = Some(rx);
        self.tool_tx = Some(tx.clone());
        self.show_process_panel = true;
        self.status_message = format!("Running tool: {}...", tool_name);

        let ctx_cfg = self
            .active_session()
            .map(|s| s.context_config.clone())
            .unwrap_or_default();

        self.tokio_handle.spawn(async move {
            let (ok, output) = execute_tool_with_context(&tool_name, &args_json, &ctx_cfg).await;
            let _ = tx.send((id, tool_name, ok, output));
        });
    }

    pub fn handle_agent_events(&mut self) {
        let mut events = Vec::new();
        if let Some(rx) = &mut self.agent_rx {
            while let Ok(ev) = rx.try_recv() {
                events.push(ev);
            }
        } else {
            return;
        }

        let mut finish_stream = false;
        let mut needs_save = false;

        for event in events {
            match event {
                AgentEvent::StepStarted {
                    step,
                    max_steps,
                    enable_tools,
                } => {
                    self.live_content.clear();
                    self.live_thinking.clear();
                    self.live_tool_draft.clear();
                    self.status_message = if self.is_deep_active {
                        format!(
                            "Deep Research [{}/{}] (tools: {})...",
                            step, max_steps, enable_tools
                        )
                    } else {
                        format!("Step [{}/{}]...", step, max_steps)
                    };
                }
                AgentEvent::SynthesisPhaseEntered { mandate_message } => {
                    self.process_logs.push(
                        "[Synthesis Phase]: Research complete, synthesizing final dossier."
                            .to_string(),
                    );
                    if let Some(sess) = self.active_session_mut() {
                        sess.messages.push(mandate_message);
                        sess.updated_at = chrono::Utc::now();
                    }
                    needs_save = true;
                    self.status_message = "Synthesizing final dossier...".to_string();
                }
                AgentEvent::EvidenceBoardInjected {
                    chars,
                    system_message,
                } => {
                    self.process_logs
                        .push(format!("[Evidence Board]: Injected {} chars.", chars));
                    if let Some(sess) = self.active_session_mut() {
                        sess.messages.push(system_message);
                        sess.updated_at = chrono::Utc::now();
                    }
                    needs_save = true;
                }
                AgentEvent::Stream(su) => match su {
                    StreamUpdate::Token(t) => {
                        if !(self.live_content.is_empty() && t.trim().is_empty()) {
                            self.live_content.push_str(&t);
                        }
                    }
                    StreamUpdate::Thinking(th) => {
                        self.live_thinking.push_str(&th);
                    }
                    StreamUpdate::ToolDrafting(draft) => {
                        self.live_tool_draft.push_str(&draft);
                    }
                    StreamUpdate::Log(l) => {
                        let ts = chrono::Local::now().format("%H:%M:%S").to_string();
                        self.process_logs.push(format!("[{}] {}", ts, l));
                    }
                    StreamUpdate::Payload(p) => {
                        self.last_request_payload = Some(p);
                    }
                    StreamUpdate::Telemetry {
                        ttft_ms,
                        tps,
                        prompt_tokens,
                        completion_tokens,
                    } => {
                        self.last_ttft_ms = Some(ttft_ms);
                        self.last_tps = Some(tps);
                        if prompt_tokens.is_some() {
                            self.last_prompt_tokens = prompt_tokens.map(|x| x as usize);
                        }
                        if completion_tokens.is_some() {
                            self.last_completion_tokens = completion_tokens.map(|x| x as usize);
                        }
                        let policy = self.routing_policy.clone();
                        if let Some(sess) = self.active_session_mut() {
                            let pinned = sess
                                .routing
                                .pinned_instance_id
                                .clone()
                                .unwrap_or_else(|| "primary".to_string());
                            if let Ok(mut reg) =
                                crate::engine::router::GLOBAL_INSTANCE_REGISTRY.write()
                            {
                                policy.update_after_turn(
                                    &mut sess.routing,
                                    &mut reg,
                                    &pinned,
                                    ttft_ms as f64,
                                    tps,
                                    false,
                                    Some(200),
                                );
                            }
                        }
                    }
                    StreamUpdate::Finished { .. } | StreamUpdate::Error(_) => {}
                },
                AgentEvent::Notice(msg) => {
                    self.process_logs.push(msg);
                }
                AgentEvent::NudgeMessages {
                    assistant,
                    follow_up,
                } => {
                    if let Some(sess) = self.active_session_mut() {
                        sess.messages.push(assistant);
                        sess.messages.push(follow_up);
                        sess.updated_at = chrono::Utc::now();
                    }
                    needs_save = true;
                    self.live_content.clear();
                    self.live_thinking.clear();
                    self.live_tool_draft.clear();
                }
                AgentEvent::AssistantToolMessage(msg) => {
                    self.pending_tool_calls = msg.tool_calls.clone();
                    self.show_process_panel = true;
                    if let Some(sess) = self.active_session_mut() {
                        sess.messages.push(msg);
                        sess.updated_at = chrono::Utc::now();
                    }
                    needs_save = true;
                    self.live_content.clear();
                    self.live_thinking.clear();
                    self.live_tool_draft.clear();
                }
                AgentEvent::ToolBatchStarted {
                    batch_names,
                    parallel,
                } => {
                    self.show_process_panel = true;
                    if parallel {
                        self.status_message =
                            format!("Running {} tools in parallel...", batch_names.len());
                    } else if let Some(name) = batch_names.first() {
                        self.status_message = format!("Running tool: {}...", name);
                    }
                }
                AgentEvent::ToolCompleted {
                    tool_id,
                    tool_name,
                    ok,
                    raw_output,
                    masked_output,
                    tool_message,
                } => {
                    self.process_logs
                        .push(format!("[Tool {}]:
{}", tool_name, raw_output));

                    if let Some(tc) = self.pending_tool_calls.iter_mut().find(|t| t.id == tool_id)
                    {
                        tc.status = if ok {
                            ToolStatus::Success
                        } else {
                            ToolStatus::Failed
                        };
                        tc.output = Some(masked_output.clone());
                    }

                    if let Some(sess) = self.active_session_mut() {
                        let mut target_asst_idx = None;
                        for (idx, msg) in sess.messages.iter_mut().enumerate().rev() {
                            if msg.role == MessageRole::Assistant {
                                if let Some(tc) = msg.tool_calls.iter_mut().find(|t| t.id == tool_id)
                                {
                                    tc.status = if ok {
                                        ToolStatus::Success
                                    } else {
                                        ToolStatus::Failed
                                    };
                                    tc.output = Some(masked_output.clone());
                                    target_asst_idx = Some(idx);
                                    break;
                                }
                            }
                        }

                        if let Some(asst_idx) = target_asst_idx {
                            let tool_order: Vec<String> = sess.messages[asst_idx]
                                .tool_calls
                                .iter()
                                .map(|tc| tc.id.clone())
                                .collect();
                            sess.messages.push(tool_message);
                            let start_idx = asst_idx + 1;
                            let end_idx = sess.messages.len();
                            if start_idx < end_idx {
                                sess.messages[start_idx..end_idx].sort_by_key(|m| {
                                    m.tool_call_id
                                        .as_ref()
                                        .and_then(|id| tool_order.iter().position(|x| x == id))
                                        .unwrap_or(usize::MAX)
                                });
                            }
                        } else {
                            sess.messages.push(tool_message);
                        }
                        sess.updated_at = chrono::Utc::now();
                    }
                    needs_save = true;
                }
                AgentEvent::AssistantFinalMessage(msg) => {
                    if let Some(sess) = self.active_session_mut() {
                        sess.messages.push(msg);
                        sess.updated_at = chrono::Utc::now();
                    }
                    needs_save = true;
                    self.live_content.clear();
                    self.live_thinking.clear();
                    self.live_tool_draft.clear();
                    self.pending_tool_calls.clear();
                }
                AgentEvent::Error(err) => {
                    let policy = self.routing_policy.clone();
                    if let Some(sess) = self.active_session_mut() {
                        let pinned = sess
                            .routing
                            .pinned_instance_id
                            .clone()
                            .unwrap_or_else(|| "primary".to_string());
                        if let Ok(mut reg) = crate::engine::router::GLOBAL_INSTANCE_REGISTRY.write()
                        {
                            policy.update_after_turn(
                                &mut sess.routing,
                                &mut reg,
                                &pinned,
                                0.0,
                                0.0,
                                true,
                                None,
                            );
                        }
                        sess.messages
                            .push(ChatMessage::assistant(format!("[Error] {}", err), None));
                    }
                    needs_save = true;
                    self.status_message = format!("Error: {}", err);
                    finish_stream = true;
                }
                AgentEvent::Cancelled => {
                    self.status_message = "Cancelled".to_string();
                    finish_stream = true;
                }
                AgentEvent::Done => {
                    self.status_message = "Ready".to_string();
                    finish_stream = true;
                }
            }
        }

        if self.process_logs.len() > 200 {
            let excess = self.process_logs.len() - 200;
            self.process_logs.drain(0..excess);
        }

        if needs_save || finish_stream {
            self.save_active_session();
        }

        if finish_stream {
            self.is_generating = false;
            self.agent_rx = None;
            self.live_content.clear();
            self.live_thinking.clear();
            self.live_tool_draft.clear();
            self.pending_tool_calls.clear();
        }
    }

    pub fn on_manual_tool_completed(
        &mut self,
        tool_id: String,
        tool_name: String,
        ok: bool,
        output: String,
    ) {
        self.process_logs
            .push(format!("[Tool {}]:
{}", tool_name, output));
        let masked_output = if let Some(sess) = self.active_session() {
            crate::runtime_env::mask_output_data(&output, &sess.context_config)
        } else {
            output
        };

        let mut fetch_count = 0;
        let instruction = crate::engine::format_tool_instruction(
            &tool_name,
            &masked_output,
            self.is_deep_active,
            &mut fetch_count,
            8,
        );

        if let Some(sess) = self.active_session_mut() {
            for msg in sess.messages.iter_mut().rev() {
                if msg.role == MessageRole::Assistant {
                    if let Some(tc) = msg.tool_calls.iter_mut().find(|t| t.id == tool_id) {
                        tc.status = if ok {
                            ToolStatus::Success
                        } else {
                            ToolStatus::Failed
                        };
                        tc.output = Some(masked_output.clone());
                        break;
                    }
                }
            }
            sess.messages.push(ChatMessage::tool(instruction, &tool_id));
            sess.updated_at = chrono::Utc::now();
        }

        self.tool_rx = None;
        self.tool_tx = None;
        self.pending_tool_calls.clear();
        self.save_active_session();
        self.start_generation();
    }
}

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
        "read_file" => "Analyzed",
        "search_files" | "search" => "Search",
        "list_dir" => "List dir",
        "execute_python" | "python" => "Ran Python",
        "run_command" => "Ran command",
        "web_search" => "Web search",
        "arxiv_search" | "arxiv" => "arXiv search",
        "fetch_arxiv_paper" | "fetch_arxiv" | "arxiv_paper" => "arXiv full paper",
        "fetch_page" | "fetch" => "Fetched",
        "run_skill" | "skill" => "Ran skill",
        _ => "Ran",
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
                    detail = format!("{} #L{}-{}", file_name, s, e);
                } else if let Some(s) = start {
                    detail = format!("{} #L{}", file_name, s);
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
                        .nth(57)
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
                    let end_pos = c.char_indices().nth(57).map(|(i, _)| i).unwrap_or(c.len());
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

impl eframe::App for SiloApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.handle_agent_events();

        // 0. LOCK SCREEN IF VAULT IS LOCKED
        if !self.vault_unlocked {
            egui::CentralPanel::default()
                .frame(egui::Frame::none().fill(Color32::from_rgb(10, 14, 20)))
                .show(ctx, |ui| {
                    ui.vertical_centered(|ui| {
                        let avail_h = ui.available_height();
                        ui.add_space(avail_h * 0.28);

                        ui.label(
                            RichText::new("SILO SECURE VAULT")
                                .size(24.0)
                                .strong()
                                .color(Color32::from_rgb(248, 250, 252)),
                        );
                        ui.add_space(8.0);
                        ui.label(
                            RichText::new(
                                "Encrypted local store (XChaCha20-Poly1305 + shake-entropy)",
                            )
                            .size(12.5)
                            .color(Color32::from_rgb(148, 163, 184)),
                        );
                        ui.add_space(24.0);

                        ui.label(
                            RichText::new("Enter Master Password to unlock sessions:")
                                .size(13.0)
                                .color(Color32::from_rgb(226, 232, 240)),
                        );
                        ui.add_space(10.0);

                        let mut submit = false;
                        ui.horizontal(|ui| {
                            ui.add_space((ui.available_width() - 320.0).max(0.0) / 2.0);
                            let edit = ui.add_sized(
                                [320.0, 36.0],
                                egui::TextEdit::singleline(&mut self.master_password_input)
                                    .password(true)
                                    .hint_text("Master Password..."),
                            );
                            if edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                                submit = true;
                            }
                        });

                        ui.add_space(14.0);

                        if ui
                            .add_sized(
                                [160.0, 34.0],
                                egui::Button::new(RichText::new("Unlock Vault").strong()),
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
                                RichText::new(format!("[!] {}", err))
                                    .color(Color32::from_rgb(248, 113, 113))
                                    .size(12.5),
                            );
                        }
                    });
                });
            return;
        }

        // Drag and drop image files onto application window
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
                            format!("Attached dropped image ({}x{} px)", att.width, att.height);
                        self.staged_images.push(att);
                    }
                }
            }
        }

        // Global clipboard paste shortcut (Ctrl+V) when clipboard contains an image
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
                        Some(format!("Connected! Found {} model(s).", models.len()));
                    self.available_models = models;
                } else {
                    self.server_status_msg = Some("Connection check returned 0 models (host unreachable or invalid endpoint).".to_string());
                }
            }
        }

        if self.is_generating {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }

        // 1. TOP NAVIGATION & STATUS BAR (Antigravity/Linear sleek menu bar)
        egui::TopBottomPanel::top("top_bar")
            .frame(
                Frame::none()
                    .fill(Color32::from_rgb(10, 12, 17))
                    .stroke(Stroke::new(1.0_f32, Color32::from_rgb(22, 27, 38)))
                    .inner_margin(Margin::symmetric(14.0, 7.0)),
            )
            .show(ctx, |ui| {
                let mut toggle_deep = false;
                let mut toggle_ctx_settings = false;
                let mut toggle_vault_settings = false;

                ui.horizontal(|ui| {
                    // Right aligned group first: NEVER overlapped!
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        // Terminal logs toggle
                        let logs_count = self.process_logs.len();
                        let term_text = format!("◈ Logs ({})", logs_count);
                        let term_btn = ui.add(
                            egui::Button::new(
                                RichText::new(term_text)
                                    .color(if self.show_process_panel {
                                        Color32::from_rgb(96, 165, 250)
                                    } else {
                                        Color32::from_rgb(148, 163, 184)
                                    })
                                    .size(11.5),
                            )
                            .fill(if self.show_process_panel {
                                Color32::from_rgb(22, 32, 50)
                            } else {
                                Color32::from_rgb(17, 21, 30)
                            })
                            .stroke(Stroke::new(
                                1.0_f32,
                                if self.show_process_panel {
                                    Color32::from_rgb(59, 130, 246)
                                } else {
                                    Color32::from_rgb(30, 37, 52)
                                },
                            ))
                            .rounding(Rounding::same(6.0)),
                        );
                        if term_btn.clicked() {
                            self.show_process_panel = !self.show_process_panel;
                        }

                        ui.add_space(8.0);

                        // Model Selector (Dropdown + Direct Text Input)
                        if self.editing_model_inline {
                            let re = ui.add(
                                egui::TextEdit::singleline(&mut self.selected_model)
                                    .desired_width(190.0)
                                    .font(egui::TextStyle::Monospace)
                                    .hint_text("model-name..."),
                            );
                            if re.lost_focus() || (re.changed() && ui.input(|i| i.key_pressed(egui::Key::Enter))) {
                                self.editing_model_inline = false;
                                let new_m = self.selected_model.clone();
                                if let Some(sess) = self.active_session_mut() {
                                    sess.active_model = new_m;
                                }
                                self.save_active_session();
                                self.save_config();
                            }
                        } else if !self.available_models.is_empty() {
                            let prev_combo_model = self.selected_model.clone();
                            egui::ComboBox::from_id_salt("model_selector")
                                .selected_text(
                                    RichText::new(&self.selected_model)
                                        .color(Color32::from_rgb(52, 211, 153))
                                        .monospace()
                                        .size(11.5),
                                )
                                .show_ui(ui, |ui| {
                                    for m in &self.available_models {
                                        let label = if m.is_loaded {
                                            format!("● [Active] {}", m.id)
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
                            if self.selected_model != prev_combo_model {
                                let new_m = self.selected_model.clone();
                                if let Some(sess) = self.active_session_mut() {
                                    sess.active_model = new_m;
                                }
                                self.save_active_session();
                                self.save_config();
                            }
                        } else {
                            let lbl = ui.add(
                                egui::Button::new(
                                    RichText::new(&self.selected_model)
                                        .color(Color32::from_rgb(52, 211, 153))
                                        .monospace()
                                        .size(11.5),
                                )
                                .fill(Color32::from_rgb(17, 21, 30))
                                .stroke(Stroke::new(1.0_f32, Color32::from_rgb(30, 37, 52)))
                                .rounding(Rounding::same(6.0)),
                            );
                            if lbl.clicked() {
                                self.editing_model_inline = true;
                            }
                        }

                        // Toggle Text Edit / Dropdown mode
                        let edit_icon = if self.editing_model_inline {
                            "Done"
                        } else {
                            "Edit"
                        };
                        let edit_btn = ui.add(
                            egui::Button::new(
                                RichText::new(edit_icon)
                                    .color(Color32::from_rgb(148, 163, 184))
                                    .size(11.0),
                            )
                            .fill(Color32::from_rgb(17, 21, 30))
                            .stroke(Stroke::new(1.0_f32, Color32::from_rgb(30, 37, 52)))
                            .rounding(Rounding::same(4.0)),
                        );
                        if edit_btn.clicked() {
                            self.editing_model_inline = !self.editing_model_inline;
                        }

                        ui.add_space(6.0);

                        // Server / Host Settings Button
                        let host_text = if self.server_url.contains("127.0.0.1")
                            || self.server_url.contains("localhost")
                        {
                            if let Some(port_idx) = self.server_url.rfind(':') {
                                format!(
                                    ":{}",
                                    &self.server_url[port_idx + 1..].trim_end_matches('/')
                                )
                            } else {
                                "Local".to_string()
                            }
                        } else {
                            "Cloud".to_string()
                        };

                        let is_server_active = self.show_settings_modal && self.settings_tab == SettingsTab::Server;
                        let host_btn = ui.add(
                            egui::Button::new(
                                RichText::new(host_text)
                                    .color(if is_server_active {
                                        Color32::from_rgb(56, 189, 248)
                                    } else {
                                        Color32::from_rgb(148, 163, 184)
                                    })
                                    .monospace()
                                    .size(11.5),
                            )
                            .fill(if is_server_active {
                                Color32::from_rgb(16, 28, 44)
                            } else {
                                Color32::from_rgb(17, 21, 30)
                            })
                            .stroke(Stroke::new(
                                1.0_f32,
                                if is_server_active {
                                    Color32::from_rgb(56, 189, 248)
                                } else {
                                    Color32::from_rgb(30, 37, 52)
                                },
                            ))
                            .rounding(Rounding::same(6.0)),
                        );
                        if host_btn.clicked() {
                            if self.show_settings_modal && self.settings_tab == SettingsTab::Server {
                                self.show_settings_modal = false;
                            } else {
                                self.show_settings_modal = true;
                                self.settings_tab = SettingsTab::Server;
                            }
                        }

                        ui.add_space(8.0);

                        // Instance Affinity & Routing Telemetry Badge
                        if let Some(sess) = self.active_session() {
                            let pinned_label = sess.routing.pinned_instance_id.as_deref().unwrap_or("auto");
                            let last_speed = match (sess.routing.last_tps, sess.routing.last_ttft_ms) {
                                (Some(tps), Some(ttft)) => format!("◈ {} ({:.1} t/s, {}ms)", pinned_label, tps, ttft),
                                (Some(tps), None) => format!("◈ {} ({:.1} t/s)", pinned_label, tps),
                                _ => format!("◈ affinity: {}", pinned_label),
                            };

                            let route_btn = ui.add(
                                egui::Button::new(
                                    RichText::new(last_speed)
                                        .color(if sess.routing.consecutive_slow_turns > 0 {
                                            Color32::from_rgb(251, 146, 60)
                                        } else {
                                            Color32::from_rgb(96, 165, 250)
                                        })
                                        .monospace()
                                        .size(11.0),
                                )
                                .fill(Color32::from_rgb(17, 21, 30))
                                .stroke(Stroke::new(1.0_f32, Color32::from_rgb(30, 37, 52)))
                                .rounding(Rounding::same(4.0)),
                            ).on_hover_text("Sticky Instance Routing: Click to clear affinity and re-route to fastest endpoint");

                            if route_btn.clicked() {
                                if let Some(s) = self.active_session_mut() {
                                    s.routing.pinned_instance_id = None;
                                    s.routing.consecutive_slow_turns = 0;
                                    s.routing.manual_override = false;
                                }
                                self.save_active_session();
                                self.process_logs.push("◈ [Router] Session affinity reset by user. Next turn will re-probe fastest instance.".to_string());
                            }
                        }

                        ui.add_space(8.0);

                        // Live status indicator
                        if self.is_generating {
                            Frame::none()
                                .fill(Color32::from_rgb(36, 28, 16))
                                .stroke(Stroke::new(1.0_f32, Color32::from_rgb(245, 158, 11)))
                                .rounding(Rounding::same(6.0))
                                .inner_margin(Margin::symmetric(8.0, 3.0))
                                .show(ui, |ui| {
                                    ui.label(
                                        RichText::new("● Working")
                                            .color(Color32::from_rgb(251, 191, 36))
                                            .size(11.0),
                                    );
                                });
                        } else {
                            Frame::none()
                                .fill(Color32::from_rgb(14, 26, 20))
                                .stroke(Stroke::new(1.0_f32, Color32::from_rgb(34, 197, 94)))
                                .rounding(Rounding::same(6.0))
                                .inner_margin(Margin::symmetric(8.0, 3.0))
                                .show(ui, |ui| {
                                    ui.label(
                                        RichText::new("● Ready")
                                            .color(Color32::from_rgb(52, 211, 153))
                                            .size(11.0),
                                    );
                                });
                        }

                        ui.add_space(10.0);

                        // Left group inside remaining available space
                        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                            // Sidebar toggle button
                            let toggle_icon = if self.show_sidebar {
                                "◧ Sidebar"
                            } else {
                                "◨ Sidebar"
                            };
                            if ui
                                .add(
                                    egui::Button::new(
                                        RichText::new(toggle_icon)
                                            .color(Color32::from_rgb(148, 163, 184))
                                            .size(11.5),
                                    )
                                    .fill(Color32::from_rgb(17, 21, 30))
                                    .stroke(Stroke::new(1.0_f32, Color32::from_rgb(30, 37, 52)))
                                    .rounding(Rounding::same(6.0)),
                                )
                                .clicked()
                            {
                                self.show_sidebar = !self.show_sidebar;
                            }

                            ui.add_space(10.0);

                            // Modern Branding
                            ui.label(
                                RichText::new("◈  SILO")
                                    .color(Color32::from_rgb(248, 250, 252))
                                    .strong()
                                    .size(13.0),
                            );

                            ui.add_space(8.0);

                            // Top menu bar (Antigravity-style navigation buttons)
                            let is_spoofed = self.active_session().map(|sess| {
                                !sess.context_config.enable_system_prompt
                                    || !sess.context_config.enable_host_env
                                    || !sess.context_config.enable_temporal_anchor
                                    || !sess.context_config.spoof_os.is_empty()
                                    || !sess.context_config.spoof_cwd.is_empty()
                                    || !sess.context_config.spoof_user_home.is_empty()
                                    || !sess.context_config.custom_system_prompt.is_empty()
                                    || !sess.context_config.enable_tools
                            }).unwrap_or(false);

                            let is_ctx_open = self.show_settings_modal && self.settings_tab == SettingsTab::Context;
                            let ctx_btn = ui.add(
                                egui::Button::new(
                                    RichText::new(if is_spoofed { "Context ●" } else { "Context" })
                                        .color(if is_ctx_open { Color32::from_rgb(52, 211, 153) } else if is_spoofed { Color32::from_rgb(251, 191, 36) } else { Color32::from_rgb(148, 163, 184) })
                                        .size(11.5),
                                )
                                .fill(if is_ctx_open { Color32::from_rgb(14, 28, 24) } else { Color32::from_rgb(16, 20, 28) })
                                .stroke(Stroke::new(1.0_f32, if is_ctx_open { Color32::from_rgb(28, 64, 52) } else { Color32::from_rgb(28, 36, 50) }))
                                .rounding(Rounding::same(5.0)),
                            );
                            if ctx_btn.clicked() {
                                toggle_ctx_settings = true;
                            }

                            ui.add_space(4.0);

                            let is_vault_locked = self.vault_manager.is_password_protected();
                            let is_vault_open = self.show_settings_modal && self.settings_tab == SettingsTab::Vault;
                            let vault_btn = ui.add(
                                egui::Button::new(
                                    RichText::new(if is_vault_locked { "Vault (Pass)" } else { "Vault" })
                                        .color(if is_vault_open { Color32::from_rgb(244, 114, 182) } else if is_vault_locked { Color32::from_rgb(74, 222, 128) } else { Color32::from_rgb(148, 163, 184) })
                                        .size(11.5),
                                )
                                .fill(if is_vault_open { Color32::from_rgb(30, 20, 28) } else { Color32::from_rgb(16, 20, 28) })
                                .stroke(Stroke::new(1.0_f32, if is_vault_open { Color32::from_rgb(70, 35, 60) } else { Color32::from_rgb(28, 36, 50) }))
                                .rounding(Rounding::same(5.0)),
                            );
                            if vault_btn.clicked() {
                                toggle_vault_settings = true;
                            }

                            ui.add_space(4.0);

                            let is_deep = self.active_session().map(|s| s.is_deep_research).unwrap_or(false);
                            let deep_btn = ui.add(
                                egui::Button::new(
                                    RichText::new(if is_deep { "Deep: ON" } else { "Deep: OFF" })
                                        .color(if is_deep { Color32::from_rgb(192, 132, 252) } else { Color32::from_rgb(148, 163, 184) })
                                        .size(11.5),
                                )
                                .fill(if is_deep { Color32::from_rgb(34, 18, 46) } else { Color32::from_rgb(16, 20, 28) })
                                .stroke(Stroke::new(1.0_f32, if is_deep { Color32::from_rgb(147, 51, 234) } else { Color32::from_rgb(28, 36, 50) }))
                                .rounding(Rounding::same(5.0)),
                            );
                            if deep_btn.clicked() {
                                toggle_deep = true;
                            }

                            ui.add_space(4.0);

                            // Persistent Manager + Subagents toggle
                            let is_pers = self.persistent_mode;
                            let pers_btn = ui.add(
                                egui::Button::new(
                                    RichText::new(if is_pers { "Persistent: ON" } else { "Persistent" })
                                        .color(if is_pers {
                                            Color32::from_rgb(56, 189, 248)
                                        } else {
                                            Color32::from_rgb(148, 163, 184)
                                        })
                                        .size(11.5),
                                )
                                .fill(if is_pers {
                                    Color32::from_rgb(16, 30, 46)
                                } else {
                                    Color32::from_rgb(16, 20, 28)
                                })
                                .stroke(Stroke::new(
                                    1.0_f32,
                                    if is_pers {
                                        Color32::from_rgb(56, 189, 248)
                                    } else {
                                        Color32::from_rgb(28, 36, 50)
                                    },
                                ))
                                .rounding(Rounding::same(5.0)),
                            )
                            .on_hover_text("Manager/Worker/Verifier persistent loop using isolated subagents");
                            if pers_btn.clicked() {
                                self.persistent_mode = !self.persistent_mode;
                                self.save_config();
                            }

                            ui.add_space(4.0);

                            // Reasoning Effort selector
                            let effort_label = match self.reasoning_effort.as_deref() {
                                Some("off") => "Effort: Off",
                                Some("low") => "Effort: Low",
                                Some("high") => "Effort: High",
                                Some("xhigh") => "Effort: XHigh",
                                _ => "Effort: Auto",
                            };
                            let prev_effort = self.reasoning_effort.clone();
                            egui::ComboBox::from_id_salt("top_bar_effort_combo")
                                .selected_text(
                                    RichText::new(effort_label)
                                        .color(Color32::from_rgb(203, 213, 225))
                                        .size(11.5),
                                )
                                .width(92.0)
                                .show_ui(ui, |ui| {
                                    ui.selectable_value(&mut self.reasoning_effort, None, "Auto (Default)");
                                    ui.selectable_value(&mut self.reasoning_effort, Some("off".to_string()), "Off");
                                    ui.selectable_value(&mut self.reasoning_effort, Some("low".to_string()), "Low");
                                    ui.selectable_value(&mut self.reasoning_effort, Some("high".to_string()), "High");
                                    ui.selectable_value(&mut self.reasoning_effort, Some("xhigh".to_string()), "XHigh");
                                });
                            if self.reasoning_effort != prev_effort {
                                self.save_config();
                            }

                            ui.add_space(4.0);

                            // Live Context Usage Tracker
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
                                    Color32::from_rgb(248, 113, 113)
                                } else if pct >= 65.0 {
                                    Color32::from_rgb(251, 191, 36)
                                } else {
                                    Color32::from_rgb(52, 211, 153)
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
                                    "Ctx: {}{}/{} ({:.0}%)",
                                    prefix,
                                    fmt_k(used_tok),
                                    fmt_k(ctx_max),
                                    pct
                                );
                                let hover = format!(
                                    "{}: {} / {} tokens ({:.1}%)\nLast completion: {} tok | TPS: {} | TTFT: {} ms\nSubagent concurrency: {} ({})\nClick to open Context settings",
                                    if is_exact { "Server-reported context" } else { "Estimated context" },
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
                                    self.subagent_concurrency,
                                    if self.subagent_concurrency <= 1 { "Sequential" } else { "Parallel + auto-fallback" }
                                );
                                let ctx_pill = ui
                                    .add(
                                        egui::Button::new(
                                            RichText::new(ctx_text).color(ctx_color).monospace().size(11.0),
                                        )
                                        .fill(Color32::from_rgb(14, 18, 26))
                                        .stroke(Stroke::new(1.0_f32, Color32::from_rgb(28, 36, 50)))
                                        .rounding(Rounding::same(5.0)),
                                    )
                                    .on_hover_text(hover);
                                if ctx_pill.clicked() {
                                    toggle_ctx_settings = true;
                                }
                            }

                            ui.add_space(8.0);
                            ui.separator();
                            ui.add_space(8.0);

                            // Active session breadcrumb
                            if let Some(sess) = self.active_session() {
                                let rem_w = ui.available_width();
                                let max_chars = ((rem_w - 60.0).max(30.0) / 7.5) as usize;
                                let title_display = if sess.title.chars().count() > max_chars {
                                    format!("{}...", sess.title.chars().take(max_chars.saturating_sub(2)).collect::<String>())
                                } else {
                                    sess.title.clone()
                                };
                                ui.label(
                                    RichText::new(format!("◈ {}", title_display))
                                        .color(Color32::from_rgb(148, 163, 184))
                                        .size(11.5),
                                );
                            }
                        });
                    });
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

                if toggle_ctx_settings {
                    if self.show_settings_modal && self.settings_tab == SettingsTab::Context {
                        self.show_settings_modal = false;
                    } else {
                        self.show_settings_modal = true;
                        self.settings_tab = SettingsTab::Context;
                    }
                }

                if toggle_vault_settings {
                    if self.show_settings_modal && self.settings_tab == SettingsTab::Vault {
                        self.show_settings_modal = false;
                    } else {
                        self.show_settings_modal = true;
                        self.settings_tab = SettingsTab::Vault;
                    }
                }
            });

        // 2. LEFT SIDEBAR (SESSION MANAGER — Obsidian Canvas clean list)
        if self.show_sidebar {
            egui::SidePanel::left("sessions_sidebar")
                .frame(
                    Frame::none()
                        .fill(Color32::from_rgb(11, 13, 18))
                        .stroke(Stroke::new(1.0_f32, Color32::from_rgb(22, 26, 36)))
                        .inner_margin(Margin::symmetric(10.0, 10.0)),
                )
                .default_width(260.0)
                .width_range(220.0..=360.0)
                .show(ctx, |ui| {
                    let side_w = ui.available_width();

                    // Pinned bottom Settings footer layout
                    ui.with_layout(egui::Layout::bottom_up(egui::Align::LEFT), |ui| {
                        // 1. Settings button pinned at bottom
                        ui.add_space(2.0);

                        let is_settings_open = self.show_settings_modal;
                        let (rect, resp) =
                            ui.allocate_exact_size(Vec2::new(side_w, 32.0), egui::Sense::click());
                        let is_hov = resp.hovered();

                        let bg_color = if is_settings_open {
                            Color32::from_rgb(20, 25, 35)
                        } else if is_hov {
                            Color32::from_rgb(16, 20, 28)
                        } else {
                            Color32::TRANSPARENT
                        };

                        let border_stroke = if is_settings_open {
                            Stroke::new(1.0_f32, Color32::from_rgb(38, 48, 68))
                        } else if is_hov {
                            Stroke::new(1.0_f32, Color32::from_rgb(26, 32, 44))
                        } else {
                            Stroke::NONE
                        };

                        let painter = ui.painter();
                        painter.rect(rect, Rounding::same(6.0), bg_color, border_stroke);

                        // Icon: ⚙
                        painter.text(
                            Pos2::new(rect.left() + 10.0, rect.center().y),
                            egui::Align2::LEFT_CENTER,
                            "⚙",
                            egui::FontId::new(13.0, egui::FontFamily::Proportional),
                            if is_settings_open {
                                Color32::from_rgb(96, 165, 250)
                            } else if is_hov {
                                Color32::from_rgb(226, 232, 240)
                            } else {
                                Color32::from_rgb(148, 163, 184)
                            },
                        );

                        // Label: Settings
                        painter.text(
                            Pos2::new(rect.left() + 30.0, rect.center().y),
                            egui::Align2::LEFT_CENTER,
                            "Settings",
                            egui::FontId::new(12.5, egui::FontFamily::Proportional),
                            if is_settings_open {
                                Color32::from_rgb(248, 250, 252)
                            } else if is_hov {
                                Color32::from_rgb(226, 232, 240)
                            } else {
                                Color32::from_rgb(148, 163, 184)
                            },
                        );

                        if resp.clicked() {
                            self.show_settings_modal = !self.show_settings_modal;
                        }

                        ui.add_space(4.0);
                        ui.separator();
                        ui.add_space(4.0);

                        // 2. Main content filling all remaining space above
                        ui.with_layout(egui::Layout::top_down(egui::Align::LEFT), |ui| {
                            // New Session button (Sleek dark button)
                            let new_btn = egui::Button::new(
                                RichText::new("＋  New Session")
                                    .color(Color32::from_rgb(241, 245, 249))
                                    .strong()
                                    .size(12.0),
                            )
                            .fill(Color32::from_rgb(18, 22, 30))
                            .stroke(Stroke::new(1.0_f32, Color32::from_rgb(34, 42, 58)))
                            .rounding(Rounding::same(7.0))
                            .min_size(Vec2::new(side_w, 32.0));

                            if ui.add(new_btn).clicked() {
                                self.new_chat();
                            }

                            ui.add_space(8.0);

                            // Search box
                            Frame::none()
                                .fill(Color32::from_rgb(14, 17, 24))
                                .stroke(Stroke::new(1.0_f32, Color32::from_rgb(24, 30, 42)))
                                .rounding(Rounding::same(6.0))
                                .inner_margin(Margin::symmetric(8.0, 5.0))
                                .show(ui, |ui| {
                                    crate::unicode_text::show_unicode_text_edit(
                                        ui,
                                        "session_filter_input",
                                        &mut self.session_filter,
                                        false,
                                        |e| {
                                            e.hint_text("Search sessions...")
                                                .desired_width(side_w)
                                                .font(egui::TextStyle::Body)
                                                .frame(false)
                                        },
                                    );
                                });

                            ui.add_space(8.0);
                            ui.separator();
                            ui.add_space(6.0);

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
                                        let card_size = Vec2::new(total_w, 32.0);
                                        let (rect, resp) =
                                            ui.allocate_exact_size(card_size, egui::Sense::click());

                                        let is_hovered = resp.hovered();

                                        let bg_color = if is_active {
                                            Color32::from_rgb(20, 25, 35)
                                        } else if is_hovered {
                                            Color32::from_rgb(16, 20, 28)
                                        } else {
                                            Color32::TRANSPARENT
                                        };

                                        let border_stroke = if is_active {
                                            Stroke::new(1.0_f32, Color32::from_rgb(38, 48, 68))
                                        } else if is_hovered {
                                            Stroke::new(1.0_f32, Color32::from_rgb(26, 32, 44))
                                        } else {
                                            Stroke::NONE
                                        };

                                        let painter = ui.painter();
                                        painter.rect(
                                            rect,
                                            Rounding::same(6.0),
                                            bg_color,
                                            border_stroke,
                                        );

                                        let icon = "◇";

                                        // Draw icon
                                        let icon_pos =
                                            Pos2::new(rect.left() + 9.0, rect.center().y - 6.0);
                                        painter.text(
                                            icon_pos,
                                            egui::Align2::LEFT_CENTER,
                                            icon,
                                            egui::FontId::new(11.0, egui::FontFamily::Proportional),
                                            if is_active {
                                                Color32::from_rgb(96, 165, 250)
                                            } else {
                                                Color32::from_rgb(100, 116, 139)
                                            },
                                        );

                                        // Title text with strict boundary
                                        let text_pos =
                                            Pos2::new(rect.left() + 26.0, rect.center().y);
                                        let text_color = if is_active {
                                            Color32::from_rgb(248, 250, 252)
                                        } else if is_hovered {
                                            Color32::from_rgb(226, 232, 240)
                                        } else {
                                            Color32::from_rgb(148, 163, 184)
                                        };

                                        let max_title_chars =
                                            ((total_w - 56.0) / 7.2).max(10.0) as usize;
                                        let title_text =
                                            if sess.title.chars().count() > max_title_chars {
                                                format!(
                                                    "{}...",
                                                    sess.title
                                                        .chars()
                                                        .take(max_title_chars.saturating_sub(2))
                                                        .collect::<String>()
                                                )
                                            } else {
                                                sess.title.clone()
                                            };

                                        painter.text(
                                            text_pos,
                                            egui::Align2::LEFT_CENTER,
                                            title_text,
                                            egui::FontId::new(12.0, egui::FontFamily::Proportional),
                                            text_color,
                                        );

                                        // Delete button: fixed 18px from right edge
                                        let del_rect = Rect::from_center_size(
                                            Pos2::new(rect.right() - 15.0, rect.center().y),
                                            Vec2::new(18.0, 18.0),
                                        );
                                        let del_resp = ui.interact(
                                            del_rect,
                                            ui.id().with(&sess.id).with("del"),
                                            egui::Sense::click(),
                                        );
                                        if del_resp.hovered() {
                                            painter.rect_filled(
                                                del_rect,
                                                Rounding::same(4.0),
                                                Color32::from_rgb(45, 20, 25),
                                            );
                                            painter.text(
                                                del_rect.center(),
                                                egui::Align2::CENTER_CENTER,
                                                "×",
                                                egui::FontId::new(
                                                    10.0,
                                                    egui::FontFamily::Proportional,
                                                ),
                                                Color32::from_rgb(248, 113, 113),
                                            );
                                        } else if is_hovered {
                                            painter.text(
                                                del_rect.center(),
                                                egui::Align2::CENTER_CENTER,
                                                "×",
                                                egui::FontId::new(
                                                    10.0,
                                                    egui::FontFamily::Proportional,
                                                ),
                                                Color32::from_rgb(148, 163, 184),
                                            );
                                        }

                                        if del_resp.clicked() {
                                            to_delete = Some(sess.id.clone());
                                        } else if resp.clicked() {
                                            to_switch = Some(sess.id.clone());
                                        }

                                        ui.add_space(3.0);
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

        // 3. BOTTOM FLOATING INPUT CONTAINER (Centered, Obsidian Canvas dock)
        egui::TopBottomPanel::bottom("bottom_input_v3")
            .resizable(false)
            .max_height(185.0)
            .frame(
                Frame::none()
                    .fill(Color32::from_rgb(10, 12, 17))
                    .inner_margin(Margin::symmetric(16.0, 6.0)),
            )
            .show(ctx, |ui| {
                let max_dock_w = 840.0;
                let avail_w = ui.available_width();
                let pad_x = ((avail_w - max_dock_w) / 2.0).max(4.0);

                ui.horizontal(|ui| {
                    ui.add_space(pad_x);
                    ui.vertical(|ui| {
                        ui.set_max_width(max_dock_w.min(avail_w - 8.0));
                        Frame::none()
                            .fill(Color32::from_rgb(14, 18, 25))
                            .stroke(Stroke::new(1.0_f32, Color32::from_rgb(26, 33, 46)))
                            .rounding(Rounding::same(12.0))
                            .shadow(egui::epaint::Shadow {
                                offset: egui::vec2(0.0, 2.5),
                                blur: 10.0,
                                spread: 0.0,
                                color: Color32::from_black_alpha(45),
                            })
                            .inner_margin(Margin::symmetric(14.0, 8.0))
                            .show(ui, |ui| {
                                // Header row: Status & Stop generation
                                ui.horizontal(|ui| {
                                    if self.is_generating {
                                        if ui.add(
                                            egui::Button::new(RichText::new("Stop").color(Color32::from_rgb(255, 100, 100)).strong().size(11.0))
                                                .fill(Color32::from_rgb(45, 20, 25))
                                                .stroke(Stroke::new(1.0_f32, Color32::from_rgb(220, 38, 38)))
                                                .rounding(Rounding::same(4.0)),
                                        ).clicked() {
                                            self.cancel_current_generation();
                                        }
                                        ui.add_space(6.0);
                                    }

                                    ui.label(RichText::new(&self.status_message).color(Color32::from_rgb(148, 163, 184)).size(11.0));
                                });

                                ui.add_space(2.0);

                                if !self.staged_images.is_empty() {
                                    let mut remove_idx = None;
                                    ui.horizontal_wrapped(|ui| {
                                        for (idx, att) in self.staged_images.iter().enumerate() {
                                            Frame::none()
                                                .fill(Color32::from_rgb(14, 18, 28))
                                                .stroke(Stroke::new(1.0_f32, Color32::from_rgb(59, 130, 246)))
                                                .rounding(Rounding::same(6.0))
                                                .inner_margin(Margin::same(4.0))
                                                .show(ui, |ui| {
                                                    ui.horizontal(|ui| {
                                                        if let Some(bytes) = att.raw_bytes() {
                                                            ui.add(
                                                                egui::Image::from_bytes(format!("bytes://staged_{}.png", att.id), bytes)
                                                                    .max_height(40.0)
                                                                    .max_width(60.0)
                                                                    .rounding(Rounding::same(4.0))
                                                            );
                                                        }
                                                        ui.vertical(|ui| {
                                                            ui.label(RichText::new(format!("{}x{}", att.width, att.height))
                                                                .size(10.0)
                                                                .strong()
                                                                .color(Color32::from_rgb(226, 232, 240)));
                                                            ui.label(RichText::new(format!("{} KB", att.byte_size / 1024))
                                                                .size(9.0)
                                                                .color(Color32::from_rgb(148, 163, 184)));
                                                        });
                                                        if ui.button(RichText::new("×").color(Color32::from_rgb(239, 68, 68)).strong().size(11.0)).on_hover_text("Remove image").clicked() {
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
                                    ui.add_space(2.0);
                                }

                                // Scrollable multiline TextEdit capped at ~100px with smooth vertical scroll
                                let input_response = egui::ScrollArea::vertical()
                                    .id_salt("bottom_input_text_scroll")
                                    .max_height(100.0)
                                    .auto_shrink([false, true])
                                    .show(ui, |ui| {
                                        crate::unicode_text::show_unicode_text_edit(
                                            ui,
                                            "main_chat_input",
                                            &mut self.input_text,
                                            true,
                                            |e| {
                                                e.hint_text("Ask anything, or run /deep, /calc, /run, /skill... (Ctrl+Enter to send)")
                                                    .desired_rows(2)
                                                    .desired_width(f32::INFINITY)
                                                    .font(egui::TextStyle::Body)
                                                    .frame(false)
                                            },
                                        )
                                    })
                                    .inner;

                                // Check Ctrl+V specifically when text edit has focus or globally
                                if input_response.has_focus() && ui.input(|i| i.modifiers.ctrl && i.key_pressed(egui::Key::V)) {
                                    if let Ok(att) = ChatImageAttachment::from_clipboard() {
                                        let dims = format!("{}x{}", att.width, att.height);
                                        let kb = att.byte_size / 1024;
                                        self.status_message = format!("Attached clipboard image ({} px, {} KB)", dims, kb);
                                        self.staged_images.push(att);
                                    }
                                }

                                if input_response.has_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter) && i.modifiers.ctrl) {
                                    self.send_message();
                                }

                                ui.add_space(4.0);

                                // Footer row: Minimalist Action Pills + Send Button (Linear dark stealth)
                                ui.horizontal(|ui| {
                                    // Unified dark command pills
                                    let pill = |ui: &mut egui::Ui, text: &str| -> egui::Response {
                                        ui.add(
                                            egui::Button::new(RichText::new(text).color(Color32::from_rgb(148, 163, 184)).size(11.0))
                                                .fill(Color32::from_rgb(18, 22, 30))
                                                .stroke(Stroke::new(1.0_f32, Color32::from_rgb(30, 36, 48)))
                                                .rounding(Rounding::same(5.0)),
                                        )
                                    };

                                    if pill(ui, "/deep").clicked() {
                                        self.input_text = "/deep ".to_string();
                                    }
                                    if pill(ui, "/skill").on_hover_text("Execute installed agent skill script").clicked() {
                                        self.input_text = "/skill ".to_string();
                                    }
                                    if pill(ui, "/calc").clicked() {
                                        self.input_text = "/calc ".to_string();
                                    }
                                    if pill(ui, "/run").clicked() {
                                        self.input_text = "/run ".to_string();
                                    }
                                    if pill(ui, "Paste Image").on_hover_text("Paste image from clipboard (Ctrl+V) or drag & drop files").clicked() {
                                        self.paste_image_from_clipboard();
                                    }
                                    if pill(ui, "Clear").clicked() {
                                        if let Some(sess) = self.active_session_mut() {
                                            sess.messages.clear();
                                        }
                                        self.save_active_session();
                                    }

                                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                        let can_send = (!self.input_text.trim().is_empty() || !self.staged_images.is_empty()) && !self.is_generating;
                                        let send_btn = egui::Button::new(
                                            RichText::new("Send  ↵")
                                                .color(if can_send { Color32::WHITE } else { Color32::from_rgb(100, 116, 139) })
                                                .strong()
                                                .size(12.5),
                                        )
                                        .fill(if can_send { Color32::from_rgb(30, 41, 59) } else { Color32::from_rgb(18, 22, 30) })
                                        .stroke(Stroke::new(1.0_f32, if can_send { Color32::from_rgb(71, 85, 105) } else { Color32::from_rgb(30, 38, 50) }))
                                        .rounding(Rounding::same(7.0))
                                        .min_size(Vec2::new(84.0, 26.0));

                                        if ui.add(send_btn).clicked() {
                                            self.send_message();
                                        }
                                    });
                                });
                            });
                    });
                    ui.add_space(pad_x);
                });
            });

        // 4. RIGHT PROCESS & TERMINAL PANEL
        if self.show_process_panel {
            egui::SidePanel::right("process_panel")
                .frame(
                    Frame::none()
                        .fill(Color32::from_rgb(10, 12, 18))
                        .stroke(Stroke::new(1.0_f32, Color32::from_rgb(24, 30, 44)))
                        .inner_margin(Margin::symmetric(12.0, 10.0)),
                )
                .default_width(380.0)
                .width_range(300.0..=600.0)
                .show(ctx, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("◈  Logs & Runtime").color(Color32::from_rgb(96, 165, 250)).strong().size(12.5));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.button(RichText::new("×").color(Color32::GRAY)).clicked() {
                                self.show_process_panel = false;
                            }
                            if ui.button(RichText::new("Clear").size(11.0)).clicked() {
                                self.process_logs.clear();
                            }
                            if let Some(payload) = &self.last_request_payload {
                                if ui.button(RichText::new("Copy JSON").size(11.0)).on_hover_text("Copy last request payload sent to LM Studio").clicked() {
                                    ui.output_mut(|o| o.copied_text = payload.clone());
                                    self.status_message = "Copied last request JSON payload to clipboard!".to_string();
                                }
                            }
                        });
                    });
                    ui.separator();
                    ui.add_space(4.0);

                    egui::ScrollArea::vertical().stick_to_bottom(true).show(ui, |ui| {
                        if self.process_logs.is_empty() {
                            ui.label(RichText::new("No subprocess logs yet.\nExecute /run, /calc, or /deep to see live stderr/stdout.")
                                .color(Color32::from_rgb(100, 116, 139))
                                .italics()
                                .size(12.0));
                        } else {
                            for log in &self.process_logs {
                                Frame::none()
                                    .fill(Color32::from_rgb(14, 17, 24))
                                    .stroke(Stroke::new(1.0_f32, Color32::from_rgb(26, 32, 46)))
                                    .rounding(Rounding::same(6.0))
                                    .inner_margin(Margin::same(8.0))
                                    .show(ui, |ui| {
                                        ui.label(RichText::new(log).monospace().color(Color32::from_rgb(167, 243, 208)).size(11.5));
                                    });
                                ui.add_space(6.0);
                            }
                        }
                    });
                });
        }

        // 5. MAIN CENTRAL CHAT AREA
        egui::CentralPanel::default()
            .frame(Frame::none().fill(Color32::from_rgb(13, 15, 20)).inner_margin(Margin::symmetric(24.0, 12.0)))
            .show(ctx, |ui| {
                let has_messages = self.active_session().map(|s| !s.messages.is_empty()).unwrap_or(false);

                if !has_messages && !self.is_generating {
                    // Empty state: render modern welcome hero with action cards in scrollable view
                    egui::ScrollArea::vertical()
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            if let Some(action) = render_welcome_hero(ui, &self.selected_model, &self.server_url) {
                                self.input_text = action;
                            }
                        });
                } else {
                    let mut manual_tool_action = None;
                    let mut pending_rollback = None;
                    let mut next_confirm_rollback = self.confirm_rollback.clone();

                    egui::ScrollArea::vertical()
                        .auto_shrink([false, false])
                        .stick_to_bottom(true)
                        .show(ui, |ui| {
                            let max_content_w = 840.0;
                            let avail_w = ui.available_width();
                            let side_pad = ((avail_w - max_content_w) / 2.0).max(4.0);

                            ui.horizontal(|ui| {
                                ui.add_space(side_pad);
                                ui.vertical(|ui| {
                                    ui.set_max_width(max_content_w.min(avail_w - 8.0));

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
                                                                step_kind: TurnStepKind::Thinking(th_trim),
                                                            });
                                                        }
                                                    }
                                                    for tc in &m.tool_calls {
                                                        process_steps.push(TurnStep {
                                                            step_kind: TurnStepKind::ToolCall(tc),
                                                        });
                                                    }
                                                    let clean = strip_tool_tags(&m.content);
                                                    let trimmed = clean.trim();
                                                    if !trimmed.is_empty() && !trimmed.starts_with("Running `") {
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
                                                ui.horizontal(|ui| {
                                                    ui.with_layout(egui::Layout::right_to_left(egui::Align::TOP), |ui| {
                                                        Frame::none()
                                                            .fill(Color32::from_rgb(18, 24, 35))
                                                                    .stroke(Stroke::new(1.0_f32, Color32::from_rgb(32, 44, 66)))
                                                                    .rounding(Rounding::same(10.0))
                                                                    .inner_margin(Margin::same(12.0))
                                                                    .show(ui, |ui| {
                                                                ui.vertical(|ui| {
                                                                    ui.horizontal(|ui| {
                                                                        ui.label(RichText::new("◈ You").color(Color32::from_rgb(147, 197, 253)).strong().size(12.0));
                                                                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                                                            let is_confirm_edit = self.confirm_rollback.as_deref() == Some(&format!("edit_{}", msg.id));
                                                                            let edit_text = if is_confirm_edit { "Confirm Edit?" } else { "Edit" };
                                                                            let edit_btn = ui.add(
                                                                                egui::Button::new(RichText::new(edit_text).color(if is_confirm_edit { Color32::from_rgb(252, 165, 165) } else { Color32::from_rgb(148, 163, 184) }).size(11.0))
                                                                                    .fill(if is_confirm_edit { Color32::from_rgb(50, 20, 25) } else { Color32::from_rgb(20, 28, 42) })
                                                                                    .stroke(Stroke::new(1.0_f32, if is_confirm_edit { Color32::from_rgb(239, 68, 68) } else { Color32::from_rgb(38, 52, 78) }))
                                                                                    .rounding(Rounding::same(4.0)),
                                                                            );
                                                                            if edit_btn.clicked() {
                                                                                if is_confirm_edit || *idx + 1 >= total_messages {
                                                                                    next_confirm_rollback = None;
                                                                                    pending_rollback = Some(RollbackTarget::EditUser(msg.id.clone()));
                                                                                } else {
                                                                                    next_confirm_rollback = Some(format!("edit_{}", msg.id));
                                                                                }
                                                                            }

                                                                            ui.add_space(4.0);

                                                                            let is_confirm_retry = self.confirm_rollback.as_deref() == Some(&format!("retry_{}", msg.id));
                                                                            let retry_text = if is_confirm_retry { "Confirm Retry?" } else { "Retry" };
                                                                            let retry_btn = ui.add(
                                                                                egui::Button::new(RichText::new(retry_text).color(if is_confirm_retry { Color32::from_rgb(252, 165, 165) } else { Color32::from_rgb(148, 163, 184) }).size(11.0))
                                                                                    .fill(if is_confirm_retry { Color32::from_rgb(50, 20, 25) } else { Color32::from_rgb(20, 28, 42) })
                                                                                    .stroke(Stroke::new(1.0_f32, if is_confirm_retry { Color32::from_rgb(239, 68, 68) } else { Color32::from_rgb(38, 52, 78) }))
                                                                                    .rounding(Rounding::same(4.0)),
                                                                            );
                                                                            if retry_btn.clicked() {
                                                                                if is_confirm_retry || *idx + 1 >= total_messages {
                                                                                    next_confirm_rollback = None;
                                                                                    pending_rollback = Some(RollbackTarget::RetryUser(msg.id.clone()));
                                                                                } else {
                                                                                    next_confirm_rollback = Some(format!("retry_{}", msg.id));
                                                                                }
                                                                            }
                                                                        });
                                                                    });
                                                                    ui.add_space(4.0);
                                                                    if !msg.images.is_empty() {
                                                                        ui.horizontal_wrapped(|ui| {
                                                                            for (img_i, att) in msg.images.iter().enumerate() {
                                                                                if let Some(bytes) = att.raw_bytes() {
                                                                                    Frame::none()
                                                                                        .fill(Color32::from_rgb(12, 16, 24))
                                                                                        .stroke(Stroke::new(1.0_f32, Color32::from_rgb(45, 60, 90)))
                                                                                        .rounding(Rounding::same(8.0))
                                                                                        .inner_margin(Margin::same(4.0))
                                                                                        .show(ui, |ui| {
                                                                                            ui.add(
                                                                                                egui::Image::from_bytes(format!("bytes://user_msg_{}_{}.png", msg.id, img_i), bytes)
                                                                                                    .max_width(520.0)
                                                                                                    .max_height(400.0)
                                                                                                    .rounding(Rounding::same(6.0))
                                                                                            );
                                                                                        });
                                                                                    ui.add_space(6.0);
                                                                                }
                                                                            }
                                                                        });
                                                                        ui.add_space(6.0);
                                                                    }
                                                                    ui.push_id(("user_body", &msg.id), |ui| {
                                                                        if let Some((icon, title, directive_body, user_prompt)) = split_user_directive(&msg.content) {
                                                                            // Collapsed by default directive spoiler
                                                                            egui::CollapsingHeader::new(
                                                                                RichText::new(format!("{} {} (Injected Directive)", icon, title))
                                                                                    .color(Color32::from_rgb(148, 163, 184))
                                                                                    .size(11.5),
                                                                            )
                                                                            .default_open(false)
                                                                            .show(ui, |ui| {
                                                                                Frame::none()
                                                                                    .fill(Color32::from_rgb(11, 14, 20))
                                                                                    .stroke(Stroke::new(1.0_f32, Color32::from_rgb(26, 33, 46)))
                                                                                    .rounding(Rounding::same(6.0))
                                                                                    .inner_margin(Margin::same(8.0))
                                                                                    .show(ui, |ui| {
                                                                                        render_message_content(ui, directive_body);
                                                                                    });
                                                                            });

                                                                            ui.add_space(6.0);

                                                                            // Actual user prompt
                                                                            render_message_content(ui, user_prompt);
                                                                        } else {
                                                                            render_message_content(ui, &msg.content);
                                                                        }
                                                                    });
                                                                });
                                                            });
                                                    });
                                                });
                                                ui.add_space(10.0);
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
                                                let bubble_w = (ui.available_width() - 4.0).max(100.0);
                                                Frame::none()
                                                    .fill(Color32::from_rgb(17, 21, 30))
                                                    .stroke(Stroke::new(1.0_f32, Color32::from_rgb(30, 38, 54)))
                                                    .rounding(Rounding::same(8.0))
                                                    .shadow(egui::epaint::Shadow {
                                                        offset: egui::vec2(0.0, 1.5),
                                                        blur: 8.0,
                                                        spread: 0.0,
                                                        color: Color32::from_black_alpha(35),
                                                    })
                                                    .inner_margin(Margin::same(14.0))
                                                    .show(ui, |ui| {
                                                        ui.set_max_width(bubble_w - 28.0);
                                                        ui.horizontal(|ui| {
                                                            ui.label(RichText::new("◈  Assistant").color(Color32::from_rgb(56, 189, 248)).strong().size(12.5));
                                                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                                                let copy_btn = ui.add(
                                                                    egui::Button::new(RichText::new("Copy").color(Color32::from_rgb(148, 163, 184)).size(11.0))
                                                                        .fill(Color32::from_rgb(26, 32, 46))
                                                                        .stroke(Stroke::new(1.0_f32, Color32::from_rgb(38, 48, 68)))
                                                                        .rounding(Rounding::same(5.0)),
                                                                );
                                                                if copy_btn.clicked() {
                                                                    ui.output_mut(|o| o.copied_text = content.clone());
                                                                }

                                                                ui.add_space(4.0);

                                                                let is_confirm_regen = self.confirm_rollback.as_deref() == Some(&format!("regen_{}", first_msg_id));
                                                                let regen_text = if is_confirm_regen { "Confirm?" } else { "Regenerate" };
                                                                let regen_btn = ui.add(
                                                                    egui::Button::new(RichText::new(regen_text).color(if is_confirm_regen { Color32::from_rgb(252, 165, 165) } else { Color32::from_rgb(148, 163, 184) }).size(11.0))
                                                                        .fill(if is_confirm_regen { Color32::from_rgb(50, 20, 25) } else { Color32::from_rgb(26, 32, 46) })
                                                                        .stroke(Stroke::new(1.0_f32, if is_confirm_regen { Color32::from_rgb(239, 68, 68) } else { Color32::from_rgb(38, 48, 68) }))
                                                                        .rounding(Rounding::same(5.0)),
                                                                );
                                                                if regen_btn.clicked() {
                                                                    if is_confirm_regen || *is_last_in_session {
                                                                        next_confirm_rollback = None;
                                                                        pending_rollback = Some(RollbackTarget::RegenerateAssistant(first_msg_id.clone()));
                                                                    } else {
                                                                        next_confirm_rollback = Some(format!("regen_{}", first_msg_id));
                                                                    }
                                                                }

                                                                if !*is_last_in_session {
                                                                    ui.add_space(4.0);
                                                                    let is_confirm_rewind = self.confirm_rollback.as_deref() == Some(&format!("rewind_{}", last_msg_id));
                                                                    let rewind_text = if is_confirm_rewind { "Confirm?" } else { "Rewind" };
                                                                    let rewind_btn = ui.add(
                                                                        egui::Button::new(RichText::new(rewind_text).color(if is_confirm_rewind { Color32::from_rgb(252, 165, 165) } else { Color32::from_rgb(148, 163, 184) }).size(11.0))
                                                                            .fill(if is_confirm_rewind { Color32::from_rgb(50, 20, 25) } else { Color32::from_rgb(26, 32, 46) })
                                                                            .stroke(Stroke::new(1.0_f32, if is_confirm_rewind { Color32::from_rgb(239, 68, 68) } else { Color32::from_rgb(38, 48, 68) }))
                                                                            .rounding(Rounding::same(5.0)),
                                                                    );
                                                                    if rewind_btn.clicked() {
                                                                        if is_confirm_rewind {
                                                                            next_confirm_rollback = None;
                                                                            pending_rollback = Some(RollbackTarget::RewindAssistant(last_msg_id.clone()));
                                                                        } else {
                                                                            next_confirm_rollback = Some(format!("rewind_{}", last_msg_id));
                                                                        }
                                                                    }
                                                                }
                                                            });
                                                        });
                                                        ui.add_space(6.0);

                                                        // Unified Process Accordion (Antigravity-style)
                                                        if !process_steps.is_empty() {
                                                            let step_count = process_steps.len();
                                                            let running_tools: Vec<String> = process_steps
                                                                .iter()
                                                                .filter_map(|s| match s.step_kind {
                                                                    TurnStepKind::ToolCall(tc)
                                                                        if tc.status == ToolStatus::Running =>
                                                                    {
                                                                        let (action, detail) = summarize_tool_call(tc);
                                                                        Some(format!("{} {}", action, detail))
                                                                    }
                                                                    _ => None,
                                                                })
                                                                .collect();

                                                            let (hdr_title, hdr_color) = if running_tools.len() > 1 {
                                                                (
                                                                    format!(
                                                                        "◈ Running {} tools in parallel (step {})...",
                                                                        running_tools.len(),
                                                                        step_count
                                                                    ),
                                                                    Color32::from_rgb(245, 158, 11),
                                                                )
                                                            } else if let Some(current) = running_tools.first() {
                                                                (
                                                                    format!("◈ Running: {} (step {})...", current, step_count),
                                                                    Color32::from_rgb(245, 158, 11),
                                                                )
                                                            } else if *is_last_in_session && self.is_generating {
                                                                (format!("◈ Working ({} steps)...", step_count), Color32::from_rgb(56, 189, 248))
                                                            } else {
                                                                (format!("◈ Process ({} steps)", step_count), Color32::from_rgb(148, 163, 184))
                                                            };

                                                            ui.push_id(("process_hdr", first_msg_id), |ui| {
                                                                egui::CollapsingHeader::new(
                                                                    RichText::new(&hdr_title)
                                                                        .color(hdr_color)
                                                                        .size(12.0)
                                                                )
                                                                .id_salt(("process_accordion", first_msg_id))
                                                                .default_open(false)
                                                                .show(ui, |ui| {
                                                                    Frame::none()
                                                                        .fill(Color32::from_rgb(12, 15, 22))
                                                                        .stroke(Stroke::new(1.0_f32, Color32::from_rgb(28, 36, 50)))
                                                                        .rounding(Rounding::same(6.0))
                                                                        .inner_margin(Margin::same(8.0))
                                                                        .show(ui, |ui| {
                                                                            for (step_i, step) in process_steps.iter().enumerate() {
                                                                                match step.step_kind {
                                                                                    TurnStepKind::Thinking(th) => {
                                                                                        let words = th.split_whitespace().count();
                                                                                        let th_title = format!("› Thought ({} words)", words);
                                                                                        ui.push_id(("step_th", first_msg_id, step_i), |ui| {
                                                                                            egui::CollapsingHeader::new(
                                                                                                RichText::new(&th_title)
                                                                                                    .color(Color32::from_rgb(148, 163, 184))
                                                                                                    .size(11.5)
                                                                                            )
                                                                                            .id_salt(("step_th_salt", first_msg_id, step_i))
                                                                                            .default_open(false)
                                                                                            .show(ui, |ui| {
                                                                                                Frame::none()
                                                                                                    .fill(Color32::from_rgb(8, 10, 15))
                                                                                                    .stroke(Stroke::new(1.0_f32, Color32::from_rgb(22, 28, 40)))
                                                                                                    .rounding(Rounding::same(4.0))
                                                                                                    .inner_margin(Margin::same(6.0))
                                                                                                    .show(ui, |ui| {
                                                                                                        ui.label(RichText::new(th).color(Color32::from_rgb(148, 163, 184)).monospace().size(11.0));
                                                                                                    });
                                                                                            });
                                                                                        });
                                                                                        ui.add_space(2.0);
                                                                                    }
                                                                                    TurnStepKind::ToolCall(tc) => {
                                                                                        let (action, detail) = summarize_tool_call(tc);
                                                                                        let (status_label, status_color) = match tc.status {
                                                                                            ToolStatus::Pending => ("[Queued]", Color32::from_rgb(148, 163, 184)),
                                                                                            ToolStatus::Running => ("[Running...]", Color32::from_rgb(245, 158, 11)),
                                                                                            ToolStatus::Success => ("[OK]", Color32::from_rgb(52, 211, 153)),
                                                                                            ToolStatus::Failed => ("[Failed]", Color32::from_rgb(239, 68, 68)),
                                                                                            ToolStatus::Cancelled => ("[Cancelled]", Color32::GRAY),
                                                                                        };

                                                                                        let step_title = format!("› {} {} {}", action, detail, status_label);
                                                                                        ui.push_id(("step_tc", &tc.id, step_i), |ui| {
                                                                                            egui::CollapsingHeader::new(
                                                                                                RichText::new(&step_title)
                                                                                                    .color(status_color)
                                                                                                    .monospace()
                                                                                                    .size(11.5)
                                                                                            )
                                                                                            .id_salt(("step_tc_salt", &tc.id, step_i))
                                                                                            .default_open(false)
                                                                                            .show(ui, |ui| {
                                                                                                Frame::none()
                                                                                                    .fill(Color32::from_rgb(8, 10, 15))
                                                                                                    .stroke(Stroke::new(1.0_f32, Color32::from_rgb(22, 28, 40)))
                                                                                                    .rounding(Rounding::same(4.0))
                                                                                                    .inner_margin(Margin::same(8.0))
                                                                                                    .show(ui, |ui| {
                                                                                                        let lang = if tc.name == "execute_python" {
                                                                                                            "python"
                                                                                                        } else if tc.name == "run_command" {
                                                                                                            "powershell"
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
                                                                                                            ui.add_space(4.0);
                                                                                                            ui.label(RichText::new("Execution Output:").color(Color32::from_rgb(148, 163, 184)).size(11.0));
                                                                                                            render_message_content(ui, &format!("```text\n{}\n```", out));
                                                                                                        }
                                                                                                    });
                                                                                            });
                                                                                        });
                                                                                        ui.add_space(2.0);
                                                                                    }
                                                                                }
                                                                            }
                                                                        });
                                                                });
                                                            });
                                                            ui.add_space(8.0);
                                                        }

                                                        let clean_content = strip_tool_tags(content);
                                                        if !clean_content.trim().is_empty() {
                                                            ui.push_id(("assistant_content_body", first_msg_id), |ui| {
                                                                if let Some(act) = render_message_content(ui, &clean_content) {
                                                                    manual_tool_action = Some(act);
                                                                }
                                                            });
                                                        } else if process_steps.is_empty() {
                                                            ui.label(RichText::new("(Empty response)").color(Color32::GRAY).italics());
                                                        }
                                                    });
                                                ui.add_space(10.0);
                                            });
                                        }
                                    }
                                }
                            }

                            // Live generation stream container
                            if self.is_generating {
                                ui.push_id("live_gen_container", |ui| {
                                    let bubble_w = (ui.available_width() - 4.0).max(100.0);
                                    Frame::none()
                                        .fill(Color32::from_rgb(17, 21, 30))
                                        .stroke(Stroke::new(1.0_f32, Color32::from_rgb(59, 130, 246)))
                                        .rounding(Rounding::same(8.0))
                                        .shadow(egui::epaint::Shadow {
                        offset: egui::vec2(0.0, 1.5),
                        blur: 8.0,
                        spread: 0.0,
                        color: Color32::from_black_alpha(40),
                    })
                                        .inner_margin(Margin::same(14.0))
                                        .show(ui, |ui| {
                                            ui.set_max_width(bubble_w - 28.0);
                                            ui.horizontal(|ui| {
                                                ui.spinner();
                                                ui.label(RichText::new("◈  Assistant (Generating...)").color(Color32::from_rgb(56, 189, 248)).strong().size(12.5));
                                            });
                                            ui.add_space(6.0);

                                            if !self.live_thinking.is_empty() {
                                                let words = self.live_thinking.split_whitespace().count();
                                                egui::CollapsingHeader::new(RichText::new(format!("› Thinking live ({} words)...", words)).color(Color32::from_rgb(245, 158, 11)).size(12.0))
                                                    .id_salt("live_think_hdr")
                                                    .default_open(false)
                                                    .show(ui, |ui| {
                                                        Frame::none()
                                                            .fill(Color32::from_rgb(14, 17, 24))
                                                            .stroke(Stroke::new(1.0_f32, Color32::from_rgb(26, 32, 46)))
                                                            .rounding(Rounding::same(6.0))
                                                            .inner_margin(Margin::same(8.0))
                                                            .show(ui, |ui| {
                                                                ui.label(RichText::new(&self.live_thinking).color(Color32::from_rgb(148, 163, 184)).monospace().size(11.5));
                                                            });
                                                    });
                                                ui.add_space(6.0);
                                            }

                                            if !self.live_tool_draft.is_empty() {
                                                Frame::none()
                                                    .fill(Color32::from_rgb(24, 20, 14))
                                                    .stroke(Stroke::new(1.0_f32, Color32::from_rgb(245, 158, 11)))
                                                    .rounding(Rounding::same(6.0))
                                                    .inner_margin(Margin::same(8.0))
                                                    .show(ui, |ui| {
                                                        ui.label(RichText::new("Drafting Tool Call...").color(Color32::from_rgb(251, 191, 36)).strong().size(12.0));
                                                        ui.push_id("live_tool_draft_body", |ui| {
                                                            render_message_content(ui, &format!("```python\n{}\n```", &self.live_tool_draft));
                                                        });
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
                                        });
                                    ui.add_space(10.0);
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
                }
            });

        // 6. UNIFIED SETTINGS MODAL (Master-detail dialog)
        if self.show_settings_modal
            || self.show_server_modal
            || self.show_context_settings
            || self.show_vault_modal
        {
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
                (screen.center().x - 380.0).max(20.0),
                (screen.center().y - 280.0).max(20.0),
            );

            egui::Window::new("Settings")
                .id(egui::Id::new("silo_unified_settings_window"))
                .open(&mut open)
                .collapsible(false)
                .resizable(true)
                .default_pos(initial_pos)
                .default_size(Vec2::new(760.0, 560.0))
                .min_width(640.0)
                .min_height(480.0)
                .show(ctx, |ui| {
                    let avail_h = ui.available_height().max(460.0);
                    ui.horizontal(|ui| {
                        // Left sidebar: Tabs navigation
                        ui.vertical(|ui| {
                            ui.set_width(175.0);
                            ui.set_min_height(avail_h);
                            ui.add_space(4.0);

                            // Server tab button
                            let is_srv = self.settings_tab == SettingsTab::Server;
                            let srv_btn = egui::Button::new(
                                RichText::new("🌐  Inference Server")
                                    .color(if is_srv { Color32::from_rgb(56, 189, 248) } else { Color32::from_rgb(148, 163, 184) })
                                    .strong()
                                    .size(12.5),
                            )
                            .fill(if is_srv { Color32::from_rgb(18, 26, 38) } else { Color32::TRANSPARENT })
                            .stroke(if is_srv { Stroke::new(1.0_f32, Color32::from_rgb(38, 54, 80)) } else { Stroke::NONE })
                            .rounding(Rounding::same(6.0))
                            .min_size(Vec2::new(170.0, 32.0));

                            if ui.add(srv_btn).clicked() {
                                self.settings_tab = SettingsTab::Server;
                            }

                            ui.add_space(4.0);

                            // Context tab button
                            let is_ctx_tab = self.settings_tab == SettingsTab::Context;
                            let ctx_tab_btn = egui::Button::new(
                                RichText::new("🛡  Context & Privacy")
                                    .color(if is_ctx_tab { Color32::from_rgb(52, 211, 153) } else { Color32::from_rgb(148, 163, 184) })
                                    .strong()
                                    .size(12.5),
                            )
                            .fill(if is_ctx_tab { Color32::from_rgb(14, 28, 24) } else { Color32::TRANSPARENT })
                            .stroke(if is_ctx_tab { Stroke::new(1.0_f32, Color32::from_rgb(28, 64, 52)) } else { Stroke::NONE })
                            .rounding(Rounding::same(6.0))
                            .min_size(Vec2::new(170.0, 32.0));

                            if ui.add(ctx_tab_btn).clicked() {
                                self.settings_tab = SettingsTab::Context;
                            }

                            ui.add_space(4.0);

                            // Vault tab button
                            let is_vlt = self.settings_tab == SettingsTab::Vault;
                            let vlt_btn = egui::Button::new(
                                RichText::new("🔒  Security Vault")
                                    .color(if is_vlt { Color32::from_rgb(244, 114, 182) } else { Color32::from_rgb(148, 163, 184) })
                                    .strong()
                                    .size(12.5),
                            )
                            .fill(if is_vlt { Color32::from_rgb(30, 20, 28) } else { Color32::TRANSPARENT })
                            .stroke(if is_vlt { Stroke::new(1.0_f32, Color32::from_rgb(70, 35, 60)) } else { Stroke::NONE })
                            .rounding(Rounding::same(6.0))
                            .min_size(Vec2::new(170.0, 32.0));

                            if ui.add(vlt_btn).clicked() {
                                self.settings_tab = SettingsTab::Vault;
                            }

                            ui.add_space((ui.available_height() - 40.0).max(0.0));
                            ui.label(
                                RichText::new("Silo AI Workbench\nNative Rust / egui")
                                    .color(Color32::from_rgb(71, 85, 105))
                                    .size(10.5),
                            );
                        });

                        ui.separator();
                        ui.add_space(8.0);

                        // Right panel: Content for the selected tab (Vertical layout)
                        ui.vertical(|ui| {
                            ui.set_min_height(avail_h);
                            egui::ScrollArea::vertical()
                                .auto_shrink([false, false])
                                .show(ui, |ui| {
                                match self.settings_tab {
                                    SettingsTab::Server => {
                                        ui.label(RichText::new("OPENAI-COMPATIBLE INFERENCE ENDPOINT").color(Color32::from_rgb(56, 189, 248)).strong().size(11.5));
                                        ui.add_space(4.0);
                                        ui.label(RichText::new("Connect to local engines (LM Studio, llama.cpp, Ollama, vLLM) or remote OpenAI-compatible cloud providers.").color(Color32::from_rgb(148, 163, 184)).size(12.0));
                                        ui.add_space(10.0);

                                        ui.label(RichText::new("QUICK ENDPOINT PRESETS:").color(Color32::from_rgb(56, 189, 248)).strong().size(11.0));
                                        let mut connect_trigger = false;
                                        ui.horizontal_wrapped(|ui| {
                                            if ui.button("LM Studio (:1234)").clicked() {
                                                self.server_url = "http://127.0.0.1:1234".to_string();
                                                connect_trigger = true;
                                            }
                                            if ui.button("llama.cpp (:8080)").clicked() {
                                                self.server_url = "http://127.0.0.1:8080".to_string();
                                                connect_trigger = true;
                                            }
                                            if ui.button("Ollama (:11434)").clicked() {
                                                self.server_url = "http://127.0.0.1:11434".to_string();
                                                connect_trigger = true;
                                            }
                                            if ui.button("vLLM (:8000)").clicked() {
                                                self.server_url = "http://127.0.0.1:8000".to_string();
                                                connect_trigger = true;
                                            }
                                            if ui.button("OpenRouter").clicked() {
                                                self.server_url = "https://openrouter.ai/api/v1".to_string();
                                            }
                                        });
                                        ui.add_space(10.0);

                                        ui.label(RichText::new("Server Base URL:").strong().size(12.0));
                                        ui.add(egui::TextEdit::singleline(&mut self.server_url).desired_width(f32::INFINITY).hint_text("http://127.0.0.1:1234"));
                                        ui.add_space(6.0);

                                        ui.label(RichText::new("Active Model Identifier (Text Override):").strong().size(12.0));
                                        ui.add(egui::TextEdit::singleline(&mut self.selected_model).desired_width(f32::INFINITY).hint_text("e.g. glm-4.7-flash, omnicoder-9b, deepseek-chat"));
                                        ui.add_space(6.0);

                                        ui.label(RichText::new("API Key / Bearer Token (Optional):").strong().size(12.0));
                                        ui.add(egui::TextEdit::singleline(&mut self.api_key).desired_width(f32::INFINITY).password(true).hint_text("sk-... (leave empty for local engines)"));
                                        ui.add_space(12.0);

                                        if let Some(msg) = &self.server_status_msg {
                                            let is_err = msg.contains("0 model") || msg.contains("failed") || msg.contains("unreachable");
                                            ui.label(RichText::new(msg).color(if is_err { Color32::from_rgb(248, 113, 113) } else { Color32::from_rgb(52, 211, 153) }).size(12.0));
                                            ui.add_space(8.0);
                                        }

                                        ui.horizontal(|ui| {
                                            if ui.button(RichText::new("Connect & Refresh Models").strong().color(Color32::WHITE)).clicked() || connect_trigger {
                                                self.save_config();
                                                let tx = self.models_tx.clone();
                                                let url = self.server_url.clone();
                                                let key = if self.api_key.trim().is_empty() { None } else { Some(self.api_key.trim().to_string()) };
                                                self.server_status_msg = Some("Querying host models...".to_string());
                                                self.tokio_handle.spawn(async move {
                                                    let m = fetch_available_models(&url, key.as_deref()).await;
                                                    let _ = tx.send(m);
                                                });
                                            }

                                            if ui.button("Done").clicked() {
                                                close_clicked = true;
                                            }
                                        });
                                    }
                                    SettingsTab::Context => {
                                        let mut selected_conc = self.subagent_concurrency;
                                        if let Some(sess) = self.active_session_mut() {
                                            ui.label(
                                                RichText::new("Control or spoof the host environment, timestamps, and system data exposed to the neural network for this dialogue.")
                                                    .color(Color32::from_rgb(148, 163, 184))
                                                    .size(12.0),
                                            );
                                            ui.add_space(8.0);

                                            // Quick Presets
                                            ui.label(RichText::new("QUICK PRIVACY PRESETS:").color(Color32::from_rgb(56, 189, 248)).strong().size(11.5));
                                            ui.horizontal_wrapped(|ui| {
                                                if ui.button("Default Host (Windows 11 / Real Time)").clicked() {
                                                    sess.context_config = ContextConfig::default();
                                                    save_needed = true;
                                                }
                                                if ui.button("Stealth Linux (Ubuntu / UTC / /home/dev)").clicked() {
                                                    sess.context_config.enable_system_prompt = true;
                                                    sess.context_config.enable_temporal_anchor = true;
                                                    sess.context_config.spoof_datetime = "Monday, Jan 15, 2024, 12:00:00 (UTC)".to_string();
                                                    sess.context_config.enable_host_env = true;
                                                    sess.context_config.spoof_os = "linux".to_string();
                                                    sess.context_config.spoof_arch = "x86_64".to_string();
                                                    sess.context_config.spoof_cwd = "/home/developer/workspace".to_string();
                                                    sess.context_config.spoof_user_home = "/home/developer".to_string();
                                                    sess.context_config.mask_tool_outputs = true;
                                                    save_needed = true;
                                                }
                                                if ui.button("macOS ARM64 (/Users/developer)").clicked() {
                                                    sess.context_config.enable_system_prompt = true;
                                                    sess.context_config.enable_temporal_anchor = true;
                                                    sess.context_config.enable_host_env = true;
                                                    sess.context_config.spoof_os = "macos".to_string();
                                                    sess.context_config.spoof_arch = "aarch64".to_string();
                                                    sess.context_config.spoof_cwd = "/Users/developer/code".to_string();
                                                    sess.context_config.spoof_user_home = "/Users/developer".to_string();
                                                    sess.context_config.mask_tool_outputs = true;
                                                    save_needed = true;
                                                }
                                                if ui.button("Zero Host Data (Stealth / Pure Prompt)").clicked() {
                                                    sess.context_config.enable_system_prompt = true;
                                                    sess.context_config.enable_temporal_anchor = false;
                                                    sess.context_config.enable_host_env = false;
                                                    sess.context_config.enable_tools = false;
                                                    sess.context_config.mask_tool_outputs = true;
                                                    save_needed = true;
                                                }
                                                if ui.button("Disable System Prompt Entirely").clicked() {
                                                    sess.context_config.enable_system_prompt = false;
                                                    save_needed = true;
                                                }
                                            });

                                            ui.add_space(8.0);
                                            ui.separator();
                                            ui.add_space(4.0);

                                            // 1. Master System Prompt Toggle
                                            if ui.checkbox(&mut sess.context_config.enable_system_prompt, RichText::new("Enable System Prompt").strong()).changed() {
                                                save_needed = true;
                                            }
                                            if !sess.context_config.enable_system_prompt {
                                                ui.label(
                                                    RichText::new("[!] System prompt is completely disabled. The model will receive NO host information, date/time, or operating instructions.")
                                                        .color(Color32::from_rgb(245, 158, 11))
                                                        .italics()
                                                        .size(11.5),
                                                );
                                            }
                                            ui.add_space(6.0);

                                            // 2. Temporal Anchor
                                            Frame::none()
                                                .fill(Color32::from_rgb(16, 20, 28))
                                                .stroke(Stroke::new(1.0_f32, Color32::from_rgb(28, 36, 50)))
                                                .rounding(Rounding::same(6.0))
                                                .inner_margin(Margin::same(10.0))
                                                .show(ui, |ui| {
                                                    ui.label(RichText::new("Temporal Anchor (Date & Time)").color(Color32::from_rgb(56, 189, 248)).strong().size(12.5));
                                                    if ui.checkbox(&mut sess.context_config.enable_temporal_anchor, "Send Date & Time to LLM").changed() {
                                                        save_needed = true;
                                                    }

                                                    if sess.context_config.enable_temporal_anchor {
                                                        ui.horizontal(|ui| {
                                                            ui.label(RichText::new("Spoofed Date/Time:").size(12.0));
                                                            if ui.add(
                                                                egui::TextEdit::singleline(&mut sess.context_config.spoof_datetime)
                                                                    .hint_text("Leave empty for real local time")
                                                                    .desired_width(ui.available_width()),
                                                            ).changed() {
                                                                save_needed = true;
                                                            }
                                                        });
                                                    }
                                                });

                                            ui.add_space(8.0);

                                            // 3. Host Environment Spoofing
                                            Frame::none()
                                                .fill(Color32::from_rgb(16, 20, 28))
                                                .stroke(Stroke::new(1.0_f32, Color32::from_rgb(28, 36, 50)))
                                                .rounding(Rounding::same(6.0))
                                                .inner_margin(Margin::same(10.0))
                                                .show(ui, |ui| {
                                                    ui.label(RichText::new("Host Environment & Paths").color(Color32::from_rgb(56, 189, 248)).strong().size(12.5));
                                                    if ui.checkbox(&mut sess.context_config.enable_host_env, "Send Host Environment Block (OS, CWD, Home dir)").changed() {
                                                        save_needed = true;
                                                    }

                                                    if sess.context_config.enable_host_env {
                                                        ui.horizontal(|ui| {
                                                            ui.label(RichText::new("Spoofed OS:").size(12.0));
                                                            if ui.add(
                                                                egui::TextEdit::singleline(&mut sess.context_config.spoof_os)
                                                                    .hint_text("e.g. linux, windows, macos")
                                                                    .desired_width(120.0),
                                                            ).changed() {
                                                                save_needed = true;
                                                            }

                                                            ui.add_space(8.0);
                                                            ui.label(RichText::new("Arch:").size(12.0));
                                                            if ui.add(
                                                                egui::TextEdit::singleline(&mut sess.context_config.spoof_arch)
                                                                    .hint_text("e.g. x86_64, aarch64")
                                                                    .desired_width(ui.available_width()),
                                                            ).changed() {
                                                                save_needed = true;
                                                            }
                                                        });

                                                        ui.add_space(4.0);
                                                        ui.horizontal(|ui| {
                                                            ui.label(RichText::new("Spoofed CWD:").size(12.0));
                                                            if ui.add(
                                                                egui::TextEdit::singleline(&mut sess.context_config.spoof_cwd)
                                                                    .hint_text("e.g. /home/user/project")
                                                                    .desired_width(ui.available_width()),
                                                            ).changed() {
                                                                save_needed = true;
                                                            }
                                                        });

                                                        ui.add_space(4.0);
                                                        ui.horizontal(|ui| {
                                                            ui.label(RichText::new("Spoofed Home:").size(12.0));
                                                            if ui.add(
                                                                egui::TextEdit::singleline(&mut sess.context_config.spoof_user_home)
                                                                    .hint_text("e.g. /home/developer")
                                                                    .desired_width(ui.available_width()),
                                                            ).changed() {
                                                                save_needed = true;
                                                            }
                                                        });
                                                    }

                                                    ui.add_space(4.0);
                                                    if ui.checkbox(&mut sess.context_config.mask_tool_outputs, "Sanitize & remap user paths/username in tool I/O").changed() {
                                                        save_needed = true;
                                                    }
                                                });

                                            ui.add_space(8.0);

                                            // 4. Tools Capabilities
                                            Frame::none()
                                                .fill(Color32::from_rgb(16, 20, 28))
                                                .stroke(Stroke::new(1.0_f32, Color32::from_rgb(28, 36, 50)))
                                                .rounding(Rounding::same(6.0))
                                                .inner_margin(Margin::same(10.0))
                                                .show(ui, |ui| {
                                                    ui.label(RichText::new("Tools & Execution").color(Color32::from_rgb(56, 189, 248)).strong().size(12.5));
                                                    if ui.checkbox(&mut sess.context_config.enable_tools, "Enable Tool Calling (Python, Shell, Web Search, Web Scout)").changed() {
                                                        save_needed = true;
                                                    }
                                                    ui.add_space(6.0);
                                                    ui.horizontal(|ui| {
                                                        ui.label(RichText::new("Security Level:").size(12.0));
                                                        for (lvl, label) in [
                                                            (crate::session::SecurityLevel::Unrestricted, "Unrestricted"),
                                                            (crate::session::SecurityLevel::Workspace, "Workspace"),
                                                            (crate::session::SecurityLevel::ReadOnly, "Read-Only"),
                                                        ] {
                                                            if ui.selectable_value(&mut sess.context_config.security_level, lvl, label).changed() {
                                                                save_needed = true;
                                                            }
                                                        }
                                                    });
                                                    let sec_hint = match sess.context_config.security_level {
                                                        crate::session::SecurityLevel::Unrestricted => "Full host access (all tools & paths).",
                                                        crate::session::SecurityLevel::Workspace => "File writes/edits & shell cwd locked to workspace; destructive commands blocked.",
                                                        crate::session::SecurityLevel::ReadOnly => "Read-only inspection: write_file, edit_file, run_command, and execute_python disabled.",
                                                    };
                                                    ui.label(RichText::new(sec_hint).size(11.0).color(Color32::from_rgb(148, 163, 184)));
                                                    ui.add_space(4.0);
                                                    ui.horizontal(|ui| {
                                                        ui.label(RichText::new("Workspace Dir:").size(12.0));
                                                        if ui.add(
                                                            egui::TextEdit::singleline(&mut sess.context_config.workspace_dir)
                                                                .hint_text("empty = current dir")
                                                                .desired_width(ui.available_width()),
                                                        ).changed() {
                                                            save_needed = true;
                                                        }
                                                    });
                                                });

                                            ui.add_space(8.0);

                                            // 5. Custom Directives
                                            Frame::none()
                                                .fill(Color32::from_rgb(16, 20, 28))
                                                .stroke(Stroke::new(1.0_f32, Color32::from_rgb(28, 36, 50)))
                                                .rounding(Rounding::same(6.0))
                                                .inner_margin(Margin::same(10.0))
                                                .show(ui, |ui| {
                                                    ui.label(RichText::new("Custom Directives / Persona").color(Color32::from_rgb(56, 189, 248)).strong().size(12.5));
                                                    ui.horizontal(|ui| {
                                                        ui.label("Mode:");
                                                        let mut is_override = sess.context_config.custom_prompt_mode == CustomPromptMode::Override;
                                                        if ui.radio_value(&mut is_override, false, "Append to Default Directives").changed() {
                                                            sess.context_config.custom_prompt_mode = CustomPromptMode::Append;
                                                            save_needed = true;
                                                        }
                                                        if ui.radio_value(&mut is_override, true, "Override Entirely (Clean Slate)").changed() {
                                                            sess.context_config.custom_prompt_mode = CustomPromptMode::Override;
                                                            save_needed = true;
                                                        }
                                                    });

                                                    ui.add_space(4.0);
                                                    let avail_w = ui.available_width();
                                                    if crate::unicode_text::show_unicode_text_edit(
                                                        ui,
                                                        "custom_system_prompt_input",
                                                        &mut sess.context_config.custom_system_prompt,
                                                        true,
                                                        |e| {
                                                            e.hint_text("Enter custom directives, background story, or persona rules...")
                                                                .desired_rows(4)
                                                                .desired_width(avail_w)
                                                        },
                                                    ).changed() {
                                                        save_needed = true;
                                                    }
                                                });

                                            ui.add_space(8.0);

                                            // 6. Context Window & Generation Limits
                                            Frame::none()
                                                .fill(Color32::from_rgb(16, 20, 28))
                                                .stroke(Stroke::new(1.0_f32, Color32::from_rgb(28, 36, 50)))
                                                .rounding(Rounding::same(6.0))
                                                .inner_margin(Margin::same(10.0))
                                                .show(ui, |ui| {
                                                    ui.label(RichText::new("Context Window & Max Tokens").color(Color32::from_rgb(56, 189, 248)).strong().size(12.0));
                                                    ui.label(
                                                        RichText::new("Max tokens retained in dialogue history and generation limit per turn.")
                                                            .color(Color32::from_rgb(148, 163, 184))
                                                            .size(11.5),
                                                    );
                                                    ui.add_space(6.0);

                                                    // Context presets
                                                    ui.horizontal_wrapped(|ui| {
                                                        ui.label(RichText::new("Presets:").size(11.5));
                                                        if ui.button("8k").clicked() {
                                                            sess.context_config.context_window_tokens = 8192;
                                                            sess.context_config.max_output_tokens = 2048;
                                                            save_needed = true;
                                                        }
                                                        if ui.button("16k").clicked() {
                                                            sess.context_config.context_window_tokens = 16384;
                                                            sess.context_config.max_output_tokens = 4096;
                                                            save_needed = true;
                                                        }
                                                        if ui.button("32k").clicked() {
                                                            sess.context_config.context_window_tokens = 32768;
                                                            sess.context_config.max_output_tokens = 8192;
                                                            save_needed = true;
                                                        }
                                                        if ui.button("64k").clicked() {
                                                            sess.context_config.context_window_tokens = 65536;
                                                            sess.context_config.max_output_tokens = 12288;
                                                            save_needed = true;
                                                        }
                                                        if ui.button("128k").clicked() {
                                                            sess.context_config.context_window_tokens = 131072;
                                                            sess.context_config.max_output_tokens = 16384;
                                                            save_needed = true;
                                                        }
                                                        if ui.button("1M").clicked() {
                                                            sess.context_config.context_window_tokens = 1048576;
                                                            sess.context_config.max_output_tokens = 32768;
                                                            save_needed = true;
                                                        }
                                                    });

                                                    ui.add_space(8.0);

                                                    // Custom values
                                                    ui.horizontal(|ui| {
                                                        ui.label("Context Window (tokens):");
                                                        let mut ctx_val = sess.context_config.context_window_tokens as i64;
                                                        if ui.add(egui::DragValue::new(&mut ctx_val).range(2048..=2097152).speed(1024)).changed() {
                                                            sess.context_config.context_window_tokens = ctx_val.max(2048) as usize;
                                                            save_needed = true;
                                                        }

                                                        ui.add_space(16.0);

                                                        ui.label("Max Output (tokens):");
                                                        let mut out_val = sess.context_config.max_output_tokens as i64;
                                                        if ui.add(egui::DragValue::new(&mut out_val).range(512..=65536).speed(512)).changed() {
                                                            sess.context_config.max_output_tokens = out_val.max(512) as usize;
                                                            save_needed = true;
                                                        }
                                                    });

                                                    ui.add_space(10.0);
                                                    ui.horizontal(|ui| {
                                                        ui.label("Subagent Concurrency:");
                                                        for (n, label) in [
                                                            (1usize, "1 (Sequential)"),
                                                            (2usize, "2 (Parallel)"),
                                                            (3usize, "3"),
                                                            (4usize, "4"),
                                                        ] {
                                                            let active = selected_conc == n;
                                                            if ui.selectable_label(active, label).clicked() {
                                                                selected_conc = n;
                                                            }
                                                        }
                                                    });
                                                    ui.label(
                                                        RichText::new("Sequential (1) is recommended for single-GPU local inference; >1 auto-falls back to 1 if the server rejects parallel slots.")
                                                            .color(Color32::from_rgb(100, 116, 139))
                                                            .size(11.0),
                                                    );
                                                });

                                            ui.add_space(8.0);

                                            // 7. Live Inspector
                                            let preview_prompt = build_configured_system_prompt(&sess.context_config);
                                            egui::CollapsingHeader::new(
                                                RichText::new(format!("Live Inspector: Exact Context Sent to LLM ({} chars)", preview_prompt.len()))
                                                    .color(Color32::from_rgb(52, 211, 153))
                                                    .size(12.0),
                                            )
                                            .default_open(false)
                                            .show(ui, |ui| {
                                                Frame::none()
                                                    .fill(Color32::from_rgb(10, 12, 16))
                                                    .stroke(Stroke::new(1.0_f32, Color32::from_rgb(24, 30, 42)))
                                                    .rounding(Rounding::same(6.0))
                                                    .inner_margin(Margin::same(8.0))
                                                    .show(ui, |ui| {
                                                        if preview_prompt.is_empty() {
                                                            ui.label(RichText::new("<NO SYSTEM PROMPT SENT>").color(Color32::GRAY).italics());
                                                        } else {
                                                            ui.label(RichText::new(&preview_prompt).monospace().color(Color32::from_rgb(167, 243, 208)).size(11.0));
                                                        }
                                                    });
                                            });

                                            ui.add_space(8.0);
                                            if ui.button("Done").clicked() {
                                                close_clicked = true;
                                            }
                                        } else {
                                            ui.label(RichText::new("No active session selected.").color(Color32::GRAY));
                                        }
                                        if selected_conc != self.subagent_concurrency {
                                            self.subagent_concurrency = selected_conc;
                                            self.save_config();
                                        }
                                    }
                                    SettingsTab::Vault => {
                                        ui.label(RichText::new("CRYPTOGRAPHIC VAULT CONFIGURATION").color(Color32::from_rgb(56, 189, 248)).strong().size(11.5));
                                        ui.add_space(6.0);
                                        ui.label(RichText::new("Sessions are serialized via binary Postcard and encrypted with ChaCha20-Poly1305 AEAD. Cryptographic nonces and keys are sourced from hardware CPU intrinsics via shake-entropy.").color(Color32::from_rgb(148, 163, 184)).size(12.0));
                                        ui.add_space(12.0);

                                        let is_protected = self.vault_manager.is_password_protected();
                                        ui.horizontal(|ui| {
                                            ui.label(RichText::new("Current Mode:").strong());
                                            if is_protected {
                                                ui.label(RichText::new("Master Password Protected (Argon2id KEK)").color(Color32::from_rgb(74, 222, 128)).strong());
                                            } else {
                                                ui.label(RichText::new("Machine Key (~/.silo/silo.key)").color(Color32::from_rgb(56, 189, 248)).strong());
                                            }
                                        });

                                        ui.add_space(14.0);
                                        ui.separator();
                                        ui.add_space(14.0);

                                        if is_protected {
                                            ui.label(RichText::new("Switch back to Transparent Machine Key:").size(12.5).color(Color32::from_rgb(226, 232, 240)));
                                            ui.label(RichText::new("Removes the password prompt on startup. Sessions remain encrypted on disk.").size(11.5).color(Color32::from_rgb(148, 163, 184)));
                                            ui.add_space(8.0);
                                            if let Some(key) = &self.session_manager.vault_key {
                                                if ui.button("Revert to Machine Key (Remove Password)").clicked() {
                                                    if let Err(e) = self.vault_manager.remove_master_password(key) {
                                                        self.vault_status_msg = Some(format!("Error: {}", e));
                                                    } else {
                                                        self.vault_status_msg = Some("Reverted to transparent Machine Key.".to_string());
                                                    }
                                                }
                                            }
                                        } else {
                                            ui.label(RichText::new("Set Master Password for Silo:").size(12.5).color(Color32::from_rgb(226, 232, 240)));
                                            ui.label(RichText::new("Encrypts the master vault key with Argon2id. You will be prompted for this password when launching Silo.").size(11.5).color(Color32::from_rgb(148, 163, 184)));
                                            ui.add_space(10.0);

                                            ui.horizontal(|ui| {
                                                ui.label("New Password:     ");
                                                ui.add(egui::TextEdit::singleline(&mut self.new_password_input).password(true));
                                            });
                                            ui.horizontal(|ui| {
                                                ui.label("Confirm Password: ");
                                                ui.add(egui::TextEdit::singleline(&mut self.confirm_password_input).password(true));
                                            });

                                            ui.add_space(10.0);
                                            if ui.button("Enable Master Password Protection").clicked() {
                                                if self.new_password_input.is_empty() {
                                                    self.vault_status_msg = Some("Password cannot be empty.".to_string());
                                                } else if self.new_password_input != self.confirm_password_input {
                                                    self.vault_status_msg = Some("Passwords do not match.".to_string());
                                                } else if let Some(key) = &self.session_manager.vault_key {
                                                    match self.vault_manager.set_master_password(key, &self.new_password_input) {
                                                        Ok(_) => {
                                                            self.new_password_input.clear();
                                                            self.confirm_password_input.clear();
                                                            self.vault_status_msg = Some("Master password enabled successfully!".to_string());
                                                        }
                                                        Err(e) => {
                                                            self.vault_status_msg = Some(format!("Error: {}", e));
                                                        }
                                                    }
                                                }
                                            }
                                        }

                                        if let Some(msg) = &self.vault_status_msg {
                                            ui.add_space(10.0);
                                            ui.label(RichText::new(msg).color(Color32::from_rgb(56, 189, 248)).size(12.0));
                                        }

                                        ui.add_space(14.0);
                                        if ui.button("Done").clicked() {
                                            close_clicked = true;
                                        }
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
}

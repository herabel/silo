use crate::engine::{
    execute_tool_with_context, fetch_available_models, run_agent_loop, AgentConfig, AgentEvent,
    ModelInfo, StreamUpdate, DEEP_RESEARCH_DIRECTIVE,
};
use crate::runtime_env::build_configured_system_prompt;
use crate::session::{
    ChatImageAttachment, ChatMessage, MessageRole, Session, SessionManager, ToolCallRecord,
    ToolStatus,
};
use eframe::egui;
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
        ("Research", "Deep research protocol")
    } else if content.starts_with("[CALC DIRECTIVE]:") {
        ("Calc", "Python calculation directive")
    } else if content.starts_with("[RUN DIRECTIVE]:") {
        ("Shell", "Host command directive")
    } else if content.starts_with("[SKILL DIRECTIVE]:") {
        ("Skill", "Skill execution directive")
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

        // Embedded Inter & JetBrains Mono Fonts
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

        fonts
            .families
            .get_mut(&egui::FontFamily::Proportional)
            .unwrap()
            .splice(
                0..0,
                vec!["inter_regular".to_owned(), "inter_semibold".to_owned()],
            );

        fonts
            .families
            .get_mut(&egui::FontFamily::Monospace)
            .unwrap()
            .splice(0..0, vec!["jetbrains_mono".to_owned()]);

        fonts.families.insert(
            egui::FontFamily::Name("bold".into()),
            vec!["inter_semibold".to_owned(), "inter_regular".to_owned()],
        );

        cc.egui_ctx.set_fonts(fonts);
        crate::theme::apply_silo_theme(&cc.egui_ctx);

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

impl eframe::App for SiloApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.render_ui(ctx);
    }
}

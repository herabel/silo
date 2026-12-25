use crate::app::AppConfig;
use crate::engine::{
    fetch_available_models, init_global_research_board, run_agent_loop, run_persistent_loop,
    set_active_session_image, AgentConfig, AgentEvent, DEEP_RESEARCH_DIRECTIVE,
};
use crate::session::{ChatMessage, MessageRole, Session, SessionManager, ToolStatus};
use crate::vault::{VaultKey, VaultManager};
use std::path::Path;
use tokio::sync::mpsc::UnboundedSender;
use tokio_util::sync::CancellationToken;

pub const CALC_DIRECTIVE: &str = r#"[CALC DIRECTIVE]:
The user requested a Python calculation or script execution. You MUST immediately invoke `execute_python(code)` to compute the exact result.
Do NOT write raw Python code blocks in chat without calling the `execute_python` tool.
Once the execution result is returned, present the verified numerical answer."#;

pub const RUN_DIRECTIVE: &str = r#"[RUN DIRECTIVE]:
The user requested a host command execution. You MUST immediately invoke `run_command(cmd)` to execute this command on the host.
Do NOT write shell commands in chat without calling the `run_command` tool.
Once the execution output is returned, inspect stdout/stderr and present the results."#;

pub const SKILL_DIRECTIVE: &str = r#"[SKILL DIRECTIVE]:
The user requested an agent skill execution. You MUST immediately invoke `run_skill(skill, script, args)` to execute the skill script.
Do NOT write manual code or output conversational filler when a dedicated skill is invoked.
Once the skill output is returned, review the output and present the result to the user."#;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedSlashCommand {
    pub user_text: String,
    pub directive: Option<&'static str>,
    pub forced_tool: Option<String>,
    pub is_deep: bool,
}

/// Parses interactive/CLI prefix commands (`/deep`, `/calc`, `/run`, `/skill`)
/// into normalized user text, optional directive, and forced initial tool.
pub fn parse_slash_command(raw_text: &str, session_is_deep: bool) -> ParsedSlashCommand {
    let trimmed = raw_text.trim();
    let lower = trimmed.to_lowercase();
    let is_deep_cmd = lower == "/deep" || lower.starts_with("/deep ");
    let is_calc = lower == "/calc" || lower.starts_with("/calc ");
    let is_run = lower == "/run" || lower.starts_with("/run ");
    let is_skill = lower == "/skill" || lower.starts_with("/skill ");

    let effective_deep = is_deep_cmd || session_is_deep;

    if is_deep_cmd {
        let topic = trimmed[5..].trim().to_string();
        let user_text = if topic.is_empty() {
            "Conduct a deep technical investigation".to_string()
        } else {
            topic
        };
        ParsedSlashCommand {
            user_text,
            directive: Some(DEEP_RESEARCH_DIRECTIVE),
            forced_tool: None,
            is_deep: true,
        }
    } else if is_skill {
        let topic = trimmed[6..].trim().to_string();
        let user_text = if topic.is_empty() {
            "Execute the installed skill".to_string()
        } else {
            topic
        };
        ParsedSlashCommand {
            user_text,
            directive: Some(SKILL_DIRECTIVE),
            forced_tool: Some("run_skill".to_string()),
            is_deep: effective_deep,
        }
    } else if session_is_deep {
        ParsedSlashCommand {
            user_text: trimmed.to_string(),
            directive: None,
            forced_tool: None,
            is_deep: true,
        }
    } else if is_calc {
        let code_or_topic = trimmed[5..].trim().to_string();
        let user_text = if code_or_topic.is_empty() {
            "Calculate and run Python computation".to_string()
        } else {
            code_or_topic
        };
        ParsedSlashCommand {
            user_text,
            directive: Some(CALC_DIRECTIVE),
            forced_tool: Some("execute_python".to_string()),
            is_deep: false,
        }
    } else if is_run {
        let cmd_or_topic = trimmed[4..].trim().to_string();
        let user_text = if cmd_or_topic.is_empty() {
            "Execute host shell command".to_string()
        } else {
            cmd_or_topic
        };
        ParsedSlashCommand {
            user_text,
            directive: Some(RUN_DIRECTIVE),
            forced_tool: Some("run_command".to_string()),
            is_deep: false,
        }
    } else {
        ParsedSlashCommand {
            user_text: trimmed.to_string(),
            directive: None,
            forced_tool: None,
            is_deep: false,
        }
    }
}

/// Resolves the inference server URL from explicit override or saved config.
pub fn resolve_server_url(override_url: Option<&str>, config: &AppConfig) -> String {
    let raw = override_url
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| {
            if config.server_url.trim().is_empty() {
                "http://127.0.0.1:1234".to_string()
            } else {
                config.server_url.clone()
            }
        });
    raw.trim_end_matches('/').to_string()
}

/// Resolves an optional API key with priority:
/// 1. Explicit override (`--api-key`)
/// 2. `SILO_API_KEY` environment variable
/// 3. Encrypted key in `AppConfig` decrypted via active `VaultKey`
pub fn resolve_api_key(
    override_key: Option<&str>,
    config: &AppConfig,
    vault_key: Option<&VaultKey>,
) -> Option<String> {
    if let Some(k) = override_key.map(str::trim).filter(|s| !s.is_empty()) {
        return Some(k.to_string());
    }
    if let Ok(env_k) = std::env::var("SILO_API_KEY") {
        let trimmed = env_k.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_string());
        }
    }
    if let (Some(enc_bytes), Some(key)) = (&config.encrypted_api_key, vault_key) {
        if let Ok(dec) = key.decrypt(enc_bytes) {
            let s = String::from_utf8_lossy(&dec).trim().to_string();
            if !s.is_empty() {
                return Some(s);
            }
        }
    }
    None
}

/// Resolves the active model identifier: explicit override -> saved config -> live server probe.
pub async fn resolve_model(
    override_model: Option<&str>,
    config: &AppConfig,
    base_url: &str,
    api_key: Option<&str>,
) -> String {
    if let Some(m) = override_model.map(str::trim).filter(|s| !s.is_empty()) {
        return m.to_string();
    }
    if !config.selected_model.trim().is_empty() {
        return config.selected_model.clone();
    }
    let models = fetch_available_models(base_url, api_key).await;
    if let Some(loaded) = models.iter().find(|m| m.is_loaded) {
        loaded.id.clone()
    } else if let Some(first) = models.first() {
        first.id.clone()
    } else {
        "glm-4.7-flash".to_string()
    }
}

/// Opens a `SessionManager` unlocked with the machine key when the vault is not password-protected.
pub fn open_auto_session_manager(base_dir: impl AsRef<Path>) -> (SessionManager, Option<VaultKey>) {
    let mut mgr = SessionManager::new(base_dir);
    let vm = VaultManager::new();
    let key = if !vm.is_password_protected() {
        vm.get_or_create_auto_key().ok()
    } else {
        None
    };
    if let Some(k) = key.clone() {
        mgr.set_vault_key(k);
    }
    (mgr, key)
}

/// Registers the latest user image attachment in the in-RAM tool bridge.
pub fn sync_active_session_image(messages: &[ChatMessage]) {
    let active_img_bytes = messages
        .iter()
        .rev()
        .find_map(|m| m.images.first().and_then(|img| img.raw_bytes()));
    set_active_session_image(active_img_bytes);
}

/// Runs either the persistent Manager/Worker/Verifier loop or standard agent loop.
pub async fn execute_agent_session(
    messages: Vec<ChatMessage>,
    agent_cfg: AgentConfig,
    persistent: bool,
    persistent_query: Option<String>,
    tx: UnboundedSender<AgentEvent>,
    cancel_token: CancellationToken,
) {
    if agent_cfg.is_deep {
        if let Some(q) = persistent_query
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| {
                messages
                    .iter()
                    .rev()
                    .find(|m| m.role == MessageRole::User)
                    .map(|m| m.content.as_str())
            })
        {
            if crate::engine::snapshot_global_research_board().is_none() {
                init_global_research_board(q);
            }
        }
    }

    let eff_query = persistent_query.unwrap_or_else(|| {
        messages
            .iter()
            .rev()
            .find(|m| m.role == MessageRole::User)
            .map(|m| m.content.clone())
            .unwrap_or_default()
    });

    if persistent && !eff_query.trim().is_empty() {
        run_persistent_loop(&eff_query, agent_cfg, 4, tx, cancel_token).await;
    } else {
        run_agent_loop(messages, agent_cfg, tx, cancel_token).await;
    }
}

/// Applies persistent `AgentEvent` mutations to a `Session`.
/// Returns `true` if the session was modified and should be saved.
pub fn apply_session_event(sess: &mut Session, ev: &AgentEvent) -> bool {
    match ev {
        AgentEvent::SynthesisPhaseEntered { mandate_message } => {
            sess.messages.push(mandate_message.clone());
            sess.updated_at = chrono::Utc::now();
            true
        }
        AgentEvent::EvidenceBoardInjected { system_message, .. } => {
            sess.messages.push(system_message.clone());
            sess.updated_at = chrono::Utc::now();
            true
        }
        AgentEvent::NudgeMessages {
            assistant,
            follow_up,
        } => {
            sess.messages.push(assistant.clone());
            sess.messages.push(follow_up.clone());
            sess.updated_at = chrono::Utc::now();
            true
        }
        AgentEvent::AssistantToolMessage(msg) => {
            sess.messages.push(msg.clone());
            sess.updated_at = chrono::Utc::now();
            true
        }
        AgentEvent::ToolCompleted {
            tool_id,
            ok,
            masked_output,
            tool_message,
            ..
        } => {
            let mut target_asst_idx = None;
            for (idx, m) in sess.messages.iter_mut().enumerate().rev() {
                if m.role == MessageRole::Assistant {
                    if let Some(tc) = m.tool_calls.iter_mut().find(|t| t.id == *tool_id) {
                        tc.status = if *ok {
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
                sess.messages.push(tool_message.clone());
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
                sess.messages.push(tool_message.clone());
            }
            sess.updated_at = chrono::Utc::now();
            true
        }
        AgentEvent::AssistantFinalMessage(msg) => {
            sess.messages.push(msg.clone());
            sess.updated_at = chrono::Utc::now();
            true
        }
        AgentEvent::Error(err) => {
            sess.messages
                .push(ChatMessage::assistant(format!("[Error] {}", err), None));
            sess.updated_at = chrono::Utc::now();
            true
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_slash_commands() {
        let deep = parse_slash_command("/deep zero-copy IPC", false);
        assert!(deep.is_deep);
        assert_eq!(deep.user_text, "zero-copy IPC");
        assert!(deep.directive.is_some());
        assert_eq!(deep.forced_tool, None);

        let calc = parse_slash_command("/calc 2 + 2", false);
        assert!(!calc.is_deep);
        assert_eq!(calc.user_text, "2 + 2");
        assert_eq!(calc.forced_tool.as_deref(), Some("execute_python"));

        let run = parse_slash_command("/run cargo test", false);
        assert_eq!(run.forced_tool.as_deref(), Some("run_command"));

        let skill = parse_slash_command("/skill my_skill arg1", false);
        assert_eq!(skill.forced_tool.as_deref(), Some("run_skill"));

        // Continuation inside an already-deep session should not reinject directive
        let cont = parse_slash_command("follow up question", true);
        assert!(cont.is_deep);
        assert!(cont.directive.is_none());
        assert_eq!(cont.user_text, "follow up question");
    }

    #[test]
    fn test_resolve_server_url_trims_slash() {
        let cfg = AppConfig {
            server_url: "http://127.0.0.1:8086/".to_string(),
            ..Default::default()
        };
        assert_eq!(resolve_server_url(None, &cfg), "http://127.0.0.1:8086");
        assert_eq!(
            resolve_server_url(Some("http://127.0.0.1:1234/"), &cfg),
            "http://127.0.0.1:1234"
        );
    }

    #[test]
    fn test_apply_session_event_records_final_message() {
        let mut sess = Session::new("test-model");
        let msg = ChatMessage::assistant("done", None);
        let mutated = apply_session_event(&mut sess, &AgentEvent::AssistantFinalMessage(msg));
        assert!(mutated);
        assert_eq!(sess.messages.len(), 1);
        assert_eq!(sess.messages[0].content, "done");
    }
}

use crate::engine::{
    get_active_scratchpad, run_agent_loop, with_task_research_board, with_task_scratchpad,
    with_task_session_image, AgentConfig, AgentEvent, StreamUpdate,
};
use crate::session::{ChatMessage, ContextConfig};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Instant;
use tokio::sync::mpsc::{unbounded_channel, UnboundedSender};
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;

#[derive(Clone)]
pub struct SubagentContext {
    pub base_url: String,
    pub api_key: Option<String>,
    pub model: String,
    pub system_prompt: String,
    pub context_config: ContextConfig,
    pub depth: usize,
    pub max_depth: usize,
    pub read_only_mode: bool,
    pub concurrency: Arc<AtomicUsize>,
    pub sequential_lock: Arc<Mutex<()>>,
    pub tx: UnboundedSender<AgentEvent>,
    pub cancel_token: CancellationToken,
}

tokio::task_local! {
    pub static SUBAGENT_CTX: SubagentContext;
}

pub fn is_subagent_read_only() -> bool {
    SUBAGENT_CTX.try_with(|c| c.read_only_mode).unwrap_or(false)
}

#[allow(dead_code)]
pub fn current_subagent_concurrency() -> usize {
    SUBAGENT_CTX
        .try_with(|c| c.concurrency.load(Ordering::Relaxed))
        .unwrap_or(1)
}

pub async fn with_subagent_context<F, R>(ctx: SubagentContext, f: F) -> R
where
    F: std::future::Future<Output = R>,
{
    SUBAGENT_CTX.scope(ctx, f).await
}

pub const PERSISTENT_MANAGER_DIRECTIVE: &str = r#"PERSISTENT MANAGER PROTOCOL:
You are the Coordinator / Manager sector of Silo. Your job is to plan, delegate, verify, and drive the task to verified completion.
1. On Step 1, write a concrete checklist of sub-tasks into `scratchpad(action="set", content="- [ ] ...")`.
2. Delegate actual implementation, investigation, or file edits to isolated workers via `spawn_subagent(role="worker"|"coder"|"researcher", task="...", effort="low"|"high")`.
   - Each subagent starts with a fresh, clean context and sees ONLY the `task` string you provide. Include exact file paths, constraints, and what "done" looks like.
   - `spawn_subagent` returns the worker's full report directly in the tool output. Do NOT ask workers to write temporary handoff files in `/tmp` (e.g. `/tmp/research_*.md`) and do NOT call `read_file` on `/tmp/*.md`—use the returned `Subagent Report` directly.
   - Keep your own context clean: do not do heavy multi-step coding inline when a worker can do it in an isolated context.
3. After workers finish, invoke `spawn_subagent(role="verifier", read_only=true, task="...")` to independently verify tests, builds, or claims.
4. Update `scratchpad` to mark verified items `- [x]`.
5. Only when every checklist item is `[x]` and verified, output your final summary ending with `[PERSISTENT_DONE]`."#;

fn role_system_prefix(role: &str, read_only: bool) -> String {
    let ro_note = if read_only {
        " You are in READ-ONLY mode: write_file, edit_file, and run_command are disabled. Inspect and verify without modifying workspace files."
    } else {
        ""
    };
    match role.to_lowercase().as_str() {
        "verifier" | "reviewer" => format!(
            "SUBAGENT ROLE: Independent Verifier. Check every claim, test, and file critically; report concrete evidence, pass/fail status, and any defects.{}",
            ro_note
        ),
        "researcher" => format!(
            "SUBAGENT ROLE: Focused Researcher. Investigate the assigned question thoroughly using search/fetch tools and return verified findings with sources.{}",
            ro_note
        ),
        "coder" => format!(
            "SUBAGENT ROLE: Focused Implementation Engineer. Complete the assigned coding task cleanly, run compiler/test checks, and report exact changed files and test output.{}",
            ro_note
        ),
        _ => format!(
            "SUBAGENT ROLE: Isolated Worker. Complete the assigned sub-task accurately and return a concise, factual summary of results and evidence.{}",
            ro_note
        ),
    }
}

fn is_transient_slot_error(err: &str) -> bool {
    let lower = err.to_lowercase();
    lower.contains("429")
        || lower.contains("503")
        || lower.contains("500")
        || lower.contains("slot")
        || lower.contains("busy")
        || lower.contains("timed out")
        || lower.contains("connection")
}

async fn run_subagent_once(
    ctx: &SubagentContext,
    role: &str,
    task: &str,
    effort: Option<String>,
    max_steps: usize,
    read_only: bool,
) -> Result<(String, String, usize), String> {
    let mut child_ctx_cfg = ctx.context_config.clone();
    child_ctx_cfg.enable_tools = true;

    let mut child_cfg = AgentConfig::new(
        ctx.base_url.clone(),
        ctx.api_key.clone(),
        ctx.model.clone(),
        ctx.system_prompt.clone(),
        child_ctx_cfg,
        false,
        Some(max_steps),
    );
    child_cfg.reasoning_effort = effort;
    child_cfg.current_depth = ctx.depth + 1;
    child_cfg.max_subagent_depth = ctx.max_depth;
    child_cfg.read_only_tools_only = read_only;
    child_cfg.subagent_concurrency = ctx.concurrency.load(Ordering::Relaxed);

    let child_sub_ctx = SubagentContext {
        base_url: ctx.base_url.clone(),
        api_key: ctx.api_key.clone(),
        model: ctx.model.clone(),
        system_prompt: ctx.system_prompt.clone(),
        context_config: ctx.context_config.clone(),
        depth: ctx.depth + 1,
        max_depth: ctx.max_depth,
        read_only_mode: read_only,
        concurrency: ctx.concurrency.clone(),
        sequential_lock: ctx.sequential_lock.clone(),
        tx: ctx.tx.clone(),
        cancel_token: ctx.cancel_token.clone(),
    };

    let msgs = vec![
        ChatMessage::system(&role_system_prefix(role, read_only)),
        ChatMessage::user(task),
    ];

    let (sub_tx, mut sub_rx) = unbounded_channel();
    let cancel = ctx.cancel_token.clone();

    let (final_msg, err_msg, steps_used, sub_scratchpad) = with_task_scratchpad(
        String::new(),
        with_task_research_board(
            None,
            with_task_session_image(
                None,
                with_subagent_context(child_sub_ctx, async move {
                let runner = Box::pin(run_agent_loop(msgs, child_cfg, sub_tx, cancel));
                let collector = async {
                    let mut final_text = String::new();
                    let mut streamed_text = String::new();
                    let mut tool_summaries: Vec<String> = Vec::new();
                    let mut error_text: Option<String> = None;
                    let mut steps = 0usize;
                    while let Some(ev) = sub_rx.recv().await {
                        match ev {
                            AgentEvent::StepStarted { step, .. } => {
                                steps = step;
                                streamed_text.clear();
                            }
                            AgentEvent::Stream(StreamUpdate::Token(t)) => {
                                streamed_text.push_str(&t);
                            }
                            AgentEvent::Stream(StreamUpdate::Finished { full_content, .. }) => {
                                if !full_content.trim().is_empty() {
                                    streamed_text = full_content;
                                }
                            }
                            AgentEvent::ToolCompleted {
                                tool_name,
                                ok,
                                masked_output,
                                ..
                            } => {
                                let preview: String = masked_output.chars().take(1200).collect();
                                tool_summaries.push(format!(
                                    "[{} | {}]: {}",
                                    tool_name,
                                    if ok { "OK" } else { "ERR" },
                                    preview
                                ));
                                if tool_summaries.len() > 6 {
                                    tool_summaries.remove(0);
                                }
                            }
                            AgentEvent::AssistantFinalMessage(m) => final_text = m.content,
                            AgentEvent::Error(e) => {
                                error_text = Some(e);
                                break;
                            }
                            AgentEvent::Cancelled => {
                                error_text = Some("Cancelled".to_string());
                                break;
                            }
                            AgentEvent::Done => break,
                            _ => {}
                        }
                    }
                    if final_text.trim().is_empty() {
                        if !streamed_text.trim().is_empty() {
                            final_text = streamed_text;
                        } else if !tool_summaries.is_empty() {
                            final_text = format!(
                                "[Subagent reached max_steps ({}) before final summary. Recent tool outputs]:\n{}",
                                steps,
                                tool_summaries.join("\n\n")
                            );
                        } else {
                            final_text = format!(
                                "[Subagent completed {} step(s) with no text output.]",
                                steps
                            );
                        }
                    }
                    (final_text, error_text, steps)
                };
                let (_, (final_text, error_text, steps)) = tokio::join!(runner, collector);
                let sp = get_active_scratchpad();
                (final_text, error_text, steps, sp)
            }),
            ),
        ),
    )
    .await;

    if let Some(err) = err_msg {
        Err(err)
    } else {
        Ok((final_msg, sub_scratchpad, steps_used))
    }
}

pub async fn execute_spawn_subagent(args_str: &str) -> (bool, String) {
    let ctx = match SUBAGENT_CTX.try_with(|c| c.clone()) {
        Ok(c) => c,
        Err(_) => {
            return (
                false,
                "spawn_subagent is unavailable outside an active agent loop.".to_string(),
            )
        }
    };

    if ctx.depth >= ctx.max_depth {
        return (
            false,
            format!(
                "Subagent recursion limit reached (depth {} >= max_depth {}). Complete the work directly.",
                ctx.depth, ctx.max_depth
            ),
        );
    }

    let val: serde_json::Value = match serde_json::from_str(args_str) {
        Ok(v) => v,
        Err(_) => {
            return (
                false,
                "spawn_subagent requires JSON arguments with 'task'.".to_string(),
            )
        }
    };

    let role = val
        .get("role")
        .and_then(|v| v.as_str())
        .unwrap_or("worker")
        .to_string();
    let task = val
        .get("task")
        .or_else(|| val.get("prompt"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();

    if task.is_empty() {
        return (
            false,
            "spawn_subagent requires a non-empty 'task' argument.".to_string(),
        );
    }

    let effort = val
        .get("effort")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());
    let max_steps = val
        .get("max_steps")
        .and_then(|v| v.as_u64())
        .map(|n| (n as usize).clamp(2, 24))
        .unwrap_or(10);
    let default_ro = matches!(role.to_lowercase().as_str(), "verifier" | "reviewer");
    let read_only = val
        .get("read_only")
        .and_then(|v| v.as_bool())
        .unwrap_or(default_ro)
        || ctx.read_only_mode;

    let started = Instant::now();
    let _ = ctx.tx.send(AgentEvent::Notice(format!(
        "[Subagent `{}` | depth={}/{} | read_only={}]: Started...",
        role,
        ctx.depth + 1,
        ctx.max_depth,
        read_only
    )));

    let conc = ctx.concurrency.load(Ordering::Relaxed);
    let outcome = if conc <= 1 {
        let _guard = ctx.sequential_lock.lock().await;
        run_subagent_once(&ctx, &role, &task, effort.clone(), max_steps, read_only).await
    } else {
        match run_subagent_once(&ctx, &role, &task, effort.clone(), max_steps, read_only).await {
            Ok(res) => Ok(res),
            Err(err) if is_transient_slot_error(&err) => {
                ctx.concurrency.store(1, Ordering::Relaxed);
                let _ = ctx.tx.send(AgentEvent::Notice(format!(
                    "[Subagent Fallback]: Parallel execution hit '{}' -> switching to sequential mode and retrying.",
                    err
                )));
                let _guard = ctx.sequential_lock.lock().await;
                run_subagent_once(&ctx, &role, &task, effort, max_steps, read_only).await
            }
            Err(err) => Err(err),
        }
    };

    let elapsed = started.elapsed().as_secs_f32();
    match outcome {
        Ok((final_text, sub_scratchpad, steps)) => {
            let _ = ctx.tx.send(AgentEvent::Notice(format!(
                "[Subagent `{}`]: Completed in {:.1}s ({} steps).",
                role, elapsed, steps
            )));
            let mut out = format!(
                "=== Subagent Report [role: {} | steps: {} | time: {:.1}s | read_only: {}] ===\n{}",
                role, steps, elapsed, read_only, final_text
            );
            if !sub_scratchpad.trim().is_empty() {
                out.push_str(&format!("\n\n[Subagent Scratchpad]:\n{}", sub_scratchpad));
            }
            (true, out)
        }
        Err(err) => {
            let _ = ctx.tx.send(AgentEvent::Notice(format!(
                "[Subagent `{}`]: Failed after {:.1}s: {}",
                role, elapsed, err
            )));
            (false, format!("Subagent `{}` failed: {}", role, err))
        }
    }
}

/// Persistent Manager <-> Subagent orchestration loop.
/// Keeps running manager rounds until all `- [ ]` checklist items in scratchpad
/// are closed (or `[PERSISTENT_DONE]` is emitted) or `max_rounds` is reached.
pub async fn run_persistent_loop(
    query: &str,
    base_cfg: AgentConfig,
    max_rounds: usize,
    tx: UnboundedSender<AgentEvent>,
    cancel_token: CancellationToken,
) {
    with_task_scratchpad(String::new(), with_task_research_board(None, async move {
        let mut manager_messages = vec![
            ChatMessage::system(PERSISTENT_MANAGER_DIRECTIVE),
            ChatMessage::user(query),
        ];

        for round in 1..=max_rounds.max(1) {
            if cancel_token.is_cancelled() {
                let _ = tx.send(AgentEvent::Cancelled);
                return;
            }

            let _ = tx.send(AgentEvent::Notice(format!(
                "[Persistent Manager]: Starting round {}/{} (subagent_concurrency={})...",
                round,
                max_rounds.max(1),
                base_cfg.subagent_concurrency
            )));

            let (round_tx, mut round_rx) = unbounded_channel();
            let round_cfg = base_cfg.clone();
            let round_cancel = cancel_token.clone();
            let msgs_for_round = manager_messages.clone();

            let runner = run_agent_loop(msgs_for_round, round_cfg, round_tx, round_cancel);
            let tx_fwd = tx.clone();
            let forwarder = async move {
                let mut final_msg: Option<ChatMessage> = None;
                let mut round_msgs: Vec<ChatMessage> = Vec::new();
                let mut had_err = false;
                while let Some(ev) = round_rx.recv().await {
                    match ev {
                        AgentEvent::AssistantToolMessage(ref m) => {
                            round_msgs.push(m.clone());
                            let _ = tx_fwd.send(ev);
                        }
                        AgentEvent::ToolCompleted {
                            ref tool_message, ..
                        } => {
                            round_msgs.push(tool_message.clone());
                            let _ = tx_fwd.send(ev);
                        }
                        AgentEvent::EvidenceBoardInjected {
                            ref system_message, ..
                        } => {
                            round_msgs.push(system_message.clone());
                            let _ = tx_fwd.send(ev);
                        }
                        AgentEvent::AssistantFinalMessage(ref m) => {
                            final_msg = Some(m.clone());
                            round_msgs.push(m.clone());
                            let _ = tx_fwd.send(ev);
                        }
                        AgentEvent::Error(_) => {
                            had_err = true;
                            let _ = tx_fwd.send(ev);
                            break;
                        }
                        AgentEvent::Cancelled => {
                            let _ = tx_fwd.send(ev);
                            break;
                        }
                        AgentEvent::Done => break,
                        other => {
                            let _ = tx_fwd.send(other);
                        }
                    }
                }
                (final_msg, round_msgs, had_err)
            };

            let (_, (final_msg, round_msgs, had_err)) = tokio::join!(runner, forwarder);
            if cancel_token.is_cancelled() || had_err {
                return;
            }

            let final_text = final_msg
                .as_ref()
                .map(|m| m.content.clone())
                .unwrap_or_default();
            manager_messages.extend(round_msgs);

            let sp = get_active_scratchpad();
            let has_open_items = sp.contains("- [ ]");
            let explicit_done = final_text.contains("[PERSISTENT_DONE]");

            if explicit_done && !has_open_items {
                let _ = tx.send(AgentEvent::Done);
                return;
            }
            if !has_open_items && round > 1 {
                let _ = tx.send(AgentEvent::Done);
                return;
            }
            if round >= max_rounds.max(1) {
                let _ = tx.send(AgentEvent::Notice(
                    "[Persistent Manager]: Max persistent rounds reached.".to_string(),
                ));
                let _ = tx.send(AgentEvent::Done);
                return;
            }

            let _ = tx.send(AgentEvent::Notice(format!(
                "[Persistent Manager]: Round {} finished; continuing to close remaining checklist items...",
                round
            )));
            manager_messages.push(ChatMessage::user(&format!(
                "[PERSISTENT CHECK]: Current scratchpad:\n{}\n\nContinue orchestrating workers/verifier via `spawn_subagent`, mark completed items `- [x]` in `scratchpad`, and include `[PERSISTENT_DONE]` once all items are verified.",
                if sp.trim().is_empty() { "(empty)" } else { sp.trim() }
            )));
        }
    }))
    .await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::tools::run_scratchpad;

    #[tokio::test]
    async fn test_task_local_scratchpad_isolation() {
        let outer = with_task_scratchpad("outer_plan".to_string(), async {
            let inner = with_task_scratchpad(String::new(), async {
                let _ = run_scratchpad("set", "worker_notes").await;
                get_active_scratchpad()
            })
            .await;
            assert_eq!(inner, "worker_notes");
            get_active_scratchpad()
        })
        .await;
        assert_eq!(outer, "outer_plan");
    }

    #[tokio::test]
    async fn test_subagent_recursion_guard_and_transient_error() {
        assert!(is_transient_slot_error("HTTP 429 Too Many Requests"));
        assert!(is_transient_slot_error("503 Service Unavailable: no slot"));
        assert!(!is_transient_slot_error("Invalid JSON argument"));

        let (tx, _rx) = unbounded_channel();
        let ctx = SubagentContext {
            base_url: "http://127.0.0.1:8086".to_string(),
            api_key: None,
            model: "test".to_string(),
            system_prompt: String::new(),
            context_config: ContextConfig::default(),
            depth: 2,
            max_depth: 2,
            read_only_mode: false,
            concurrency: Arc::new(AtomicUsize::new(1)),
            sequential_lock: Arc::new(Mutex::new(())),
            tx,
            cancel_token: CancellationToken::new(),
        };
        let (ok, msg) = with_subagent_context(ctx, execute_spawn_subagent(r#"{"task":"noop"}"#)).await;
        assert!(!ok);
        assert!(msg.contains("recursion limit"));
    }
}

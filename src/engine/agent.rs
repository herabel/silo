use crate::engine::{
    execute_tool_cancellable, extract_text_tool_calls, is_read_only_tool, stream_completion,
    CompletionRequest, StreamUpdate,
};
use crate::runtime_env::mask_output_data;
use crate::session::{ChatMessage, ContextConfig, MessageRole, ToolCallRecord, ToolStatus};
use std::collections::HashMap;
use tokio::sync::mpsc::{unbounded_channel, UnboundedSender};
use tokio_util::sync::CancellationToken;

pub const DEEP_RESEARCH_DIRECTIVE: &str = r#"DEEP RESEARCH DIRECTIVE:
You are a thorough, impartial researcher conducting exhaustive, multi-angle investigations on any topic.
You must dig far beyond surface-level summaries. Shallow or early termination is not acceptable.
Follow this mandatory Research Protocol:

PHASE 0: RESEARCH AGENDA & HYPOTHESIS TRACKING (Step 1)
- On your very first turn, invoke `scratchpad(action="set", content="...")` alongside your initial search to establish an explicit, multi-layer checklist of investigation angles.
- Structure the agenda in layers: Surface → Mechanisms → Evidence depth → Edge cases → Controversies → Second-order implications.
- Continuously update the scratchpad (`action="append"` or `"set"`) to check off completed areas and add newly discovered sub-questions.
- The scratchpad is 100% immune to context compaction and serves as your persistent agenda. Never consider the investigation finished while open items remain.

PHASE 1: SCOUT & QUERY EXPANSION (Steps 1-4)
- Execute multiple targeted `web_search` and `arxiv_search` queries across orthogonal dimensions:
  * Foundational concepts and precise definitions
  * Historical development and key turning points
  * Empirical evidence, primary data, and measurements
  * Competing explanations, critiques, and minority views
- Prefer narrow, specific keyword queries (2-5 words). Avoid broad conversational phrases.
- After the first round of results, deliberately expand into secondary and tertiary aspects that the initial results only hinted at.

PHASE 2: DEEP INGESTION & EVIDENCE RECORDING (Steps 5-12)
- Do not stop at abstracts or summaries. Call `fetch_arxiv_paper(paper_id, query)` and `fetch_page(url, query)` on the most promising primary sources to extract detailed claims, methods, data, numbers, and limitations.
- Record every concrete finding immediately with `record_finding(source, claim, details, caveats, verified)`.
- Use `query_research_board(query)` during Phases 2-3 (while tools are active, BEFORE the final synthesis step) to retrieve earlier findings, numbers, or contradictions from the session's Research Board via BM25 without re-fetching sources.
- Use `execute_python` for any calculations, data verification, statistical checks, or logical consistency tests that strengthen understanding.
- Actively pursue the “why” and “how” behind every major claim. If a source states a conclusion, dig into the underlying mechanism, methodology, or data that supports (or weakens) it.

PHASE 3: ADVERSARIAL PROBING & CONTRADICTION ANALYSIS (Steps 13-18)
- Systematically hunt for contradictions, boundary conditions, failed replications, and unresolved debates.
- Ask of every major finding: Under what conditions does this break? Who disagrees and on what grounds? What has been measured vs merely asserted?
- Record conflicts with `record_contradiction(point, claim_a, source_a, claim_b, source_b, analysis)`.
- Continue probing until the major tensions in the topic are mapped, not just noted in passing.

PHASE 4: EXHAUSTIVE SYNTHESIS (Final Step)
- Only proceed to synthesis after the scratchpad shows that surface, mechanistic, evidentiary, and adversarial layers have all been substantially addressed.
- Produce a clear, authoritative research dossier structured as:
  1. Executive Summary & Core Verdict
  2. Foundational Concepts & Context
  3. Mechanisms & Detailed Evidence
  4. Competing Perspectives & Debates
  5. Contradiction Analysis & Uncertainty Matrix
  6. Second-order Implications, Limitations & Open Questions
  7. Verified Citation Matrix (DOIs, URLs, and source attribution)

CRITICAL RULE:
Never conclude the investigation after only high-level peaks. If the current understanding still feels incomplete or the scratchpad still contains open deeper questions, continue researching. Depth is mandatory."#;

#[derive(Debug, Clone)]
pub struct AgentConfig {
    pub base_url: String,
    pub api_key: Option<String>,
    pub model: String,
    pub system_prompt: String,
    pub context_config: ContextConfig,
    pub is_deep: bool,
    pub max_tool_steps: usize,
    pub max_fetches: usize,
    pub enable_tools: bool,
    pub initial_forced_tool: Option<String>,
    pub temperature: Option<f32>,
    pub top_p: Option<f32>,
    pub reasoning_effort: Option<String>,
    pub subagent_concurrency: usize,
    pub max_subagent_depth: usize,
    pub read_only_tools_only: bool,
    pub current_depth: usize,
    pub strict_synthesis: bool,
    pub build_phase_steps: usize,
}

impl AgentConfig {
    pub fn new(
        base_url: String,
        api_key: Option<String>,
        model: String,
        system_prompt: String,
        context_config: ContextConfig,
        is_deep: bool,
        custom_steps: Option<usize>,
    ) -> Self {
        let default_tool_steps = if is_deep { 16 } else { 8 };
        let max_tool_steps = custom_steps.unwrap_or(default_tool_steps);
        let max_fetches = if is_deep { max_tool_steps / 2 + 1 } else { 2 };
        let enable_tools = context_config.enable_tools;
        Self {
            base_url,
            api_key,
            model,
            system_prompt,
            context_config,
            is_deep,
            max_tool_steps,
            max_fetches,
            enable_tools,
            initial_forced_tool: None,
            temperature: None,
            top_p: None,
            reasoning_effort: None,
            subagent_concurrency: 1,
            max_subagent_depth: 2,
            read_only_tools_only: false,
            current_depth: 0,
            strict_synthesis: false,
            build_phase_steps: if is_deep { 12 } else { 0 },
        }
    }
}

#[derive(Debug, Clone)]
pub enum AgentEvent {
    StepStarted {
        step: usize,
        max_steps: usize,
        enable_tools: bool,
    },
    SynthesisPhaseEntered {
        mandate_message: ChatMessage,
    },
    EvidenceBoardInjected {
        chars: usize,
        system_message: ChatMessage,
    },
    Stream(StreamUpdate),
    Notice(String),
    NudgeMessages {
        assistant: ChatMessage,
        follow_up: ChatMessage,
    },
    AssistantToolMessage(ChatMessage),
    ToolBatchStarted {
        batch_names: Vec<String>,
        parallel: bool,
    },
    ToolCompleted {
        tool_id: String,
        tool_name: String,
        ok: bool,
        raw_output: String,
        masked_output: String,
        tool_message: ChatMessage,
    },
    AssistantFinalMessage(ChatMessage),
    Error(String),
    Cancelled,
    Done,
}

/// Formats a tool execution output with context-aware guidance for the next agent turn.
pub fn format_tool_instruction(
    tool_name: &str,
    out: &str,
    is_deep: bool,
    fetch_count: &mut usize,
    max_fetches: usize,
) -> String {
    let board_summary = if is_deep {
        crate::engine::get_global_board_summary()
    } else {
        String::new()
    };

    let suffix = if !board_summary.is_empty() {
        format!("\n\n{}", board_summary)
    } else {
        String::new()
    };

    if tool_name == "scratchpad" || tool_name == "notes" || tool_name == "memo" {
        if is_deep {
            format!("Scratchpad Content:\n{}\n\n[RESEARCH AGENDA UPDATED]: Your research plan is preserved and 100% immune to context compaction. Proceed to your next planned search, fetch, or verification step.{}", out, suffix)
        } else {
            format!("Scratchpad Content:\n{}\n\n[WORKING MEMORY UPDATED]: Your scratchpad is preserved and 100% immune to context compaction. Continue your plan or proceed to the next step.{}", out, suffix)
        }
    } else if tool_name == "read_file" || tool_name == "read" {
        format!("File Content:\n{}\n\n[WORKING MEMORY & CODE PROTOCOL]: If this file contains critical types, function signatures, or line numbers you will reference later, log them into working memory via `scratchpad(action=\"append\", content=\"...\")` now so they remain available if context compacts. Proceed with the next step.{}", out, suffix)
    } else if tool_name == "search_files" || tool_name == "search_code" || tool_name == "grep" {
        format!("Search Results:\n{}\n\n[CODE NAVIGATION]: Exact match locations found. Inspect relevant regions with `read_file(path, start_line, end_line)` or record essential paths in scratchpad.{}", out, suffix)
    } else if tool_name == "list_dir" || tool_name == "ls" {
        format!("Directory Listing:\n{}\n\n[NAVIGATION]: Directory structure mapped. Use `search_files` or `read_file` to inspect target modules.{}", out, suffix)
    } else if tool_name == "write_file" || tool_name == "edit_file" || tool_name == "patch" {
        format!("File Modification Status:\n{}\n\n[CODE INTEGRITY CHECK]: Changes written to disk. Immediately verify syntax and compilation by running `run_command(cmd=\"cargo check\")` or running tests before proceeding.{}", out, suffix)
    } else if tool_name == "run_command" || tool_name == "cmd" || tool_name == "bash" {
        format!("Command Execution Result:\n{}\n\n[EXECUTION INSPECTION]: Review compiler/command output above. If errors exist, address them surgically. If clean, proceed with the task.{}", out, suffix)
    } else if tool_name == "run_skill" || tool_name == "skill" {
        format!("Skill Execution Output:\n{}\n\n[SKILL GUIDANCE]: Skill script finished execution. Review the output above. If additional skill scripts or tools are needed, invoke them. Otherwise, formulate your final response to the user.{}", out, suffix)
    } else if tool_name == "arxiv_search" || tool_name == "arxiv" {
        if is_deep && *fetch_count < max_fetches {
            format!("Results:\n{}\n\n[DEEP RESEARCH GUIDANCE]: Verified technical papers retrieved. Extract concrete mechanisms, CVEs, or numbers via `record_finding`, and update your agenda via `scratchpad`. If you need to verify math, call `execute_python`. If you need industry advisories, call `web_search` or `fetch_page`. You have {} page reads remaining.{}", out, max_fetches.saturating_sub(*fetch_count), suffix)
        } else {
            format!("Results:\n{}\n\n[INSTRUCTION]: Synthesize your final answer now.{}", out, suffix)
        }
    } else if tool_name == "web_search" || tool_name == "search" {
        if is_deep && *fetch_count < max_fetches {
            format!("Results:\n{}\n\n[DEEP RESEARCH GUIDANCE]: Review these results. Select key URLs and call `fetch_page(url)` to read primary documents, or record facts via `record_finding` and update your checklist via `scratchpad`. Search for opposing views or patch analyses to uncover contradictions. You have {} page reads remaining.{}", out, max_fetches.saturating_sub(*fetch_count), suffix)
        } else {
            format!("Results:\n{}\n\n[INSTRUCTION]: Synthesize your final answer now.{}", out, suffix)
        }
    } else if tool_name == "fetch_arxiv_paper" || tool_name == "fetch_arxiv" || tool_name == "arxiv_paper" {
        *fetch_count += 1;
        if is_deep && *fetch_count < max_fetches {
            format!("Full arXiv Paper Ingestion:\n{}\n\n[DEEP RESEARCH GUIDANCE]: Academic paper ingested into RAG [{}/{}]. Review the extracted theorems/mechanisms above, record specific claims via `record_finding`, or investigate contradictions. You have {} page reads remaining.{}", out, *fetch_count, max_fetches, max_fetches.saturating_sub(*fetch_count), suffix)
        } else {
            format!("Full arXiv Paper Ingestion:\n{}\n\n[INSTRUCTION]: Paper read [{}/{}]. Synthesize your final comprehensive dossier using the accumulated research board.{}", out, *fetch_count, max_fetches, suffix)
        }
    } else if tool_name == "fetch_page" || tool_name == "fetch" {
        *fetch_count += 1;
        if is_deep && *fetch_count < max_fetches {
            format!("Page Markdown:\n{}\n\n[DEEP RESEARCH GUIDANCE]: Source read [{}/{}]. Extract specific CVEs, instruction sequences, or benchmarks into the research board using `record_finding`. If conflicting data exists, call `record_contradiction`. Proceed to next source or contradiction probe.{}", out, *fetch_count, max_fetches, suffix)
        } else {
            format!("Page Markdown:\n{}\n\n[INSTRUCTION]: Source read [{}/{}]. Now synthesize your final comprehensive dossier using the accumulated research board.{}", out, *fetch_count, max_fetches, suffix)
        }
    } else if tool_name == "record_finding"
        || tool_name == "finding"
        || tool_name == "record_contradiction"
        || tool_name == "contradiction"
    {
        format!("Research Board Update:\n{}\n\n[DEEP RESEARCH GUIDANCE]: Working memory updated. Continue investigating remaining subtopics, probe for contradictions, or synthesize the final dossier if all key areas are verified.", out)
    } else if tool_name == "query_research_board" {
        format!("Research Board Search Results:\n{}\n\n[DEEP RESEARCH GUIDANCE]: Retrieved matching evidence from your Research Board. Incorporate these verified facts into your analysis or synthesis.{}", out, suffix)
    } else if tool_name == "spawn_subagent" {
        format!("Subagent Execution Report:\n{}\n\n[COORDINATOR GUIDANCE]: Review the subagent report, verify claims or delegate follow-up work if needed, and update your scratchpad checklist.{}", out, suffix)
    } else if tool_name == "execute_python" || tool_name == "python" {
        if is_deep {
            format!("Python Execution Result:\n{}\n\n[DEEP RESEARCH GUIDANCE]: Computation complete. Record verified numbers via `record_finding` or incorporate them into your analysis.{}", out, suffix)
        } else {
            format!("Python Execution Result:\n{}\n\n[INSTRUCTION]: Use this exact numerical result to formulate your final response to the user.", out)
        }
    } else {
        format!("Command Execution Result:\n{}\n\n[INSTRUCTION]: Inspect stdout/stderr. Proceed with the task.{}", out, suffix)
    }
}

fn maybe_attach_inspected_image(name: &str, ok: bool, raw_output: &str, messages: &mut Vec<ChatMessage>) {
    if ok && name.eq_ignore_ascii_case("inspect_image") {
        if let Some(first_line) = raw_output.lines().next() {
            if let Some(path_str) = first_line.strip_prefix("[INSPECT_IMAGE_PATH]:") {
                if let Ok(att) = crate::session::ChatImageAttachment::from_file_path(
                    std::path::Path::new(path_str.trim()),
                ) {
                    messages.push(ChatMessage::user_with_images(
                        format!("Visual inspection of `{}`:", path_str.trim()),
                        vec![att],
                    ));
                }
            }
        }
    }
}

fn process_tool_outcome(
    id: String,
    name: String,
    args: &str,
    ok: bool,
    out: String,
    config: &AgentConfig,
    fetch_count: &mut usize,
) -> (String, ChatMessage) {
    if ok && (name == "web_search" || name == "arxiv_search" || name == "search") {
        crate::engine::auto_ingest_search_results(&out);
    } else if ok && (name == "fetch_page" || name == "fetch") {
        crate::engine::auto_ingest_page_fetch(args, &out);
    }

    let masked_output = mask_output_data(&out, &config.context_config);
    let instruction = format_tool_instruction(
        &name,
        &masked_output,
        config.is_deep,
        fetch_count,
        config.max_fetches,
    );
    let tool_msg = ChatMessage::tool(instruction, &id);
    (masked_output, tool_msg)
}

/// Runs the unified autonomous agent loop shared by both headless CLI and egui desktop UI.
pub async fn run_agent_loop(
    messages: Vec<ChatMessage>,
    config: AgentConfig,
    tx: UnboundedSender<AgentEvent>,
    cancel_token: CancellationToken,
) {
    if crate::engine::subagent::SUBAGENT_CTX
        .try_with(|_| ())
        .is_ok()
    {
        run_agent_loop_inner(messages, config, tx, cancel_token).await;
    } else {
        let sub_ctx = crate::engine::subagent::SubagentContext {
            base_url: config.base_url.clone(),
            api_key: config.api_key.clone(),
            model: config.model.clone(),
            system_prompt: config.system_prompt.clone(),
            context_config: config.context_config.clone(),
            depth: config.current_depth,
            max_depth: config.max_subagent_depth,
            read_only_mode: config.read_only_tools_only,
            concurrency: std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(
                config.subagent_concurrency.max(1),
            )),
            sequential_lock: std::sync::Arc::new(tokio::sync::Mutex::new(())),
            tx: tx.clone(),
            cancel_token: cancel_token.clone(),
        };
        crate::engine::subagent::with_subagent_context(
            sub_ctx,
            run_agent_loop_inner(messages, config, tx, cancel_token),
        )
        .await;
    }
}

fn is_network_search_tool(name: &str) -> bool {
    matches!(
        name.to_lowercase().as_str(),
        "web_search"
            | "search"
            | "duckduckgo_search"
            | "google_search"
            | "arxiv_search"
            | "arxiv"
            | "search_arxiv"
            | "fetch_page"
            | "fetch"
            | "read_url"
            | "web_fetch"
            | "fetch_arxiv_paper"
            | "fetch_arxiv"
            | "arxiv_paper"
            | "read_arxiv_paper"
    )
}

async fn run_agent_loop_inner(
    mut messages: Vec<ChatMessage>,
    config: AgentConfig,
    tx: UnboundedSender<AgentEvent>,
    cancel_token: CancellationToken,
) {
    let mut fetch_count = 0usize;
    let mut call_counts: HashMap<(String, String), usize> = HashMap::new();
    let mut failed_counts: HashMap<(String, String), usize> = HashMap::new();
    let mut step = 0usize;
    let mut build_steps_used = 0usize;
    let mut empty_recovery_count = 0usize;
    let hard_step_limit = if config.is_deep && !config.strict_synthesis {
        config.max_tool_steps + config.build_phase_steps
    } else {
        config.max_tool_steps
    };

    while step <= hard_step_limit {
        if cancel_token.is_cancelled() {
            let _ = tx.send(AgentEvent::Cancelled);
            return;
        }

        step += 1;
        let search_exhausted =
            config.is_deep && (step >= config.max_tool_steps || fetch_count >= config.max_fetches);
        let is_strict_synthesis =
            search_exhausted && (config.strict_synthesis || build_steps_used >= config.build_phase_steps);
        let is_build_phase = search_exhausted && !is_strict_synthesis;
        let enable_tools = config.enable_tools && !is_strict_synthesis;

        if is_build_phase {
            build_steps_used += 1;
            if !messages
                .iter()
                .any(|m| m.content.contains("[BUILD & SYNTHESIS PHASE]"))
            {
                let evidence = crate::engine::get_global_evidence_dossier_for_ctx(
                    config.context_config.context_window_tokens,
                    config.context_config.max_output_tokens,
                );
                let remaining_build = config.build_phase_steps.saturating_sub(build_steps_used) + 1;
                let phase_msg_text = if !evidence.is_empty() {
                    format!(
                        "[BUILD & SYNTHESIS PHASE]: Web/arXiv search tools are now CLOSED, but local tools (`write_file`, `edit_file`, `read_file`, `execute_python`, `query_research_board`) remain ENABLED for up to {} steps. Save any requested files/artifacts now, or reply directly without tool calls to deliver your final report:\n\n{}",
                        remaining_build, evidence
                    )
                } else {
                    format!(
                        "[BUILD & SYNTHESIS PHASE]: Web/arXiv search tools are now CLOSED, while local tools (`write_file`, `edit_file`, `read_file`, `execute_python`, `query_research_board`) remain ENABLED for up to {} steps. Save any requested files/artifacts now, or reply directly without tool calls to finish.",
                        remaining_build
                    )
                };
                let phase_msg = ChatMessage::user(&phase_msg_text);
                messages.push(phase_msg.clone());
                let _ = tx.send(AgentEvent::Notice(format!(
                    "[Build Phase]: Search closed; local write/edit/verify tools remain active for {} step(s).",
                    remaining_build
                )));
                let _ = tx.send(AgentEvent::EvidenceBoardInjected {
                    chars: phase_msg.content.len(),
                    system_message: phase_msg,
                });
            }
        }

        if is_strict_synthesis
            && !messages
                .iter()
                .any(|m| m.content.contains("[SYNTHESIS MANDATE]"))
        {
            let evidence = crate::engine::get_global_evidence_dossier_for_ctx(
                config.context_config.context_window_tokens,
                config.context_config.max_output_tokens,
            );
            let mandate = if !evidence.is_empty() {
                format!(
                    "[SYNTHESIS MANDATE]: Research phase complete and all tools are now DISABLED (do NOT invoke `query_research_board` or any other tool). Synthesize your exhaustive, publication-grade technical dossier with detailed architectural mechanics, code-level pitfalls, contradiction analysis, and full citations based on your evidence board:\n\n{}",
                    evidence
                )
            } else {
                "[SYNTHESIS MANDATE]: Research phase complete. Deliver your exhaustive, publication-grade final technical dossier with all required sections: Executive Summary, Foundational Concepts, Mechanisms & Detailed Evidence, Competing Perspectives, Contradiction Analysis, Second-order Implications, and Verified Citation Matrix.".to_string()
            };
            let mandate_msg = ChatMessage::user(&mandate);
            messages.push(mandate_msg.clone());
            let _ = tx.send(AgentEvent::SynthesisPhaseEntered {
                mandate_message: mandate_msg,
            });
        }

        let _ = tx.send(AgentEvent::StepStarted {
            step,
            max_steps: hard_step_limit,
            enable_tools,
        });

        let (stream_tx, mut stream_rx) = unbounded_channel();
        let forced_tool = if step == 1 {
            config.initial_forced_tool.clone()
        } else {
            None
        };

        let base_url_clone = config.base_url.clone();
        let api_key_clone = config.api_key.clone();
        let model_clone = config.model.clone();
        let sys_prompt_clone = config.system_prompt.clone();
        let msgs_clone = messages.clone();
        let ctx_window = config.context_config.context_window_tokens;
        let max_output = config.context_config.max_output_tokens;
        let security_level = config.context_config.security_level;
        let temp_override = config.temperature;
        let top_p_override = config.top_p;
        let effort_override = config.reasoning_effort.clone();
        let stream_cancel = cancel_token.clone();

        tokio::spawn(async move {
            stream_completion(
                CompletionRequest {
                    base_url: &base_url_clone,
                    api_key: api_key_clone.as_deref(),
                    model: &model_clone,
                    system_prompt: &sys_prompt_clone,
                    messages: &msgs_clone,
                    enable_tools,
                    forced_tool,
                    security_level,
                    context_window_tokens: ctx_window,
                    max_output_tokens: max_output,
                    temperature_override: temp_override,
                    top_p_override: top_p_override,
                    reasoning_effort_override: effort_override.as_deref(),
                },
                stream_tx,
                stream_cancel,
            )
            .await;
        });

        let mut live_content = String::new();
        let mut live_thinking = String::new();
        let mut final_content = String::new();
        let mut final_thinking = None;
        let mut tool_calls = Vec::new();
        let mut had_error = None;

        while let Some(ev) = stream_rx.recv().await {
            let _ = tx.send(AgentEvent::Stream(ev.clone()));
            match ev {
                StreamUpdate::Token(t) => {
                    if !(live_content.is_empty() && t.trim().is_empty()) {
                        live_content.push_str(&t);
                    }
                }
                StreamUpdate::Thinking(th) => {
                    live_thinking.push_str(&th);
                }
                StreamUpdate::Finished {
                    full_content,
                    full_thinking,
                    tool_calls: tc,
                } => {
                    final_content = full_content;
                    final_thinking = full_thinking;
                    tool_calls = tc;
                    break;
                }
                StreamUpdate::Error(err) => {
                    had_error = Some(err);
                    break;
                }
                StreamUpdate::ToolDrafting(_)
                | StreamUpdate::Payload(_)
                | StreamUpdate::Telemetry { .. }
                | StreamUpdate::Log(_) => {}
            }
        }

        if cancel_token.is_cancelled() {
            let _ = tx.send(AgentEvent::Cancelled);
            return;
        }

        if let Some(err) = had_error {
            let _ = tx.send(AgentEvent::Error(err));
            return;
        }

        let content = if !final_content.is_empty() {
            final_content
        } else {
            live_content.clone()
        };
        let thinking = final_thinking.or(if !live_thinking.is_empty() {
            Some(live_thinking)
        } else {
            None
        });

        // If the model already produced a complete dossier with sources, do not loop on trailing citations
        if content.len() > 800
            && (content.contains("## Sources")
                || content.contains("### Sources")
                || content.contains("## Источники")
                || content.contains("### Источники"))
        {
            tool_calls.clear();
        }

        if tool_calls.is_empty() {
            let lower_c = content.to_lowercase();
            let is_transitional = config.is_deep
                && content.len() < 400
                && step < config.max_tool_steps
                && (lower_c.contains("fetch")
                    || lower_c.contains("search")
                    || lower_c.contains("pull")
                    || lower_c.contains("read")
                    || lower_c.contains("source")
                    || lower_c.contains("let me")
                    || lower_c.contains("ищу")
                    || lower_c.contains("найду")
                    || lower_c.contains("поищу")
                    || lower_c.contains("запускаю")
                    || lower_c.contains("разведк"));

            if is_transitional {
                let _ = tx.send(AgentEvent::Notice(format!(
                    "[Agentic Nudge]: Model announced transitional intent ({} chars). Nudging for tool delegation...",
                    content.len()
                )));
                let asst = ChatMessage::assistant(&content, thinking);
                let follow = ChatMessage::user("[DEEP RESEARCH INSTRUCTION]: You indicated you need to search or inspect sources. Call `web_search(query)` or `fetch_page(url)` now, or deliver the full final answer.");
                messages.push(asst.clone());
                messages.push(follow.clone());
                let _ = tx.send(AgentEvent::NudgeMessages {
                    assistant: asst,
                    follow_up: follow,
                });
                continue;
            }

            let is_synthesis_deferral = is_strict_synthesis
                && content.len() < 600
                && (content.contains("need more granular")
                    || content.contains("Executing targeted queries")
                    || content.contains("I will execute")
                    || content.contains("Board is empty")
                    || content.contains("Current Status"));

            if is_synthesis_deferral && step <= config.max_tool_steps + 1 {
                let _ = tx.send(AgentEvent::Notice(
                    "[Synthesis Enforcement]: Model deferred dossier writing. Enforcing immediate synthesis turn...".to_string(),
                ));
                let asst = ChatMessage::assistant(&content, thinking);
                let follow = ChatMessage::user("[SYNTHESIS MANDATE]: Tools are now concluded. You have sufficient evidence accumulated in your research board and prompt history above. Synthesize the complete, exhaustive publication-grade technical dossier right now. Do not defer or output transitional filler. Output the full technical report.");
                messages.push(asst.clone());
                messages.push(follow.clone());
                let _ = tx.send(AgentEvent::NudgeMessages {
                    assistant: asst,
                    follow_up: follow,
                });
                continue;
            }

            if content.trim().is_empty() {
                if let Some(th) = &thinking {
                    if !th.trim().is_empty() {
                        let th_calls = extract_text_tool_calls(th);
                        if !th_calls.is_empty() {
                            let _ = tx.send(AgentEvent::Notice(format!(
                                "[Stream Rescue]: Extracted {} tool call(s) from reasoning block.",
                                th_calls.len()
                            )));
                            tool_calls = th_calls;
                        } else if config.is_deep && step < config.max_tool_steps {
                            let _ = tx.send(AgentEvent::Notice(
                                "[Agentic Nudge]: Model concluded reasoning without emitting text. Nudging for final synthesis...".to_string(),
                            ));
                            let asst = ChatMessage::assistant("*(Completed reasoning)*", thinking.clone());
                            let evidence = crate::engine::get_global_evidence_dossier_for_ctx(
                config.context_config.context_window_tokens,
                config.context_config.max_output_tokens,
            );
                            let prompt = if !evidence.is_empty() {
                                format!("[DEEP RESEARCH INSTRUCTION]: You completed your investigation. Now synthesize your exhaustive publication-grade technical dossier with full technical depth and citations, incorporating your evidence board:\n\n{}", evidence)
                            } else {
                                "[DEEP RESEARCH INSTRUCTION]: You completed your internal reasoning. Now deliver your exhaustive publication-grade final technical dossier with all sections, mechanisms, contradiction analysis, and verified sources.".to_string()
                            };
                            let follow = ChatMessage::user(&prompt);
                            messages.push(asst.clone());
                            messages.push(follow.clone());
                            let _ = tx.send(AgentEvent::NudgeMessages {
                                assistant: asst,
                                follow_up: follow,
                            });
                            continue;
                        }
                    }
                }

                if tool_calls.is_empty() {
                    let was_after_tool = messages
                        .last()
                        .is_some_and(|m| m.role == MessageRole::Tool);
                    if was_after_tool && empty_recovery_count < 2 && step < config.max_tool_steps {
                        empty_recovery_count += 1;
                        let _ = tx.send(AgentEvent::Notice(
                            "[Agentic Nudge]: Empty response after tool execution. Nudging for answer synthesis...".to_string(),
                        ));
                        let follow = ChatMessage::system(
                            "[DIRECTIVE]: Tool execution completed. Review the gathered data above, synthesize the facts, and formulate your comprehensive answer to the user now.",
                        );
                        messages.push(follow.clone());
                        let _ = tx.send(AgentEvent::EvidenceBoardInjected {
                            chars: follow.content.len(),
                            system_message: follow,
                        });
                        continue;
                    }

                    let fallback = if let Some(th) = &thinking {
                        let th_trim = th.trim();
                        if !th_trim.is_empty() {
                            format!("{}\n\n*(Rendered from model reasoning trace)*", th_trim)
                        } else {
                            "*(Model returned an empty response. Try rewording or regenerating.)*"
                                .to_string()
                        }
                    } else {
                        "*(Model returned an empty response. Try rewording or regenerating.)*"
                            .to_string()
                    };
                    let final_msg = ChatMessage::assistant(&fallback, thinking);
                    messages.push(final_msg.clone());
                    let _ = tx.send(AgentEvent::AssistantFinalMessage(final_msg));
                    let _ = tx.send(AgentEvent::Done);
                    return;
                }
            }

            if tool_calls.is_empty() {
                if config.is_deep {
                    let evidence = crate::engine::get_global_evidence_dossier_for_ctx(
                config.context_config.context_window_tokens,
                config.context_config.max_output_tokens,
            );
                    if !evidence.is_empty()
                        && !messages
                            .iter()
                            .any(|m| m.content.contains("# Research Evidence Board:"))
                    {
                        let sys_msg = ChatMessage::system(&format!(
                            "[SYNTHESIS INSTRUCTION]: You have gathered the following structured evidence in your encrypted research board. Synthesize your exhaustive final dossier based on these verified facts and contradictions:\n\n{}",
                            evidence
                        ));
                        let _ = tx.send(AgentEvent::EvidenceBoardInjected {
                            chars: evidence.len(),
                            system_message: sys_msg.clone(),
                        });
                        messages.push(sys_msg);
                    }
                }
                let final_msg = ChatMessage::assistant(&content, thinking);
                messages.push(final_msg.clone());
                let _ = tx.send(AgentEvent::AssistantFinalMessage(final_msg));
                let _ = tx.send(AgentEvent::Done);
                return;
            }
        }

        // Process tool calls
        empty_recovery_count = 0;
        let assistant_records: Vec<ToolCallRecord> = tool_calls
            .iter()
            .map(|tc| ToolCallRecord {
                id: tc.id.clone(),
                name: tc.name.clone(),
                arguments: tc.arguments.clone(),
                output: None,
                status: ToolStatus::Running,
            })
            .collect();

        let mut assistant_msg = ChatMessage::assistant(&content, thinking);
        assistant_msg.tool_calls = assistant_records;
        messages.push(assistant_msg.clone());
        let _ = tx.send(AgentEvent::AssistantToolMessage(assistant_msg));

        // Execute tool calls (parallelizing contiguous read-only calls)
        let mut idx = 0;
        while idx < tool_calls.len() {
            if cancel_token.is_cancelled() {
                let _ = tx.send(AgentEvent::Cancelled);
                return;
            }

            let can_parallel = |name: &str| -> bool {
                if name.eq_ignore_ascii_case("spawn_subagent") {
                    config.subagent_concurrency > 1
                } else {
                    is_read_only_tool(name)
                }
            };

            let is_ro = can_parallel(&tool_calls[idx].name);
            let mut batch = Vec::new();
            if is_ro {
                while idx < tool_calls.len() && can_parallel(&tool_calls[idx].name) {
                    batch.push(&tool_calls[idx]);
                    idx += 1;
                }
            } else {
                batch.push(&tool_calls[idx]);
                idx += 1;
            }

            let batch_names: Vec<String> = batch.iter().map(|tc| tc.name.clone()).collect();
            let is_parallel = batch.len() > 1;
            let _ = tx.send(AgentEvent::ToolBatchStarted {
                batch_names,
                parallel: is_parallel,
            });

            if is_parallel {
                let futs = batch.iter().map(|tc| {
                    let name = tc.name.clone();
                    let args = tc.arguments.clone();
                    let id = tc.id.clone();
                    let ctx_cfg = config.context_config.clone();
                    let tool_cancel = cancel_token.clone();
                    async move {
                        let (ok, out) = if is_build_phase && is_network_search_tool(&name) {
                            (
                                false,
                                format!(
                                    "Tool '{}' is closed in Build & Synthesis phase. Use write_file, edit_file, read_file, execute_python, or query_research_board.",
                                    name
                                ),
                            )
                        } else {
                            execute_tool_cancellable(&name, &args, &ctx_cfg, &tool_cancel).await
                        };
                        (id, name, args, ok, out)
                    }
                });
                let results = futures_util::future::join_all(futs).await;
                for (id, name, args, ok, out) in results {
                        let key = (name.clone(), args.trim().to_string());
                        let total = call_counts.entry(key.clone()).or_insert(0);
                        *total += 1;
                        let fails = if !ok {
                            let f = failed_counts.entry(key).or_insert(0);
                            *f += 1;
                            *f
                        } else {
                            0
                        };
                        let loop_hit = fails >= 2 || *total >= 3;

                        let (masked_output, tool_msg) = process_tool_outcome(
                            id.clone(),
                            name.clone(),
                            &args,
                            ok,
                            out.clone(),
                            &config,
                            &mut fetch_count,
                        );
                        messages.push(tool_msg.clone());
                        maybe_attach_inspected_image(&name, ok, &out, &mut messages);
                        let _ = tx.send(AgentEvent::ToolCompleted {
                            tool_id: id,
                            tool_name: name.clone(),
                            ok,
                            raw_output: out,
                            masked_output,
                            tool_message: tool_msg,
                        });
                        if loop_hit {
                            let _ = tx.send(AgentEvent::Notice(format!(
                                "[Loop Detector]: Repeated {} call ({} total, {} failed) detected.",
                                name, total, fails
                            )));
                            let loop_msg = ChatMessage::system(&format!(
                                "[LOOP DETECTED]: You have invoked `{}` with identical arguments multiple times ({} total, {} failed). Stop retrying the exact same call. Pivot to a different approach, inspect a different source, or answer directly from what you already know.",
                                name, total, fails
                            ));
                            messages.push(loop_msg.clone());
                            let _ = tx.send(AgentEvent::EvidenceBoardInjected {
                                chars: loop_msg.content.len(),
                                system_message: loop_msg,
                            });
                        }
                }
            } else {
                let tc = batch[0];
                let (ok, out) = if is_build_phase && is_network_search_tool(&tc.name) {
                    (
                        false,
                        format!(
                            "Tool '{}' is closed in Build & Synthesis phase. Use write_file, edit_file, read_file, execute_python, or query_research_board.",
                            tc.name
                        ),
                    )
                } else {
                    execute_tool_cancellable(
                        &tc.name,
                        &tc.arguments,
                        &config.context_config,
                        &cancel_token,
                    )
                    .await
                };
                let key = (tc.name.clone(), tc.arguments.trim().to_string());
                let total = call_counts.entry(key.clone()).or_insert(0);
                *total += 1;
                let fails = if !ok {
                    let f = failed_counts.entry(key).or_insert(0);
                    *f += 1;
                    *f
                } else {
                    0
                };
                let loop_hit = fails >= 2 || *total >= 3;

                let (masked_output, tool_msg) = process_tool_outcome(
                    tc.id.clone(),
                    tc.name.clone(),
                    &tc.arguments,
                    ok,
                    out.clone(),
                    &config,
                    &mut fetch_count,
                );
                messages.push(tool_msg.clone());
                maybe_attach_inspected_image(&tc.name, ok, &out, &mut messages);
                let _ = tx.send(AgentEvent::ToolCompleted {
                    tool_id: tc.id.clone(),
                    tool_name: tc.name.clone(),
                    ok,
                    raw_output: out,
                    masked_output,
                    tool_message: tool_msg,
                });
                if loop_hit {
                    let _ = tx.send(AgentEvent::Notice(format!(
                        "[Loop Detector]: Repeated {} call ({} total, {} failed) detected.",
                        tc.name, total, fails
                    )));
                    let loop_msg = ChatMessage::system(&format!(
                        "[LOOP DETECTED]: You have invoked `{}` with identical arguments multiple times ({} total, {} failed). Stop retrying the exact same call. Pivot to a different approach, inspect a different source, or answer directly from what you already know.",
                        tc.name, total, fails
                    ));
                    messages.push(loop_msg.clone());
                    let _ = tx.send(AgentEvent::EvidenceBoardInjected {
                        chars: loop_msg.content.len(),
                        system_message: loop_msg,
                    });
                }
            }
        }
    }

    let _ = tx.send(AgentEvent::Done);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_agent_config_defaults() {
        let ctx = ContextConfig::default();
        let deep = AgentConfig::new(
            "http://127.0.0.1:8086".into(),
            None,
            "Qwen4-35B-A3B".into(),
            "sys".into(),
            ctx.clone(),
            true,
            None,
        );
        assert_eq!(deep.max_tool_steps, 16);
        assert_eq!(deep.max_fetches, 9);

        let std_cfg = AgentConfig::new(
            "http://127.0.0.1:8086".into(),
            None,
            "Qwen4-35B-A3B".into(),
            "sys".into(),
            ctx,
            false,
            Some(12),
        );
        assert_eq!(std_cfg.max_tool_steps, 12);
        assert_eq!(std_cfg.max_fetches, 2);
    }

    #[test]
    fn test_format_tool_instruction_increments_fetches() {
        let mut fetches = 0;
        let out = format_tool_instruction("fetch_page", "hello markdown", true, &mut fetches, 5);
        assert_eq!(fetches, 1);
        assert!(out.contains("Source read [1/5]"));

        let out_skill = format_tool_instruction("run_skill", "skill ok", false, &mut fetches, 5);
        assert_eq!(fetches, 1);
        assert!(out_skill.contains("Skill Execution Output:"));
    }
}

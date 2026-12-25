use crate::engine::{
    execute_tool, fetch_available_models, run_agent_loop, AgentConfig, AgentEvent, StreamUpdate,
    DEEP_RESEARCH_DIRECTIVE,
};
use crate::runtime_env::{build_configured_system_prompt, mask_output_data};
use crate::session::{ChatMessage, ContextConfig, SecurityLevel};
use tokio::sync::mpsc::unbounded_channel;
use tokio_util::sync::CancellationToken;

pub async fn run_headless(args: Vec<String>) {
    let mut prompt_arg: Option<String> = None;
    let mut deep_arg: Option<String> = None;
    let mut eval_arg: Option<String> = None;
    let mut model_arg: Option<String> = None;
    let mut url_arg: Option<String> = None;
    let mut ctx_arg: Option<usize> = None;
    let mut max_tokens_arg: Option<usize> = None;
    let mut steps_arg: Option<usize> = None;
    let mut effort_arg: Option<String> = None;
    let mut out_arg: Option<String> = None;
    let mut parallel_agents: usize = 1;
    let mut persistent = false;
    let mut strict_synthesis = false;
    let mut verbose = false;
    let mut test_tools = false;
    let mut no_tools = false;
    let mut security_level = SecurityLevel::Unrestricted;
    let mut stealth = false;
    let mut workspace_arg: Option<String> = None;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--no-tools" => {
                no_tools = true;
            }
            "--stealth" => {
                stealth = true;
            }
            "--workspace" | "-w" => {
                if i + 1 < args.len() {
                    workspace_arg = Some(args[i + 1].clone());
                    i += 1;
                }
            }
            "--security" | "--sandbox" => {
                if i + 1 < args.len() {
                    if let Some(lvl) = SecurityLevel::from_str_lossy(&args[i + 1]) {
                        security_level = lvl;
                    } else {
                        eprintln!(
                            "Unknown security level '{}'. Use: unrestricted, workspace, readonly.",
                            args[i + 1]
                        );
                        return;
                    }
                    i += 1;
                }
            }
            "--persistent" => {
                persistent = true;
            }
            "--strict-synthesis" => {
                strict_synthesis = true;
            }
            "--parallel-agents" => {
                if i + 1 < args.len() {
                    if let Ok(n) = args[i + 1].parse::<usize>() {
                        parallel_agents = n.max(1);
                    }
                    i += 1;
                }
            }
            "--verbose" | "-v" => {
                verbose = true;
            }
            "--test-tools" | "-t" => {
                test_tools = true;
            }
            "--url" | "-u" => {
                if i + 1 < args.len() {
                    url_arg = Some(args[i + 1].clone());
                    i += 1;
                }
            }
            "--steps" | "-s" => {
                if i + 1 < args.len() {
                    if let Ok(st) = args[i + 1].parse::<usize>() {
                        steps_arg = Some(st);
                    }
                    i += 1;
                }
            }
            "--ctx" | "-c" | "--context" => {
                if i + 1 < args.len() {
                    if let Ok(c) = args[i + 1].parse::<usize>() {
                        ctx_arg = Some(c);
                    }
                    i += 1;
                }
            }
            "--max-tokens" | "--max-output" => {
                if i + 1 < args.len() {
                    if let Ok(m) = args[i + 1].parse::<usize>() {
                        max_tokens_arg = Some(m);
                    }
                    i += 1;
                }
            }
            "--prompt" | "-p" => {
                if i + 1 < args.len() {
                    prompt_arg = Some(args[i + 1].clone());
                    i += 1;
                }
            }
            "--deep" | "-d" => {
                if i + 1 < args.len() {
                    deep_arg = Some(args[i + 1].clone());
                    i += 1;
                }
            }
            "--eval" | "-e" => {
                if i + 1 < args.len() {
                    eval_arg = Some(args[i + 1].clone());
                    i += 1;
                }
            }
            "--model" | "-m" => {
                if i + 1 < args.len() {
                    model_arg = Some(args[i + 1].clone());
                    i += 1;
                }
            }
            "--effort" => {
                if i + 1 < args.len() {
                    effort_arg = Some(args[i + 1].clone());
                    i += 1;
                }
            }
            "--out" | "-o" => {
                if i + 1 < args.len() {
                    out_arg = Some(args[i + 1].clone());
                    i += 1;
                }
            }
            "--help" | "-h" => {
                print_help();
                return;
            }
            _ => {}
        }
        i += 1;
    }

    if test_tools {
        run_tool_diagnostics(url_arg.as_deref()).await;
        return;
    }

    if let Some(code) = eval_arg {
        println!("=== Direct Python Eval ===");
        println!("Code:\n{}", code);
        let (ok, out) = execute_tool("execute_python", &format!("{{\"code\": {:?}}}", code)).await;
        println!("Status: {}", if ok { "SUCCESS" } else { "FAILED" });
        println!("Output:\n{}", out);
        return;
    }

    let is_deep = deep_arg.is_some();
    let topic_or_prompt = deep_arg.or(prompt_arg);

    if let Some(user_query) = topic_or_prompt {
        run_agent_session(
            &user_query,
            is_deep,
            model_arg.as_deref(),
            url_arg.as_deref(),
            ctx_arg,
            max_tokens_arg,
            steps_arg,
            effort_arg.as_deref(),
            out_arg.as_deref(),
            persistent,
            parallel_agents,
            strict_synthesis,
            verbose,
            no_tools,
            security_level,
            stealth,
            workspace_arg.as_deref(),
        )
        .await;
    } else {
        print_help();
    }
}

pub fn print_help() {
    let bin_name = std::env::args()
        .next()
        .unwrap_or_else(|| "silo".to_string());
    let bin_basename = std::path::Path::new(&bin_name)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("silo");

    println!("⚡ Silo v0.2.2 — Privacy-First Local AI Workbench & Autonomous Research Agent");
    println!();
    println!("USAGE:");
    println!("    {bin_basename} [OPTIONS]");
    println!("    {bin_basename} --deep <QUERY> [OPTIONS]");
    println!("    {bin_basename} --prompt <PROMPT> [OPTIONS]");
    println!("    {bin_basename} --eval <PYTHON_CODE>");
    println!("    {bin_basename} --test-tools [OPTIONS]");
    println!("    {bin_basename} --mcp");
    println!();
    println!("EXECUTION MODES:");
    println!("    (no flags)                Launch the native desktop workbench (egui GUI)");
    println!("    -d, --deep <QUERY>        Autonomous multi-step deep research investigation");
    println!(
        "                              Runs hypothesis tracking, persistent scratchpad agenda,"
    );
    println!(
        "                              parallel web & arXiv search, sandboxed Python calculations,"
    );
    println!("                              adversarial contradiction probing, and final report synthesis.");
    println!(
        "    -p, --prompt <PROMPT>     Run single/multi-turn agent execution with tool support"
    );
    println!("    -e, --eval <CODE>         Directly evaluate Python code in Silo's sandboxed environment");
    println!("    -t, --test-tools          Run full diagnostic smoke-tests on all local tools & XML parser");
    println!("    --mcp                     Start Silo as a Model Context Protocol (MCP) server over stdio");
    println!();
    println!("OPTIONS & TUNING:");
    println!("    -u, --url <URL>           LLM server endpoint (e.g. http://127.0.0.1:8085 or http://127.0.0.1:11434)");
    println!("                              Defaults to server_url in ~/.silo/config.json");
    println!("    -m, --model <NAME>        Model ID override (e.g. 'Inkling-2-Mini', 'qwen2.5-coder:32b')");
    println!(
        "                              Auto-detects currently loaded model on server if omitted"
    );
    println!("    -s, --steps <N>           Max agent tool-iteration steps (default: 16 for deep, 8 for prompt)");
    println!("    -c, --ctx, --context <N>  Context window limit in tokens (default: 16384)");
    println!("    --max-tokens <N>          Max output tokens per turn (default: half of ctx, 4096..32768; clamped dynamically)");
    println!("    --effort <LEVEL>          Reasoning effort override: off, low, high, xhigh");
    println!("    --security <LEVEL>        Sandbox security level: unrestricted (default), workspace, readonly");
    println!("    -w, --workspace <DIR>     Explicit workspace directory (defaults to current working dir)");
    println!("    --stealth                 Mask host username/HOME/CWD in prompts and tool I/O (/home/developer)");
    println!("    --persistent              Manager/Worker/Verifier persistent loop until checklist is verified");
    println!("    --parallel-agents <N>     Max concurrent subagents (default: 1 sequential, auto-fallback on slot error)");
    println!("    --strict-synthesis        Legacy --deep behavior: disable all tools immediately on synthesis phase");
    println!("    -o, --out <FILE>          Write clean final Markdown report to FILE");
    println!("    -v, --verbose             Print real-time stream telemetry (TTFT, TPS, prompt/completion tokens)");
    println!(
        "    --no-tools                Disable tool execution (pure text generation / completion)"
    );
    println!("    -h, --help                Show this detailed help manual and exit");
    println!();
    println!("BUILT-IN AGENT TOOLS:");
    println!(
        "    • scratchpad              Compaction-immune working memory & hypothesis checklist"
    );
    println!("    • web_search              Web search (DuckDuckGo, local SearXNG :8888 / SILO_SEARXNG_URL, Wikipedia)");
    println!("    • fetch_page              HTML-to-Markdown & BM25 RAG distillation (with curl fallback)");
    println!("    • arxiv_search            Academic paper discovery on arXiv");
    println!(
        "    • fetch_arxiv_paper       Full-text arXiv paper retrieval into local BM25 RAG index"
    );
    println!("    • execute_python          Local Python REPL for math, simulations, and data verification");
    println!("    • run_command             Sandboxed local shell execution (cargo, git, etc.)");
    println!("    • read_file / write_file  Workspace file inspection and safe atomic edits");
    println!("    • edit_file / patch       Targeted search-and-replace code editing");
    println!(
        "    • list_dir / search_files Workspace navigation and recursive grep/pattern discovery"
    );
    println!(
        "    • record_finding          Encrypted Research Board ledger for facts, CVEs & numbers"
    );
    println!("    • record_contradiction    Structured conflict & dialectic matrix tracking");
    println!("    • query_research_board    BM25 search over recorded findings, contradictions & gaps");
    println!("    • spawn_subagent          Delegate an isolated task to a worker/coder/verifier subagent");
    println!();
    println!("EXAMPLES:");
    println!("    # 1. Launch privacy-first desktop UI (default):");
    println!("    {bin_basename}");
    println!();
    println!("    # 2. Run deep research with SearXNG/web + Markdown export:");
    println!("    {bin_basename} --deep \"Stateful DPI evasion mechanisms\" --url http://127.0.0.1:8086 --ctx 32768 --effort high -o report.md -v");
    println!();
    println!("    # 3. Persistent Manager + Coder/Verifier subagents:");
    println!("    {bin_basename} --persistent -p \"Build and test an INI parser crate in /tmp/ini\" --url http://127.0.0.1:8086 --ctx 32768 -v");
    println!();
    println!("    # 4. Code review / audit turn with tools:");
    println!("    {bin_basename} --prompt \"Audit src/engine/mod.rs for memory safety and lock contention\" -v");
    println!();
    println!("    # 5. Immediate Python numerical verification:");
    println!("    {bin_basename} --eval \"import math; print('BDP:', 1e9 * 0.05 / 8 / 1024 / 1024, 'MB')\"");
    println!();
    println!("    # 6. Run tool diagnostics smoke test:");
    println!("    {bin_basename} --test-tools --url http://127.0.0.1:8086");
    println!();
    println!("    # 7. Start MCP stdio server for Claude / external agents:");
    println!("    {bin_basename} --mcp");
    println!();
    println!("ENVIRONMENT VARIABLES:");
    println!("    SILO_SEARXNG_URL          Optional SearXNG endpoint (defaults to probing http://127.0.0.1:8888)");
    println!();
    println!("CONFIGURATION & VAULT PATHS:");
    println!("    Config:  ~/.silo/config.json");
    println!("    Vault:   ~/.silo/silo.key (AES-256-GCM hardware/OS key)");
    println!("    Storage: ~/.silo/sessions/ (encrypted session snapshots)");
}

pub async fn run_tool_diagnostics(server_url_override: Option<&str>) {
    let config = crate::app::AppConfig::load();
    let base_url_str = server_url_override
        .map(|s| s.to_string())
        .unwrap_or_else(|| {
            if config.server_url.is_empty() {
                "http://127.0.0.1:11434".to_string()
            } else {
                config.server_url.clone()
            }
        });
    let base_url = base_url_str.trim_end_matches('/');

    println!("==================================================");
    println!("       SILO — TOOL & PARSER DIAGNOSTICS SUITE     ");
    println!("==================================================");

    // 1. Inference Server Connectivity & Models
    print!("[1/7] Checking Inference Server ({})... ", base_url);
    let models = fetch_available_models(base_url, None).await;
    if models.is_empty() {
        println!("FAIL! (No models detected or server not running)");
    } else {
        println!("OK! Found {} models:", models.len());
        for m in &models {
            println!("      • {} (loaded: {})", m.id, m.is_loaded);
        }
    }

    // 2. Python Execution
    print!("[2/7] Testing Python execution ('execute_python')... ");
    let (ok, out) = execute_tool("execute_python", "{\"code\": \"print(2**64 - 1)\"}").await;
    if ok && out.contains("18446744073709551615") {
        println!("OK! Result: {}", out.trim());
    } else {
        println!("FAIL! (ok={}, output={})", ok, out);
    }

    // 3. Shell Command Execution
    print!("[3/7] Testing Shell execution ('run_command')... ");
    let (ok, out) = execute_tool("run_command", "{\"cmd\": \"echo Silo_Host_OK\"}").await;
    if ok && out.contains("Silo_Host_OK") {
        println!("OK! Output: {}", out.trim());
    } else {
        println!("FAIL! (ok={}, output={})", ok, out);
    }

    // 4. Web Search
    print!("[4/7] Testing Web Search ('web_search')... ");
    let (ok, out) = execute_tool("web_search", "{\"query\": \"Rust programming language\"}").await;
    if ok && out.starts_with('[') && out.len() > 20 {
        let count = out.matches("\"url\"").count();
        println!("OK! Found {} search results.", count);
    } else {
        println!("FAIL! (ok={}, output={})", ok, out);
    }

    // 5. Web Scout Fetch
    print!("[5/7] Testing Web Scout Fetch ('fetch_page')... ");
    let (ok, out) = execute_tool(
        "fetch_page",
        "{\"url\": \"https://en.wikipedia.org/wiki/Rust_(programming_language)\"}",
    )
    .await;
    if ok && out.len() > 100 {
        println!("OK! Fetched {} chars of markdown.", out.len());
    } else {
        println!("FAIL! (ok={}, output={})", ok, out);
    }

    // 6. FS Tools Verification
    print!("[6/9] Testing FS Tools ('write_file', 'read_file', 'list_dir', 'search_files')... ");
    let test_path = "target/fs_tool_test.txt";
    let test_content = "line one\nline two with KEYWORD\nline three\nline four";
    let (w_ok, _) = execute_tool(
        "write_file",
        &format!(
            "{{\"path\": {:?}, \"content\": {:?}}}",
            test_path, test_content
        ),
    )
    .await;
    let (r_ok, r_out) = execute_tool(
        "read_file",
        &format!(
            "{{\"path\": {:?}, \"start_line\": 2, \"end_line\": 3}}",
            test_path
        ),
    )
    .await;
    let (l_ok, l_out) = execute_tool("list_dir", "{\"path\": \"target\", \"depth\": 1}").await;
    let (s_ok, s_out) = execute_tool(
        "search_files",
        &format!("{{\"pattern\": \"KEYWORD\", \"path\": {:?}}}", test_path),
    )
    .await;
    let _ = std::fs::remove_file(test_path);

    if w_ok
        && r_ok
        && r_out.contains("2: line two")
        && l_ok
        && l_out.contains("[FILE]")
        && s_ok
        && s_out.contains("KEYWORD")
    {
        println!("OK! All 4 FS tools passed with line slicing and search.");
    } else {
        println!(
            "FAIL! (w_ok={}, r_ok={}, l_ok={}, s_ok={})",
            w_ok, r_ok, l_ok, s_ok
        );
    }

    // 7. Tool Tag Extraction Tests
    print!("[7/9] Testing Tool Tag Extraction Formats... ");
    let sample_text = r#"
Some preliminary thought here.
<tool_call>
{"name": "web_search", "arguments": "{\"query\": \"test tag\"}"}
</tool_call>
"#;
    let extracted = crate::engine::extract_text_tool_calls(sample_text);
    if extracted.len() == 1 && extracted[0].name == "web_search" {
        println!(
            "OK! Extracted: {} with query: {}",
            extracted[0].name, extracted[0].arguments
        );
    } else {
        println!("FAIL! Extracted {} calls", extracted.len());
    }

    // 8. Tool Function Call Paren Syntax Tests
    print!("[8/9] Testing Function-Call Paren Parsing (e.g. read_file(path=...))... ");
    let paren_call_text = r#"<tool_call>
<function=read_file(path: "src/main.rs", start_line: 10, end_line: 25)
</parameter>
</function>
</tool_call>"#;
    let extracted_paren = crate::engine::extract_text_tool_calls(paren_call_text);
    if extracted_paren.len() == 1
        && extracted_paren[0].name == "read_file"
        && extracted_paren[0].arguments.contains("\"start_line\":10")
    {
        println!(
            "OK! Parsed paren call into JSON: {}",
            extracted_paren[0].arguments
        );
    } else {
        println!(
            "FAIL! (len={}, args={:?})",
            extracted_paren.len(),
            extracted_paren.first().map(|x| &x.arguments)
        );
    }

    // 9. Context Spoofing & Output Sanitizer Tests
    print!("[9/9] Testing Context Spoofing & Output Sanitizer... ");
    let mut spoof_config = ContextConfig::default();
    spoof_config.spoof_os = "linux".to_string();
    spoof_config.spoof_cwd = "/srv/isolated_app".to_string();
    spoof_config.spoof_user_home = "/home/developer".to_string();
    spoof_config.spoof_datetime = "Monday, Jan 1, 2024, 00:00:00 UTC".to_string();

    let spoofed_prompt = build_configured_system_prompt(&spoof_config);
    let passes_prompt = spoofed_prompt.contains("OS: linux")
        && spoofed_prompt.contains("/srv/isolated_app")
        && spoofed_prompt.contains("/home/developer")
        && spoofed_prompt.contains("Monday, Jan 1, 2024");

    let disabled_config = ContextConfig {
        enable_system_prompt: false,
        ..Default::default()
    };
    let passes_disabled = build_configured_system_prompt(&disabled_config).is_empty();

    let real_home = if std::env::consts::OS == "windows" {
        std::env::var("USERPROFILE").unwrap_or_else(|_| "C:\\Users\\User".to_string())
    } else {
        std::env::var("HOME").unwrap_or_else(|_| "/home/user".to_string())
    };
    let raw_tool_log = format!(
        "User directory: {}\nFile at {}/project.txt",
        real_home, real_home
    );
    let sanitized_log = mask_output_data(&raw_tool_log, &spoof_config);
    let passes_mask =
        !sanitized_log.contains(&real_home) && sanitized_log.contains("/home/developer");

    if passes_prompt && passes_disabled && passes_mask {
        println!("OK! Prompt spoofing, total disabling, and path sanitizing verified.");
    } else {
        println!(
            "FAIL! (passes_prompt={}, passes_disabled={}, passes_mask={})",
            passes_prompt, passes_disabled, passes_mask
        );
    }

    println!("==================================================");
    println!("  Diagnostics Completed. Ready for Headless Run.  ");
    println!("==================================================");
}

pub async fn run_agent_session(
    query: &str,
    is_deep: bool,
    model_override: Option<&str>,
    server_url_override: Option<&str>,
    ctx_override: Option<usize>,
    max_tokens_override: Option<usize>,
    custom_steps: Option<usize>,
    effort_override: Option<&str>,
    out_path: Option<&str>,
    persistent: bool,
    parallel_agents: usize,
    strict_synthesis: bool,
    verbose: bool,
    no_tools: bool,
    security_level: SecurityLevel,
    stealth: bool,
    workspace_override: Option<&str>,
) {
    let ctx_window = ctx_override.unwrap_or(16384);
    let max_output = max_tokens_override
        .unwrap_or_else(|| (ctx_window / 2).clamp(4096, 32768))
        .min(ctx_window.saturating_sub(1024).max(1024));
    let config = crate::app::AppConfig::load();
    let base_url_str = server_url_override
        .map(|s| s.to_string())
        .unwrap_or_else(|| {
            if config.server_url.is_empty() {
                "http://127.0.0.1:11434".to_string()
            } else {
                config.server_url.clone()
            }
        });
    let base_url = base_url_str.trim_end_matches('/').to_string();

    // Detect model
    let model = if let Some(m) = model_override {
        m.to_string()
    } else if !config.selected_model.is_empty() {
        config.selected_model.clone()
    } else {
        let models = fetch_available_models(&base_url, None).await;
        if let Some(loaded) = models.iter().find(|m| m.is_loaded) {
            loaded.id.clone()
        } else if let Some(omni) = models
            .iter()
            .find(|m| m.id.to_lowercase().contains("omnicoder"))
        {
            omni.id.clone()
        } else if let Some(first) = models.first() {
            first.id.clone()
        } else {
            "omnicoder:latest".to_string()
        }
    };

    println!("==================================================");
    println!("  Silo Headless Session");
    println!(
        "  Mode:  {}",
        if persistent {
            "🧠 PERSISTENT MANAGER + SUBAGENTS"
        } else if is_deep {
            "🔬 DEEP RESEARCH"
        } else {
            "💬 STANDARD CHAT"
        }
    );
    println!("  Model: {}", model);
    println!(
        "  Security: {}{}",
        security_level.label(),
        if stealth { " (stealth paths)" } else { "" }
    );
    println!("  Query: {}", query);
    println!("==================================================");

    let mut ctx_cfg = ContextConfig::default();
    ctx_cfg.context_window_tokens = ctx_window;
    ctx_cfg.max_output_tokens = max_output;
    ctx_cfg.enable_tools = !no_tools;
    ctx_cfg.security_level = security_level;
    if let Some(ws) = workspace_override {
        ctx_cfg.workspace_dir = ws.to_string();
    }
    if stealth {
        ctx_cfg.spoof_cwd = "/home/developer/workspace".to_string();
        ctx_cfg.spoof_user_home = "/home/developer".to_string();
        ctx_cfg.mask_tool_outputs = true;
    }

    let mut messages: Vec<ChatMessage> = Vec::new();
    let system_prompt = build_configured_system_prompt(&ctx_cfg);

    if is_deep {
        crate::engine::init_global_research_board(query);
        messages.push(ChatMessage::system(DEEP_RESEARCH_DIRECTIVE));
    }
    messages.push(ChatMessage::user(query));

    let mut agent_cfg = AgentConfig::new(
        base_url,
        None,
        model,
        system_prompt,
        ctx_cfg,
        is_deep,
        custom_steps,
    );
    agent_cfg.reasoning_effort = effort_override.map(|s| s.to_string());
    agent_cfg.subagent_concurrency = parallel_agents.max(1);
    agent_cfg.strict_synthesis = strict_synthesis;
    let lower_q = query.to_lowercase();
    agent_cfg.initial_forced_tool = if lower_q.starts_with("/calc") {
        Some("execute_python".to_string())
    } else if lower_q.starts_with("/run") {
        Some("run_command".to_string())
    } else {
        None
    };

    let (tx, mut rx) = unbounded_channel();
    let cancel_token = CancellationToken::new();

    let query_owned = query.to_string();
    tokio::spawn(async move {
        if persistent {
            crate::engine::run_persistent_loop(&query_owned, agent_cfg, 4, tx, cancel_token).await;
        } else {
            run_agent_loop(messages, agent_cfg, tx, cancel_token).await;
        }
    });

    let mut live_content = String::new();
    let mut live_thinking = String::new();
    let mut thinking_open = false;
    while let Some(ev) = rx.recv().await {
        match ev {
            AgentEvent::SynthesisPhaseEntered { .. } => {
                println!(
                    "\n--- [Final Synthesis Phase] Research phase complete. Disabling tools and commanding exhaustive technical dossier... ---"
                );
            }
            AgentEvent::StepStarted {
                step,
                max_steps,
                enable_tools,
            } => {
                live_content.clear();
                live_thinking.clear();
                thinking_open = false;
                println!(
                    "\n--- [Step {}/{}] Generating completion from model (tools: {})... ---",
                    step, max_steps, enable_tools
                );
            }
            AgentEvent::Stream(su) => match su {
                StreamUpdate::Thinking(t) => {
                    if !(live_thinking.is_empty() && t.trim().is_empty()) {
                        if verbose {
                            if !thinking_open {
                                println!("\n[Thinking]:");
                                thinking_open = true;
                            }
                            print!("{}", t);
                            use std::io::Write;
                            let _ = std::io::stdout().flush();
                        }
                        live_thinking.push_str(&t);
                    }
                }
                StreamUpdate::Token(t) => {
                    if !(live_content.is_empty() && t.trim().is_empty()) {
                        if thinking_open {
                            println!("\n--- End Thinking ---\n");
                            thinking_open = false;
                        }
                        print!("{}", t);
                        use std::io::Write;
                        let _ = std::io::stdout().flush();
                        live_content.push_str(&t);
                    }
                }
                StreamUpdate::Telemetry {
                    ttft_ms,
                    tps,
                    prompt_tokens,
                    completion_tokens,
                } => {
                    eprintln!(
                        "\n📊 [Silo Telemetry] TTFT: {} ms | TPS: {:.2} tok/s | Prompt tok: {} | Completion tok: {}",
                        ttft_ms,
                        tps,
                        prompt_tokens
                            .map(|x| x.to_string())
                            .unwrap_or_else(|| "N/A".to_string()),
                        completion_tokens
                            .map(|x| x.to_string())
                            .unwrap_or_else(|| "N/A".to_string())
                    );
                }
                StreamUpdate::Log(l) => {
                    if verbose {
                        eprintln!("[LOG] {}", l);
                    }
                }
                StreamUpdate::Finished {
                    full_content,
                    full_thinking,
                    ..
                } => {
                    if thinking_open {
                        println!("\n--- End Thinking ---");
                        thinking_open = false;
                    }
                    if !live_content.is_empty() && full_content.len() > live_content.len() {
                        print!("{}", &full_content[live_content.len()..]);
                        use std::io::Write;
                        let _ = std::io::stdout().flush();
                    } else if live_content.is_empty() && !full_content.is_empty() {
                        println!("{}", full_content);
                    }
                    if let Some(ref th) = full_thinking {
                        if !th.is_empty() {
                            if verbose && live_thinking.is_empty() {
                                println!(
                                    "\n[Thinking ({} chars)]:\n{}\n--- End Thinking ---",
                                    th.len(),
                                    th
                                );
                            } else if !verbose {
                                println!("\n[Thinking completed: {} chars]", th.len());
                            }
                        }
                    }
                }
                StreamUpdate::ToolDrafting(_)
                | StreamUpdate::Payload(_)
                | StreamUpdate::Error(_) => {}
            },
            AgentEvent::Notice(msg) => {
                println!("\n{}", msg);
            }
            AgentEvent::NudgeMessages { .. } => {}
            AgentEvent::EvidenceBoardInjected { chars, .. } => {
                println!(
                    "\n[Evidence Board Ingestion]: Injecting {} chars of accumulated research board into final synthesis turn...",
                    chars
                );
            }
            AgentEvent::AssistantToolMessage(msg) => {
                println!("\n⚡ Model issued {} tool call(s):", msg.tool_calls.len());
                for tc in &msg.tool_calls {
                    println!("  • Tool: {} | Args: {}", tc.name, tc.arguments);
                }
            }
            AgentEvent::ToolBatchStarted {
                batch_names,
                parallel,
            } => {
                if parallel {
                    println!("\nExecuting {} tools in parallel...", batch_names.len());
                } else if let Some(name) = batch_names.first() {
                    println!("\nExecuting tool [{}]...", name);
                }
            }
            AgentEvent::ToolCompleted {
                tool_name,
                ok,
                raw_output,
                ..
            } => {
                println!(
                    "Tool [{}] -> {}: ({} chars output)",
                    tool_name,
                    if ok { "SUCCESS" } else { "FAILED" },
                    raw_output.len()
                );
            }
            AgentEvent::AssistantFinalMessage(msg) => {
                if let Some(path) = out_path {
                    let p = std::path::Path::new(path);
                    if let Some(parent) = p.parent() {
                        if !parent.as_os_str().is_empty() {
                            let _ = std::fs::create_dir_all(parent);
                        }
                    }
                    match std::fs::write(p, &msg.content) {
                        Ok(_) => println!("\n📄 Saved final Markdown report to: {}", path),
                        Err(e) => eprintln!("\n⚠️ Failed to write report to {}: {}", path, e),
                    }
                }
                println!("\n=== Final Response Completed ===");
            }
            AgentEvent::Error(err) => {
                eprintln!("\n⚠️ Generation error: {}", err);
                break;
            }
            AgentEvent::Cancelled | AgentEvent::Done => {
                break;
            }
        }
    }
}

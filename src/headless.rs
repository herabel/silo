use crate::engine::{
    apply_session_event, execute_agent_session, execute_tool, fetch_available_models,
    open_auto_session_manager, parse_slash_command, resolve_api_key, resolve_model,
    resolve_server_url, sync_active_session_image, AgentConfig, AgentEvent, StreamUpdate,
    DEEP_RESEARCH_DIRECTIVE,
};
use crate::runtime_env::{build_configured_system_prompt, mask_output_data};
use crate::session::{ChatImageAttachment, ChatMessage, ContextConfig, SecurityLevel, Session};
use std::io::{IsTerminal, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tokio::sync::mpsc::unbounded_channel;
use tokio_util::sync::CancellationToken;

pub const EXIT_OK: i32 = 0;
pub const EXIT_ERROR: i32 = 1;
pub const EXIT_USAGE: i32 = 2;
pub const EXIT_TIMEOUT: i32 = 124;
pub const EXIT_INTERRUPTED: i32 = 130;

#[derive(Debug, Clone, Default)]
pub struct HeadlessOptions {
    pub prompt: Option<String>,
    pub prompt_file: Option<String>,
    pub deep: Option<String>,
    pub eval: Option<String>,
    pub model: Option<String>,
    pub url: Option<String>,
    pub api_key: Option<String>,
    pub ctx: Option<usize>,
    pub max_tokens: Option<usize>,
    pub steps: Option<usize>,
    pub effort: Option<String>,
    pub out_path: Option<String>,
    pub parallel_agents: usize,
    pub persistent: bool,
    pub strict_synthesis: bool,
    pub verbose: bool,
    pub quiet: bool,
    pub json_output: bool,
    pub test_tools: bool,
    pub no_tools: bool,
    pub security_level: SecurityLevel,
    pub stealth: bool,
    pub workspace: Option<String>,
    pub timeout_secs: Option<u64>,
    pub images: Vec<String>,
    pub save_session: bool,
    pub resume_session: Option<String>,
    pub list_sessions: bool,
    pub show_help: bool,
}

/// Returns true if any CLI argument should trigger headless execution instead of the GUI.
pub fn is_headless_invocation(args: &[String]) -> bool {
    args.iter().skip(1).any(|a| {
        let flag = a.split('=').next().unwrap_or(a);
        matches!(
            flag,
            "--headless"
                | "--test-tools"
                | "-t"
                | "--prompt"
                | "-p"
                | "--prompt-file"
                | "--deep"
                | "-d"
                | "--eval"
                | "-e"
                | "--resume"
                | "--list-sessions"
        )
    })
}

/// Parses CLI arguments (starting with argv[0] binary name).
pub fn parse_headless_args(args: &[String]) -> Result<HeadlessOptions, String> {
    let mut opts = HeadlessOptions {
        parallel_agents: 1,
        security_level: SecurityLevel::Unrestricted,
        ..Default::default()
    };

    let mut i = 1; // skip argv[0]
    while i < args.len() {
        let raw = &args[i];
        let (flag, inline_val) = match raw.split_once('=') {
            Some((k, v)) if k.starts_with('-') => (k, Some(v)),
            _ => (raw.as_str(), None),
        };

        let mut take_val = |flag_name: &str| -> Result<String, String> {
            if let Some(v) = inline_val {
                Ok(v.to_string())
            } else if i + 1 < args.len() {
                i += 1;
                Ok(args[i].clone())
            } else {
                Err(format!("Missing value for '{}'", flag_name))
            }
        };

        match flag {
            "--headless" => {}
            "--no-tools" => opts.no_tools = true,
            "--stealth" => opts.stealth = true,
            "--persistent" => opts.persistent = true,
            "--strict-synthesis" => opts.strict_synthesis = true,
            "--verbose" | "-v" => opts.verbose = true,
            "--quiet" | "-q" => opts.quiet = true,
            "--json" | "--jsonl" => opts.json_output = true,
            "--test-tools" | "-t" => opts.test_tools = true,
            "--save-session" => opts.save_session = true,
            "--list-sessions" => opts.list_sessions = true,
            "--help" | "-h" | "help" => opts.show_help = true,
            "--workspace" | "-w" => opts.workspace = Some(take_val(flag)?),
            "--url" | "-u" => opts.url = Some(take_val(flag)?),
            "--api-key" => opts.api_key = Some(take_val(flag)?),
            "--model" | "-m" => opts.model = Some(take_val(flag)?),
            "--prompt" | "-p" => opts.prompt = Some(take_val(flag)?),
            "--prompt-file" => opts.prompt_file = Some(take_val(flag)?),
            "--deep" | "-d" => opts.deep = Some(take_val(flag)?),
            "--eval" | "-e" => opts.eval = Some(take_val(flag)?),
            "--out" | "-o" => opts.out_path = Some(take_val(flag)?),
            "--resume" => opts.resume_session = Some(take_val(flag)?),
            "--image" => opts.images.push(take_val(flag)?),
            "--effort" => {
                let val = take_val(flag)?.to_lowercase();
                if !matches!(val.as_str(), "off" | "low" | "high" | "xhigh") {
                    return Err(format!(
                        "Unknown effort level '{}'. Use: off, low, high, xhigh.",
                        val
                    ));
                }
                opts.effort = Some(val);
            }
            "--security" | "--sandbox" => {
                let val = take_val(flag)?;
                if let Some(lvl) = SecurityLevel::from_str_lossy(&val) {
                    opts.security_level = lvl;
                } else {
                    return Err(format!(
                        "Unknown security level '{}'. Use: unrestricted, workspace, readonly.",
                        val
                    ));
                }
            }
            "--parallel-agents" => {
                let val = take_val(flag)?;
                let n = val
                    .parse::<usize>()
                    .map_err(|_| format!("Invalid integer for '{}': '{}'", flag, val))?;
                opts.parallel_agents = n.max(1);
            }
            "--steps" | "-s" => {
                let val = take_val(flag)?;
                let n = val
                    .parse::<usize>()
                    .map_err(|_| format!("Invalid integer for '{}': '{}'", flag, val))?;
                opts.steps = Some(n);
            }
            "--ctx" | "-c" | "--context" => {
                let val = take_val(flag)?;
                let n = val
                    .parse::<usize>()
                    .map_err(|_| format!("Invalid integer for '{}': '{}'", flag, val))?;
                opts.ctx = Some(n);
            }
            "--max-tokens" | "--max-output" => {
                let val = take_val(flag)?;
                let n = val
                    .parse::<usize>()
                    .map_err(|_| format!("Invalid integer for '{}': '{}'", flag, val))?;
                opts.max_tokens = Some(n);
            }
            "--timeout" => {
                let val = take_val(flag)?;
                let n = val
                    .parse::<u64>()
                    .map_err(|_| format!("Invalid seconds for '{}': '{}'", flag, val))?;
                if n == 0 {
                    return Err("--timeout must be greater than 0 seconds".to_string());
                }
                opts.timeout_secs = Some(n);
            }
            other => {
                return Err(format!(
                    "Unknown argument '{}'. Run with --help for usage.",
                    other
                ));
            }
        }
        i += 1;
    }

    Ok(opts)
}

/// Computes the unprinted UTF-8 suffix of `full_content` relative to `live_content` safely.
fn unprinted_utf8_tail<'a>(live_content: &str, full_content: &'a str) -> Option<&'a str> {
    if live_content.is_empty() {
        return if full_content.is_empty() {
            None
        } else {
            Some(full_content)
        };
    }
    if let Some(rest) = full_content.strip_prefix(live_content) {
        return if rest.is_empty() { None } else { Some(rest) };
    }
    if full_content.len() > live_content.len() && full_content.is_char_boundary(live_content.len())
    {
        let rest = &full_content[live_content.len()..];
        if !rest.is_empty() {
            return Some(rest);
        }
    }
    None
}

fn emit_json_line(value: &serde_json::Value) {
    if let Ok(line) = serde_json::to_string(value) {
        println!("{}", line);
        let _ = std::io::stdout().flush();
    }
}

pub async fn run_headless(args: Vec<String>) -> i32 {
    let opts = match parse_headless_args(&args) {
        Ok(o) => o,
        Err(err) => {
            eprintln!("Error: {}", err);
            return EXIT_USAGE;
        }
    };

    if opts.show_help {
        print_help();
        return EXIT_OK;
    }

    if opts.list_sessions {
        return run_list_sessions(opts.json_output);
    }

    if opts.test_tools {
        return run_tool_diagnostics(opts.url.as_deref(), opts.api_key.as_deref()).await;
    }

    if let Some(code) = opts.eval {
        let payload = serde_json::json!({ "code": code }).to_string();
        let (ok, out) = execute_tool("execute_python", &payload).await;
        if opts.json_output {
            emit_json_line(&serde_json::json!({
                "type": "eval",
                "ok": ok,
                "output": out,
            }));
        } else {
            if !opts.quiet {
                eprintln!("=== Direct Python Eval ===");
                eprintln!("Status: {}", if ok { "SUCCESS" } else { "FAILED" });
            }
            print!("{}", out);
            if !out.ends_with('\n') {
                println!();
            }
        }
        return if ok { EXIT_OK } else { EXIT_ERROR };
    }

    // Resolve prompt from --deep / --prompt / --prompt-file / piped stdin
    let is_deep = opts.deep.is_some();
    let mut query = opts.deep.clone().or_else(|| opts.prompt.clone());

    if let Some(ref pfile) = opts.prompt_file {
        match std::fs::read_to_string(pfile) {
            Ok(file_text) => {
                query = Some(match query {
                    Some(existing) if !existing.trim().is_empty() && existing.trim() != "-" => {
                        format!("{}\n\n---\n\n{}", existing, file_text)
                    }
                    _ => file_text,
                });
            }
            Err(e) => {
                eprintln!("Error reading --prompt-file '{}': {}", pfile, e);
                return EXIT_ERROR;
            }
        }
    }

    let wants_stdin_explicit = query.as_deref().map(str::trim) == Some("-");
    let stdin_is_piped = !std::io::stdin().is_terminal();
    if wants_stdin_explicit || stdin_is_piped {
        let mut stdin_buf = String::new();
        if let Err(e) = std::io::stdin().read_to_string(&mut stdin_buf) {
            eprintln!("Error reading stdin: {}", e);
            return EXIT_ERROR;
        }
        let stdin_trimmed = stdin_buf.trim();
        if !stdin_trimmed.is_empty() {
            query = Some(match query {
                Some(ref existing) if existing.trim() != "-" && !existing.trim().is_empty() => {
                    format!("{}\n\n---\n\n{}", existing, stdin_trimmed)
                }
                _ => stdin_trimmed.to_string(),
            });
        } else if wants_stdin_explicit {
            eprintln!("Error: '-' specified for prompt, but stdin was empty.");
            return EXIT_USAGE;
        }
    }

    let Some(user_query) = query.filter(|q| !q.trim().is_empty()) else {
        print_help();
        return EXIT_USAGE;
    };

    run_agent_session(&user_query, is_deep, &opts).await
}

fn run_list_sessions(json_output: bool) -> i32 {
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let (mgr, _key) = open_auto_session_manager(cwd);
    let sessions = mgr.load_all_sessions();

    if json_output {
        let list: Vec<serde_json::Value> = sessions
            .iter()
            .map(|s| {
                serde_json::json!({
                    "id": s.id,
                    "title": s.title,
                    "model": s.active_model,
                    "messages": s.messages.len(),
                    "is_deep_research": s.is_deep_research,
                    "updated_at": s.updated_at.to_rfc3339(),
                })
            })
            .collect();
        emit_json_line(&serde_json::json!({
            "type": "sessions",
            "count": list.len(),
            "sessions": list,
        }));
    } else if sessions.is_empty() {
        println!("No saved sessions found.");
    } else {
        for s in &sessions {
            let short_id: String = s.id.chars().take(8).collect();
            println!(
                "{}  {}  ({} msgs)  {}",
                short_id,
                s.updated_at.format("%Y-%m-%d %H:%M"),
                s.messages.len(),
                s.title
            );
        }
    }
    EXIT_OK
}

pub fn print_help() {
    let bin_name = std::env::args()
        .next()
        .unwrap_or_else(|| "silo".to_string());
    let bin_basename = Path::new(&bin_name)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("silo");

    println!("Silo v0.2.2 - Privacy-First Local AI Workbench & Autonomous Research Agent");
    println!();
    println!("USAGE:");
    println!("    {bin_basename} [OPTIONS]");
    println!("    {bin_basename} --deep <QUERY> [OPTIONS]");
    println!("    {bin_basename} --prompt <PROMPT | -> [OPTIONS]");
    println!("    {bin_basename} --eval <PYTHON_CODE>");
    println!("    {bin_basename} --test-tools [OPTIONS]");
    println!("    {bin_basename} --list-sessions [--json]");
    println!("    {bin_basename} --mcp");
    println!();
    println!("EXECUTION MODES:");
    println!("    (no flags)                Launch the native desktop workbench (egui GUI)");
    println!("    -d, --deep <QUERY>        Autonomous multi-step deep research investigation");
    println!("    -p, --prompt <PROMPT>     Run agent execution with tool support (use '-' for stdin)");
    println!("    --prompt-file <PATH>      Read prompt text from a file (combinable with -p)");
    println!("    -e, --eval <CODE>         Directly evaluate Python code in Silo's sandbox");
    println!("    -t, --test-tools          Run diagnostic smoke-tests on all local tools & parser");
    println!("    --list-sessions           List encrypted vault sessions available for --resume");
    println!("    --mcp                     Start Silo as a Model Context Protocol (MCP) server over stdio");
    println!();
    println!("OPTIONS & TUNING:");
    println!("    -u, --url <URL>           LLM server endpoint (defaults to ~/.silo/config.json)");
    println!("    --api-key <KEY>           Bearer API key (or set SILO_API_KEY env var)");
    println!("    -m, --model <NAME>        Model ID override (auto-detects loaded model if omitted)");
    println!("    -s, --steps <N>           Max agent tool steps (default: 16 for deep, 8 for prompt)");
    println!("    -c, --ctx, --context <N>  Context window limit in tokens (default: 16384)");
    println!("    --max-tokens <N>          Max output tokens per turn (clamped dynamically)");
    println!("    --effort <LEVEL>          Reasoning effort override: off, low, high, xhigh");
    println!("    --security <LEVEL>        Sandbox level: unrestricted (default), workspace, readonly");
    println!("    -w, --workspace <DIR>     Explicit workspace directory (defaults to current dir)");
    println!("    --stealth                 Mask host username/HOME/CWD in prompts and tool I/O");
    println!("    --persistent              Manager/Worker/Verifier persistent loop until verified");
    println!("    --parallel-agents <N>     Max concurrent subagents (default: 1 sequential)");
    println!("    --strict-synthesis        Legacy --deep: disable all tools on synthesis phase");
    println!("    --no-tools                Disable tool execution (pure text generation)");
    println!("    --image <PATH>            Attach an image file to the user message (repeatable)");
    println!("    --save-session            Save the headless run into the encrypted .silo vault");
    println!("    --resume <ID>             Resume an existing session by ID or unique prefix");
    println!("    --timeout <SECONDS>       Abort run gracefully after N seconds (exit code 124)");
    println!("    -o, --out <FILE>          Write final Markdown response to FILE");
    println!("    -q, --quiet               Suppress progress/banners on stderr (clean stdout only)");
    println!("    --json, --jsonl           Emit structured NDJSON events to stdout");
    println!("    -v, --verbose             Stream live thinking tokens and engine logs to stderr");
    println!("    -h, --help                Show this help manual and exit");
    println!();
    println!("ENVIRONMENT VARIABLES:");
    println!("    SILO_API_KEY              Optional Bearer token for remote OpenAI-compatible hosts");
    println!("    SILO_SEARXNG_URL          Optional SearXNG endpoint (defaults to http://127.0.0.1:8888)");
    println!();
    println!("CONFIGURATION & VAULT PATHS:");
    println!("    Config:  ~/.silo/config.json");
    println!("    Vault:   ~/.silo/silo.key (ChaCha20-Poly1305 AEAD + shake-entropy)");
    println!("    Storage: ./sessions/ (encrypted .silo session snapshots)");
}

pub async fn run_tool_diagnostics(
    server_url_override: Option<&str>,
    api_key_override: Option<&str>,
) -> i32 {
    let config = crate::app::AppConfig::load();
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let (_mgr, vault_key) = open_auto_session_manager(cwd);
    let base_url = resolve_server_url(server_url_override, &config);
    let api_key = resolve_api_key(api_key_override, &config, vault_key.as_ref());

    let mut failed = 0usize;

    println!("==================================================");
    println!("       SILO - TOOL & PARSER DIAGNOSTICS SUITE     ");
    println!("==================================================");

    // 1. Inference Server Connectivity & Models
    print!("[1/9] Checking Inference Server ({})... ", base_url);
    let models = fetch_available_models(&base_url, api_key.as_deref()).await;
    if models.is_empty() {
        println!("FAIL! (No models detected or server not running)");
        failed += 1;
    } else {
        println!("OK! Found {} models:", models.len());
        for m in &models {
            println!("      • {} (loaded: {})", m.id, m.is_loaded);
        }
    }

    // 2. Python Execution
    print!("[2/9] Testing Python execution ('execute_python')... ");
    let (ok, out) = execute_tool("execute_python", "{\"code\": \"print(2**64 - 1)\"}").await;
    if ok && out.contains("18446744073709551615") {
        println!("OK! Result: {}", out.trim());
    } else {
        println!("FAIL! (ok={}, output={})", ok, out);
        failed += 1;
    }

    // 3. Shell Command Execution
    print!("[3/9] Testing Shell execution ('run_command')... ");
    let (ok, out) = execute_tool("run_command", "{\"cmd\": \"echo Silo_Host_OK\"}").await;
    if ok && out.contains("Silo_Host_OK") {
        println!("OK! Output: {}", out.trim());
    } else {
        println!("FAIL! (ok={}, output={})", ok, out);
        failed += 1;
    }

    // 4. Web Search
    print!("[4/9] Testing Web Search ('web_search')... ");
    let (ok, out) = execute_tool("web_search", "{\"query\": \"Rust programming language\"}").await;
    if ok && out.starts_with('[') && out.len() > 20 {
        let count = out.matches("\"url\"").count();
        println!("OK! Found {} search results.", count);
    } else {
        println!("FAIL! (ok={}, output={})", ok, out);
        failed += 1;
    }

    // 5. Web Scout Fetch
    print!("[5/9] Testing Web Scout Fetch ('fetch_page')... ");
    let (ok, out) = execute_tool(
        "fetch_page",
        "{\"url\": \"https://en.wikipedia.org/wiki/Rust_(programming_language)\"}",
    )
    .await;
    if ok && out.len() > 100 {
        println!("OK! Fetched {} chars of markdown.", out.len());
    } else {
        println!("FAIL! (ok={}, output={})", ok, out);
        failed += 1;
    }

    // 6. FS Tools Verification
    print!("[6/9] Testing FS Tools ('write_file', 'read_file', 'list_dir', 'search_files')... ");
    let test_path = "target/fs_tool_test.txt";
    let test_content = "line one\nline two with KEYWORD\nline three\nline four";
    let (w_ok, _) = execute_tool(
        "write_file",
        &serde_json::json!({ "path": test_path, "content": test_content }).to_string(),
    )
    .await;
    let (r_ok, r_out) = execute_tool(
        "read_file",
        &serde_json::json!({ "path": test_path, "start_line": 2, "end_line": 3 }).to_string(),
    )
    .await;
    let (l_ok, l_out) = execute_tool("list_dir", "{\"path\": \"target\", \"depth\": 1}").await;
    let (s_ok, s_out) = execute_tool(
        "search_files",
        &serde_json::json!({ "pattern": "KEYWORD", "path": test_path }).to_string(),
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
        failed += 1;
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
        failed += 1;
    }

    // 8. Tool Function Call Paren Syntax Tests
    print!("[8/9] Testing Function-Call Paren Parsing... ");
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
        failed += 1;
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
        failed += 1;
    }

    println!("==================================================");
    if failed == 0 {
        println!("  Diagnostics Passed (9/9). Ready for Headless Run.");
        EXIT_OK
    } else {
        println!("  Diagnostics Finished with {} failure(s).", failed);
        EXIT_ERROR
    }
}

pub async fn run_agent_session(query: &str, flag_is_deep: bool, opts: &HeadlessOptions) -> i32 {
    let config = crate::app::AppConfig::load();
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let (session_mgr, vault_key) = open_auto_session_manager(&cwd);

    let base_url = resolve_server_url(opts.url.as_deref(), &config);
    let api_key = resolve_api_key(opts.api_key.as_deref(), &config, vault_key.as_ref());
    let model = resolve_model(
        opts.model.as_deref(),
        &config,
        &base_url,
        api_key.as_deref(),
    )
    .await;

    // Load or create session if --resume or --save-session is active
    let persist_session = opts.save_session || opts.resume_session.is_some();
    let mut persisted_session: Option<Session> = if let Some(ref resume_id) = opts.resume_session {
        match session_mgr.load_session(resume_id) {
            Some(sess) => {
                crate::engine::set_active_scratchpad(&sess.scratchpad);
                crate::engine::restore_global_research_board(sess.research_board.clone());
                Some(sess)
            }
            None => {
                eprintln!(
                    "Error: session '{}' not found (or ambiguous prefix). Use --list-sessions to see IDs.",
                    resume_id
                );
                return EXIT_ERROR;
            }
        }
    } else if opts.save_session {
        Some(Session::new(&model))
    } else {
        None
    };

    // Load any attached --image files
    let mut attached_images = Vec::new();
    for img_path in &opts.images {
        match ChatImageAttachment::from_file_path(Path::new(img_path)) {
            Ok(att) => attached_images.push(att),
            Err(err) => {
                eprintln!("Error attaching image '{}': {}", img_path, err);
                return EXIT_ERROR;
            }
        }
    }

    let resumed_deep = persisted_session
        .as_ref()
        .is_some_and(|s| s.is_deep_research);
    let parsed = parse_slash_command(query, flag_is_deep || resumed_deep);
    let effective_deep = flag_is_deep || parsed.is_deep;

    let ctx_window = opts.ctx.unwrap_or(16384);
    let max_output = opts
        .max_tokens
        .unwrap_or_else(|| (ctx_window / 2).clamp(4096, 32768))
        .min(ctx_window.saturating_sub(1024).max(1024));

    let mut ctx_cfg = persisted_session
        .as_ref()
        .map(|s| s.context_config.clone())
        .unwrap_or_default();
    ctx_cfg.context_window_tokens = ctx_window;
    ctx_cfg.max_output_tokens = max_output;
    ctx_cfg.enable_tools = !opts.no_tools;
    ctx_cfg.security_level = opts.security_level;
    if let Some(ref ws) = opts.workspace {
        ctx_cfg.workspace_dir = ws.clone();
    }
    if opts.stealth {
        ctx_cfg.spoof_cwd = "/home/developer/workspace".to_string();
        ctx_cfg.spoof_user_home = "/home/developer".to_string();
        ctx_cfg.mask_tool_outputs = true;
    }

    let system_prompt = build_configured_system_prompt(&ctx_cfg);

    let mut messages: Vec<ChatMessage> = persisted_session
        .as_ref()
        .map(|s| s.messages.clone())
        .unwrap_or_default();

    let is_fresh_deep = effective_deep && !resumed_deep;
    if is_fresh_deep {
        crate::engine::init_global_research_board(&parsed.user_text);
        if parsed.directive.is_none() {
            messages.push(ChatMessage::system(DEEP_RESEARCH_DIRECTIVE));
        }
    }

    let final_user_text = if let Some(dir) = parsed.directive {
        format!("{}\n\n---\n\n{}", dir, parsed.user_text)
    } else {
        parsed.user_text.clone()
    };
    let user_msg = ChatMessage::user_with_images(&final_user_text, attached_images);
    messages.push(user_msg.clone());

    if let Some(ref mut sess) = persisted_session {
        sess.active_model = model.clone();
        sess.context_config = ctx_cfg.clone();
        sess.is_deep_research = effective_deep;
        sess.messages.push(user_msg);
        sess.update_title_from_first_message();
        sess.updated_at = chrono::Utc::now();
        let _ = session_mgr.save_session(sess);
    }

    // Register latest image in the in-RAM bridge for tools
    sync_active_session_image(&messages);

    let mode_label = if opts.persistent {
        "persistent"
    } else if effective_deep {
        "deep"
    } else {
        "standard"
    };

    if opts.json_output {
        emit_json_line(&serde_json::json!({
            "type": "session_start",
            "mode": mode_label,
            "model": model,
            "url": base_url,
            "security": opts.security_level.label(),
            "stealth": opts.stealth,
            "session_id": persisted_session.as_ref().map(|s| s.id.as_str()),
            "query": parsed.user_text,
        }));
    } else if !opts.quiet {
        eprintln!("==================================================");
        eprintln!("  Silo Headless Session");
        eprintln!("  Mode:     {}", mode_label);
        eprintln!("  Model:    {}", model);
        eprintln!(
            "  Security: {}{}",
            opts.security_level.label(),
            if opts.stealth { " (stealth paths)" } else { "" }
        );
        if let Some(ref sess) = persisted_session {
            eprintln!("  Session:  {}", sess.id);
        }
        eprintln!("  Query:    {}", parsed.user_text);
        eprintln!("==================================================");
    }

    let mut agent_cfg = AgentConfig::new(
        base_url,
        api_key,
        model,
        system_prompt,
        ctx_cfg,
        effective_deep,
        opts.steps,
    );
    agent_cfg.reasoning_effort = opts.effort.clone();
    agent_cfg.subagent_concurrency = opts.parallel_agents.max(1);
    agent_cfg.strict_synthesis = opts.strict_synthesis;
    agent_cfg.initial_forced_tool = parsed.forced_tool;

    let (tx, mut rx) = unbounded_channel();
    let cancel_token = CancellationToken::new();
    let interrupted = Arc::new(AtomicBool::new(false));
    let timed_out = Arc::new(AtomicBool::new(false));

    // Wire Ctrl+C to graceful cancellation
    {
        let ct = cancel_token.clone();
        let flag = interrupted.clone();
        tokio::spawn(async move {
            if tokio::signal::ctrl_c().await.is_ok() {
                flag.store(true, Ordering::SeqCst);
                ct.cancel();
            }
        });
    }

    // Wire optional --timeout to graceful cancellation
    if let Some(secs) = opts.timeout_secs {
        let ct = cancel_token.clone();
        let flag = timed_out.clone();
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_secs(secs)).await;
            if !ct.is_cancelled() {
                flag.store(true, Ordering::SeqCst);
                ct.cancel();
            }
        });
    }

    let persistent = opts.persistent;
    let query_owned = parsed.user_text.clone();
    let agent_cancel = cancel_token.clone();
    tokio::spawn(async move {
        execute_agent_session(
            messages,
            agent_cfg,
            persistent,
            Some(query_owned),
            tx,
            agent_cancel,
        )
        .await;
    });

    let mut live_content = String::new();
    let mut live_thinking = String::new();
    let mut thinking_open = false;
    let mut exit_code = EXIT_OK;
    let mut printed_any_stdout = false;

    while let Some(ev) = rx.recv().await {
        if let Some(ref mut sess) = persisted_session {
            if apply_session_event(sess, &ev) {
                sess.scratchpad = crate::engine::get_active_scratchpad();
                sess.research_board = crate::engine::snapshot_global_research_board();
                let _ = session_mgr.save_session(sess);
            }
        }

        match ev {
            AgentEvent::SynthesisPhaseEntered { .. } => {
                if opts.json_output {
                    emit_json_line(&serde_json::json!({ "type": "synthesis_phase" }));
                } else if !opts.quiet {
                    eprintln!("\n--- [Final Synthesis Phase] Research complete; synthesizing final dossier... ---");
                }
            }
            AgentEvent::StepStarted {
                step,
                max_steps,
                enable_tools,
            } => {
                live_content.clear();
                live_thinking.clear();
                thinking_open = false;
                if opts.json_output {
                    emit_json_line(&serde_json::json!({
                        "type": "step",
                        "step": step,
                        "max_steps": max_steps,
                        "enable_tools": enable_tools,
                    }));
                } else if !opts.quiet {
                    eprintln!(
                        "\n--- [Step {}/{}] Generating (tools: {}) ---",
                        step, max_steps, enable_tools
                    );
                }
            }
            AgentEvent::Stream(su) => match su {
                StreamUpdate::Thinking(t) => {
                    if !(live_thinking.is_empty() && t.trim().is_empty()) {
                        if opts.json_output {
                            if opts.verbose {
                                emit_json_line(&serde_json::json!({
                                    "type": "thinking",
                                    "text": t,
                                }));
                            }
                        } else if opts.verbose && !opts.quiet {
                            if !thinking_open {
                                eprintln!("\n[Thinking]:");
                                thinking_open = true;
                            }
                            eprint!("{}", t);
                            let _ = std::io::stderr().flush();
                        }
                        live_thinking.push_str(&t);
                    }
                }
                StreamUpdate::Token(t) => {
                    if !(live_content.is_empty() && t.trim().is_empty()) {
                        if opts.json_output {
                            emit_json_line(&serde_json::json!({
                                "type": "token",
                                "text": t,
                            }));
                        } else {
                            if thinking_open {
                                eprintln!("\n--- End Thinking ---\n");
                                thinking_open = false;
                            }
                            print!("{}", t);
                            let _ = std::io::stdout().flush();
                            printed_any_stdout = true;
                        }
                        live_content.push_str(&t);
                    }
                }
                StreamUpdate::Telemetry {
                    ttft_ms,
                    tps,
                    prompt_tokens,
                    completion_tokens,
                } => {
                    if opts.json_output {
                        emit_json_line(&serde_json::json!({
                            "type": "telemetry",
                            "ttft_ms": ttft_ms,
                            "tps": tps,
                            "prompt_tokens": prompt_tokens,
                            "completion_tokens": completion_tokens,
                        }));
                    } else if !opts.quiet {
                        eprintln!(
                            "\n[Telemetry] TTFT: {} ms | TPS: {:.2} tok/s | Prompt: {} | Completion: {}",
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
                }
                StreamUpdate::Log(l) => {
                    if opts.json_output {
                        if opts.verbose {
                            emit_json_line(&serde_json::json!({
                                "type": "log",
                                "message": l,
                            }));
                        }
                    } else if opts.verbose && !opts.quiet {
                        eprintln!("[LOG] {}", l);
                    }
                }
                StreamUpdate::Finished {
                    full_content,
                    full_thinking,
                    ..
                } => {
                    if thinking_open && !opts.json_output {
                        eprintln!("\n--- End Thinking ---");
                        thinking_open = false;
                    }
                    if !opts.json_output {
                        if let Some(tail) = unprinted_utf8_tail(&live_content, &full_content) {
                            print!("{}", tail);
                            let _ = std::io::stdout().flush();
                            printed_any_stdout = true;
                        }
                    }
                    if let Some(ref th) = full_thinking {
                        if !th.is_empty() && !opts.json_output && !opts.quiet {
                            if opts.verbose && live_thinking.is_empty() {
                                eprintln!(
                                    "\n[Thinking ({} chars)]:\n{}\n--- End Thinking ---",
                                    th.len(),
                                    th
                                );
                            } else if !opts.verbose {
                                eprintln!("\n[Thinking completed: {} chars]", th.len());
                            }
                        }
                    }
                }
                StreamUpdate::ToolDrafting(_)
                | StreamUpdate::Payload(_)
                | StreamUpdate::Error(_) => {}
            },
            AgentEvent::Notice(msg) => {
                if opts.json_output {
                    emit_json_line(&serde_json::json!({
                        "type": "notice",
                        "message": msg,
                    }));
                } else if !opts.quiet {
                    eprintln!("\n{}", msg);
                }
            }
            AgentEvent::NudgeMessages { .. } => {}
            AgentEvent::EvidenceBoardInjected { chars, .. } => {
                if opts.json_output {
                    emit_json_line(&serde_json::json!({
                        "type": "evidence_board_injected",
                        "chars": chars,
                    }));
                } else if !opts.quiet {
                    eprintln!(
                        "\n[Evidence Board]: Injecting {} chars into final synthesis turn.",
                        chars
                    );
                }
            }
            AgentEvent::AssistantToolMessage(msg) => {
                if opts.json_output {
                    let calls: Vec<serde_json::Value> = msg
                        .tool_calls
                        .iter()
                        .map(|tc| {
                            serde_json::json!({
                                "id": tc.id,
                                "name": tc.name,
                                "arguments": tc.arguments,
                            })
                        })
                        .collect();
                    emit_json_line(&serde_json::json!({
                        "type": "tool_calls",
                        "calls": calls,
                    }));
                } else if !opts.quiet {
                    eprintln!("\n[Tools] Model issued {} tool call(s):", msg.tool_calls.len());
                    for tc in &msg.tool_calls {
                        eprintln!("  • {} | {}", tc.name, tc.arguments);
                    }
                }
            }
            AgentEvent::ToolBatchStarted {
                batch_names,
                parallel,
            } => {
                if !opts.json_output && !opts.quiet {
                    if parallel {
                        eprintln!("Executing {} tools in parallel...", batch_names.len());
                    } else if let Some(name) = batch_names.first() {
                        eprintln!("Executing tool [{}]...", name);
                    }
                }
            }
            AgentEvent::ToolCompleted {
                tool_name,
                ok,
                raw_output,
                ..
            } => {
                if opts.json_output {
                    emit_json_line(&serde_json::json!({
                        "type": "tool_result",
                        "tool": tool_name,
                        "ok": ok,
                        "output_chars": raw_output.len(),
                    }));
                } else if !opts.quiet {
                    eprintln!(
                        "Tool [{}] -> {} ({} chars)",
                        tool_name,
                        if ok { "OK" } else { "FAILED" },
                        raw_output.len()
                    );
                }
            }
            AgentEvent::AssistantFinalMessage(msg) => {
                if let Some(ref path) = opts.out_path {
                    let p = Path::new(path);
                    if let Some(parent) = p.parent() {
                        if !parent.as_os_str().is_empty() {
                            let _ = std::fs::create_dir_all(parent);
                        }
                    }
                    match std::fs::write(p, &msg.content) {
                        Ok(_) => {
                            if !opts.json_output && !opts.quiet {
                                eprintln!("\nSaved final Markdown report to: {}", path);
                            }
                        }
                        Err(e) => {
                            eprintln!("\nError writing report to {}: {}", path, e);
                            exit_code = EXIT_ERROR;
                        }
                    }
                }
                if opts.json_output {
                    emit_json_line(&serde_json::json!({
                        "type": "final",
                        "content": msg.content,
                        "out_path": opts.out_path,
                    }));
                } else {
                    if printed_any_stdout && !live_content.ends_with('\n') {
                        println!();
                    }
                    if !opts.quiet {
                        eprintln!("\n=== Final Response Completed ===");
                    }
                }
            }
            AgentEvent::Error(err) => {
                exit_code = EXIT_ERROR;
                if opts.json_output {
                    emit_json_line(&serde_json::json!({
                        "type": "error",
                        "message": err,
                    }));
                } else {
                    eprintln!("\nGeneration error: {}", err);
                }
                break;
            }
            AgentEvent::Cancelled => {
                if interrupted.load(Ordering::SeqCst) {
                    exit_code = EXIT_INTERRUPTED;
                    if opts.json_output {
                        emit_json_line(&serde_json::json!({ "type": "cancelled", "reason": "sigint" }));
                    } else if !opts.quiet {
                        eprintln!("\nInterrupted (Ctrl+C).");
                    }
                } else if timed_out.load(Ordering::SeqCst) {
                    exit_code = EXIT_TIMEOUT;
                    if opts.json_output {
                        emit_json_line(&serde_json::json!({
                            "type": "timeout",
                            "seconds": opts.timeout_secs,
                        }));
                    } else {
                        eprintln!(
                            "\nTimed out after {}s.",
                            opts.timeout_secs.unwrap_or_default()
                        );
                    }
                } else {
                    exit_code = EXIT_ERROR;
                }
                break;
            }
            AgentEvent::Done => {
                if opts.json_output {
                    emit_json_line(&serde_json::json!({
                        "type": "done",
                        "exit_code": exit_code,
                        "session_id": persisted_session.as_ref().map(|s| s.id.as_str()),
                    }));
                }
                break;
            }
        }
    }

    // Final vault flush if session persistence is enabled
    if persist_session {
        if let Some(ref mut sess) = persisted_session {
            sess.scratchpad = crate::engine::get_active_scratchpad();
            sess.research_board = crate::engine::snapshot_global_research_board();
            let _ = session_mgr.save_session(sess);
        }
    }

    exit_code
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(items: &[&str]) -> Vec<String> {
        items.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn test_parse_inline_and_separate_flags() {
        let args = s(&[
            "silo",
            "--prompt=hello world",
            "--model",
            "glm-4.7-flash",
            "--ctx=32768",
            "--effort=high",
            "--timeout",
            "120",
            "--image",
            "a.png",
            "--image=b.jpg",
            "--save-session",
            "--quiet",
            "--json",
        ]);
        let opts = parse_headless_args(&args).unwrap();
        assert_eq!(opts.prompt.as_deref(), Some("hello world"));
        assert_eq!(opts.model.as_deref(), Some("glm-4.7-flash"));
        assert_eq!(opts.ctx, Some(32768));
        assert_eq!(opts.effort.as_deref(), Some("high"));
        assert_eq!(opts.timeout_secs, Some(120));
        assert_eq!(opts.images, vec!["a.png", "b.jpg"]);
        assert!(opts.save_session);
        assert!(opts.quiet);
        assert!(opts.json_output);
    }

    #[test]
    fn test_parse_rejects_unknown_flag_and_bad_values() {
        assert!(parse_headless_args(&s(&["silo", "--persistant"])).is_err());
        assert!(parse_headless_args(&s(&["silo", "--effort", "ultra"])).is_err());
        assert!(parse_headless_args(&s(&["silo", "--timeout", "0"])).is_err());
        assert!(parse_headless_args(&s(&["silo", "--ctx", "abc"])).is_err());
        assert!(parse_headless_args(&s(&["silo", "--model"])).is_err());
    }

    #[test]
    fn test_unprinted_utf8_tail_never_panics_on_cyrillic() {
        // Multi-byte UTF-8 where live_content.len() is NOT a char boundary of full_content
        let live = "Привет"; // 12 bytes
        let full = " Привет, мир!"; // byte 12 falls inside a Cyrillic char
        assert!(unprinted_utf8_tail(live, full).is_none());

        // Exact prefix match returns exact remaining slice
        let full_ok = "Привет, мир!";
        assert_eq!(unprinted_utf8_tail(live, full_ok), Some(", мир!"));
    }
}

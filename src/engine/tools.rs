use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicI64, AtomicU32, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static DDG_LAST_FAILURE: AtomicI64 = AtomicI64::new(0);
static DDG_BACKOFF_SECS: AtomicU32 = AtomicU32::new(30);

static ACTIVE_SCRATCHPAD: std::sync::RwLock<String> = std::sync::RwLock::new(String::new());

tokio::task_local! {
    static TASK_SCRATCHPAD: std::sync::Arc<std::sync::RwLock<String>>;
}

/// Run `f` with an isolated task-local scratchpad (for subagents / persistent loops).
pub async fn with_task_scratchpad<F, R>(initial: String, f: F) -> R
where
    F: std::future::Future<Output = R>,
{
    let cell = std::sync::Arc::new(std::sync::RwLock::new(initial));
    TASK_SCRATCHPAD.scope(cell, f).await
}

fn with_scratchpad_read<R>(f: impl FnOnce(&str) -> R) -> R {
    if let Ok(cell) = TASK_SCRATCHPAD.try_with(|c| c.clone()) {
        let g = cell.read().unwrap_or_else(|e| e.into_inner());
        return f(&g);
    }
    let g = ACTIVE_SCRATCHPAD.read().unwrap_or_else(|e| e.into_inner());
    f(&g)
}

fn with_scratchpad_write<R>(f: impl FnOnce(&mut String) -> R) -> R {
    if let Ok(cell) = TASK_SCRATCHPAD.try_with(|c| c.clone()) {
        let mut g = cell.write().unwrap_or_else(|e| e.into_inner());
        return f(&mut g);
    }
    let mut g = ACTIVE_SCRATCHPAD.write().unwrap_or_else(|e| e.into_inner());
    f(&mut g)
}

/// Retrieve a snapshot of the active in-RAM working memory / scratchpad.
pub fn get_active_scratchpad() -> String {
    with_scratchpad_read(|s| s.to_string())
}

/// Reset active in-RAM scratchpad.
#[allow(dead_code)]
pub fn clear_active_scratchpad() {
    with_scratchpad_write(|s| s.clear());
}

/// Replace active in-RAM scratchpad with a session's saved state.
pub fn set_active_scratchpad(content: &str) {
    with_scratchpad_write(|s| {
        *s = content.to_string();
    });
}

pub async fn run_scratchpad(action: &str, content: &str) -> (bool, String) {
    with_scratchpad_write(|buf| match action {
        "read" => {
            if buf.is_empty() {
                (true, "(Scratchpad is empty)".to_string())
            } else {
                (true, buf.clone())
            }
        }
        "append" => {
            if !buf.is_empty() && !buf.ends_with('\n') {
                buf.push('\n');
            }
            buf.push_str(content);
            (true, format!("Appended to scratchpad. Current content:\n{}", *buf))
        }
        "set" => {
            *buf = content.to_string();
            (true, format!("Scratchpad updated. Current content:\n{}", *buf))
        }
        "clear" => {
            buf.clear();
            (true, "Scratchpad cleared.".to_string())
        }
        _ => (false, format!("Unknown scratchpad action: {}", action)),
    })
}

pub fn is_ddg_available() -> bool {
    let now = match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(d) => d.as_secs() as i64,
        Err(_) => return true,
    };
    let last_fail = DDG_LAST_FAILURE.load(Ordering::Relaxed);
    if last_fail == 0 {
        return true;
    }
    let backoff = DDG_BACKOFF_SECS.load(Ordering::Relaxed) as i64;
    now.saturating_sub(last_fail) >= backoff
}

pub fn record_ddg_failure() {
    let now = match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(d) => d.as_secs() as i64,
        Err(_) => 0,
    };
    DDG_LAST_FAILURE.store(now, Ordering::Relaxed);
    let cur = DDG_BACKOFF_SECS.load(Ordering::Relaxed);
    let next = (cur * 2).clamp(30, 180);
    DDG_BACKOFF_SECS.store(next, Ordering::Relaxed);
}

pub fn record_ddg_success() {
    DDG_LAST_FAILURE.store(0, Ordering::Relaxed);
    DDG_BACKOFF_SECS.store(30, Ordering::Relaxed);
}
use std::sync::LazyLock;
use std::time::Duration;
use tokio::process::Command;
use tokio::time::timeout;

static SHARED_WEB_CLIENT: LazyLock<reqwest::Client> = LazyLock::new(|| {
    reqwest::Client::builder()
        .user_agent("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/126.0.0.0 Safari/537.36")
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(15))
        .build()
        .unwrap_or_default()
});

static SHARED_ACADEMIC_CLIENT: LazyLock<reqwest::Client> = LazyLock::new(|| {
    reqwest::Client::builder()
        .user_agent("Silo-ResearchAgent/1.0 (Desktop AI Workbench; https://github.com/herabel/silo)")
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(12))
        .build()
        .unwrap_or_default()
});

static SHARED_LOCAL_PROBE_CLIENT: LazyLock<reqwest::Client> = LazyLock::new(|| {
    reqwest::Client::builder()
        .connect_timeout(Duration::from_millis(350))
        .build()
        .unwrap_or_default()
});

const FETCH_CACHE_TTL: Duration = Duration::from_secs(300);
const FETCH_CACHE_MAX_ENTRIES: usize = 64;

static FETCH_PAGE_CACHE: LazyLock<
    std::sync::RwLock<std::collections::HashMap<String, (std::time::Instant, String)>>,
> = LazyLock::new(|| std::sync::RwLock::new(std::collections::HashMap::new()));

fn get_cached_fetch_body(url: &str) -> Option<String> {
    let cache = FETCH_PAGE_CACHE.read().ok()?;
    let (ts, body) = cache.get(url)?;
    if ts.elapsed() <= FETCH_CACHE_TTL {
        Some(body.clone())
    } else {
        None
    }
}

fn put_cached_fetch_body(url: &str, body: &str) {
    if let Ok(mut cache) = FETCH_PAGE_CACHE.write() {
        let now = std::time::Instant::now();
        cache.retain(|_, (ts, _)| now.duration_since(*ts) <= FETCH_CACHE_TTL);
        if cache.len() >= FETCH_CACHE_MAX_ENTRIES {
            if let Some(oldest_key) = cache
                .iter()
                .min_by_key(|(_, (ts, _))| *ts)
                .map(|(k, _)| k.clone())
            {
                cache.remove(&oldest_key);
            }
        }
        cache.insert(url.to_string(), (now, body.to_string()));
    }
}

pub fn find_web_scout_bin() -> Option<PathBuf> {
    // 1. Next to current executable
    if let Ok(exe_path) = std::env::current_exe() {
        if let Some(parent) = exe_path.parent() {
            let bin_exe = parent.join("web_scout.exe");
            if bin_exe.exists() {
                return Some(bin_exe);
            }
            let bin = parent.join("web_scout");
            if bin.exists() {
                return Some(bin);
            }
        }
    }

    // 2. In current working directory
    let cwd_exe = PathBuf::from("web_scout.exe");
    if cwd_exe.exists() {
        return Some(cwd_exe);
    }
    let cwd_bin = PathBuf::from("web_scout");
    if cwd_bin.exists() {
        return Some(cwd_bin);
    }

    // 3. Search system PATH
    if let Ok(paths) = std::env::var("PATH") {
        for path in std::env::split_paths(&paths) {
            #[cfg(windows)]
            {
                let candidate = path.join("web_scout.exe");
                if candidate.exists() {
                    return Some(candidate);
                }
            }
            #[cfg(not(windows))]
            {
                let candidate = path.join("web_scout");
                if candidate.exists() {
                    return Some(candidate);
                }
            }
        }
    }

    None
}

pub async fn run_python_code(code: &str) -> (bool, String) {
    let mut clean_code = code.trim().to_string();

    // Strip markdown code fences if model wrapped code in ```python ... ```
    if clean_code.starts_with("```") {
        if let Some(first_nl) = clean_code.find('\n') {
            clean_code = clean_code[first_nl + 1..].to_string();
        }
        if let Some(last_fence) = clean_code.rfind("```") {
            clean_code = clean_code[..last_fence].to_string();
        }
        clean_code = clean_code.trim().to_string();
    }

    // Strip leading "code:" or "python:" prefixes or pseudo-tags if model emitted pseudo-labels
    let lower_trim = clean_code.to_lowercase();
    if lower_trim.starts_with("code:") || lower_trim.starts_with("code :") {
        clean_code = clean_code[5..].trim().to_string();
    } else if lower_trim.starts_with("python:") || lower_trim.starts_with("python :") {
        clean_code = clean_code[7..].trim().to_string();
    } else if lower_trim.starts_with("code>") {
        clean_code = clean_code[5..].trim().to_string();
    } else if lower_trim.starts_with("python>") {
        clean_code = clean_code[7..].trim().to_string();
    }

    if let Ok(tag_re) = regex::Regex::new(r#"^(?:</?[a-zA-Z0-9_-]+[^>]*>)\s*"#) {
        clean_code = tag_re.replace(&clean_code, "").trim().to_string();
    }
    if let Ok(tag_re) = regex::Regex::new(r#"\s*</[a-zA-Z0-9_-]+>$"#) {
        clean_code = tag_re.replace(&clean_code, "").trim().to_string();
    }

    // ONLY unescape \n if the code is entirely on a single line and has literal \n
    // (Never replace \n in multiline code, as that breaks valid string literals like print("...\n...") into raw newlines!)
    if !clean_code.contains('\n') && clean_code.contains("\\n") {
        clean_code = clean_code.replace("\\r\\n", "\n").replace("\\n", "\n");
    }
    if !clean_code.contains('\t') && clean_code.contains("\\t") {
        clean_code = clean_code.replace("\\t", "\t");
    }

    // Auto-wrap single line expression without print in print(...)
    if !clean_code.contains('\n')
        && !clean_code.is_empty()
        && !clean_code.starts_with("import")
        && !clean_code.starts_with("from")
        && !clean_code.starts_with("print")
        && !clean_code.starts_with("def ")
        && !clean_code.starts_with("class ")
        && !clean_code.starts_with("for ")
        && !clean_code.starts_with("while ")
        && !clean_code.starts_with("if ")
        && !clean_code.starts_with("with ")
        && !clean_code.contains('=')
    {
        clean_code = format!("print({})", clean_code);
    }

    let mut cmd = Command::new("python");
    cmd.env("PYTHONIOENCODING", "utf-8")
        .env("PYTHONUTF8", "1")
        .arg("-")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

    #[cfg(windows)]
    {
        // 0x08000000 = CREATE_NO_WINDOW
        cmd.creation_flags(0x08000000);
    }

    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            return (
                false,
                format!("[Execution Error]: Failed to spawn python: {}", e),
            )
        }
    };

    if let Some(mut stdin) = child.stdin.take() {
        use tokio::io::AsyncWriteExt;
        let _ = stdin.write_all(clean_code.as_bytes()).await;
        let _ = stdin.flush().await;
        drop(stdin);
    }

    let wait_res = timeout(Duration::from_secs(25), child.wait_with_output()).await;
    match wait_res {
        Ok(Ok(output)) => {
            let status = output.status;
            let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
            let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();

            if status.success() {
                let out = if !stdout.is_empty() {
                    stdout
                } else if !stderr.is_empty() {
                    stderr
                } else {
                    "(Python executed with no output)".to_string()
                };
                (true, out)
            } else {
                let err_msg = if !stderr.is_empty() { stderr } else { stdout };
                (
                    false,
                    format!(
                        "[Python Error, Exit {}]: {}",
                        status.code().unwrap_or(-1),
                        err_msg
                    ),
                )
            }
        }
        Ok(Err(e)) => (false, format!("[Execution Error]: {}", e)),
        Err(_) => (
            false,
            "[Execution Timeout]: Python script exceeded 25s limit.".to_string(),
        ),
    }
}

pub async fn run_shell_command(command_str: &str, cwd: Option<&str>) -> (bool, String) {
    let mut clean_cmd = command_str.trim().to_string();
    if clean_cmd.starts_with("```") {
        if let Some(first_nl) = clean_cmd.find('\n') {
            clean_cmd = clean_cmd[first_nl + 1..].to_string();
        }
        if let Some(last_fence) = clean_cmd.rfind("```") {
            clean_cmd = clean_cmd[..last_fence].to_string();
        }
        clean_cmd = clean_cmd.trim().to_string();
    }

    let is_windows = cfg!(target_os = "windows");
    let mut cmd = if is_windows {
        let mut c = Command::new("cmd.exe");
        c.arg("/C").arg(&clean_cmd);
        c
    } else {
        let mut c = Command::new("sh");
        c.arg("-c").arg(&clean_cmd);
        c
    };

    if let Some(dir) = cwd {
        if Path::new(dir).exists() {
            cmd.current_dir(dir);
        }
    }

    #[cfg(windows)]
    {
        cmd.creation_flags(0x08000000);
    }

    cmd.stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

    let child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => return (false, format!("[Shell Spawn Error]: {}", e)),
    };

    let wait_res = timeout(Duration::from_secs(45), child.wait_with_output()).await;
    match wait_res {
        Ok(Ok(output)) => {
            let status = output.status;
            let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
            let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();

            let mut combined = String::new();
            if !stdout.is_empty() {
                combined.push_str(&stdout);
            }
            if !stderr.is_empty() {
                if !combined.is_empty() {
                    combined.push_str("\n--- STDERR ---\n");
                }
                combined.push_str(&stderr);
            }

            let char_count = combined.chars().count();
            if char_count > 4000 {
                let truncated: String = combined.chars().take(3800).collect();
                combined = format!("{}...\n[Truncated {} chars]", truncated, char_count - 3800);
            }

            if combined.is_empty() {
                combined = "(Command completed with code 0)".to_string();
            }

            (status.success(), combined)
        }
        Ok(Err(e)) => (false, format!("[Shell Error]: {}", e)),
        Err(_) => (
            false,
            "[Shell Timeout]: Command exceeded 45s limit.".to_string(),
        ),
    }
}

use crate::engine::client::strip_residual_tags;

pub fn format_fetch_result(raw_text: &str, query: Option<&str>) -> String {
    if let Some(q) = query {
        let trimmed_q = q.trim();
        if !trimmed_q.is_empty() {
            let ranked = crate::engine::bm25::rank_chunks_bm25(raw_text, trimmed_q, 3);
            if !ranked.is_empty() {
                return crate::engine::bm25::format_bm25_results(&ranked);
            }
        }
    }
    raw_text.chars().take(3500).collect()
}

pub async fn run_web_scout_fetch(url: &str, query: Option<&str>) -> (bool, String) {
    let stripped = strip_residual_tags(url);
    let clean_url = stripped.trim().trim_matches('"').trim_matches('\'').trim();

    if let Some(cached_body) = get_cached_fetch_body(clean_url) {
        return (true, format_fetch_result(&cached_body, query));
    }

    if let Some(bin) = find_web_scout_bin() {
        let mut cmd = Command::new(bin);
        cmd.arg("fetch").arg(clean_url).arg("60000");
        #[cfg(windows)]
        {
            cmd.creation_flags(0x08000000);
        }
        cmd.stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);

        if let Ok(child) = cmd.spawn() {
            if let Ok(Ok(output)) = timeout(Duration::from_secs(15), child.wait_with_output()).await
            {
                let content = String::from_utf8_lossy(&output.stdout).trim().to_string();
                if output.status.success() && !content.is_empty() {
                    put_cached_fetch_body(clean_url, &content);
                    return (true, format_fetch_result(&content, query));
                }
            }
        }
    }

    // Native Rust HTTP fetch fallback if web_scout binary is not in PATH or local directory
    let ua = "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/126.0.0.0 Safari/537.36";
    let mut last_err;
    match SHARED_WEB_CLIENT
        .get(clean_url)
        .timeout(Duration::from_secs(15))
        .header("User-Agent", ua)
        .header(
            "Accept",
            "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8",
        )
        .header("Accept-Language", "en-US,en;q=0.9,ru;q=0.8")
        .header("Upgrade-Insecure-Requests", "1")
        .send()
        .await
    {
        Ok(resp) => {
            let status = resp.status();
            if status.is_success() {
                if let Ok(html) = resp.text().await {
                    let text = strip_html_tags(&html);
                    let lines: Vec<&str> = text
                        .lines()
                        .map(|l| l.trim())
                        .filter(|l| !l.is_empty())
                        .collect();
                    let cleaned_body = lines.join("\n");
                    if !cleaned_body.trim().is_empty() {
                        put_cached_fetch_body(clean_url, &cleaned_body);
                        return (true, format_fetch_result(&cleaned_body, query));
                    }
                }
                last_err = "empty body from HTTP 200".to_string();
            } else {
                last_err = format!("HTTP {}", status);
            }
        }
        Err(e) => {
            last_err = format!("reqwest error: {}", e);
        }
    }

    // System curl fallback (different TLS fingerprint / HTTP2 behavior helps on strict gov/WAF sites)
    let mut curl_cmd = Command::new("curl");
    curl_cmd
        .args([
            "-sSL",
            "--compressed",
            "--connect-timeout",
            "5",
            "--max-time",
            "15",
            "-A",
            ua,
            "-H",
            "Accept: text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8",
            "-H",
            "Accept-Language: en-US,en;q=0.9,ru;q=0.8",
            clean_url,
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(windows)]
    {
        curl_cmd.creation_flags(0x08000000);
    }
    if let Ok(child) = curl_cmd.spawn() {
        if let Ok(Ok(output)) = timeout(Duration::from_secs(18), child.wait_with_output()).await {
            if output.status.success() && !output.stdout.is_empty() {
                let html = String::from_utf8_lossy(&output.stdout);
                let text = strip_html_tags(&html);
                let lines: Vec<&str> = text
                    .lines()
                    .map(|l| l.trim())
                    .filter(|l| !l.is_empty())
                    .collect();
                let cleaned_body = lines.join("\n");
                if !cleaned_body.trim().is_empty() {
                    put_cached_fetch_body(clean_url, &cleaned_body);
                    return (true, format_fetch_result(&cleaned_body, query));
                }
            } else if last_err.is_empty() {
                last_err = format!("curl exit {}", output.status);
            }
        }
    }

    (
        false,
        format!(
            "Failed to fetch URL ({}): {}",
            if last_err.is_empty() { "unreachable or blocked" } else { &last_err },
            clean_url
        ),
    )
}

pub fn clean_search_query(raw: &str) -> String {
    let stripped = strip_residual_tags(raw);
    let mut q = stripped.trim().to_string();

    // Strip markdown code fences if wrapped
    if q.starts_with("```") {
        if let Some(first_nl) = q.find('\n') {
            q = q[first_nl + 1..].to_string();
        }
        if let Some(last_fence) = q.rfind("```") {
            q = q[..last_fence].to_string();
        }
        q = q.trim().to_string();
    }

    // Strip quotes
    if ((q.starts_with('"') && q.ends_with('"')) || (q.starts_with('\'') && q.ends_with('\'')))
        && q.len() >= 2 {
            q = q[1..q.len() - 1].trim().to_string();
        }

    // Strip common pseudo prefixes like "query>", "query:", "<query>", "search>", "search:", "q:", "q>"
    let prefixes = [
        "query>", "query:", "<query>", "search>", "search:", "q:", "q>",
    ];
    for p in &prefixes {
        let lower = q.to_lowercase();
        if lower.starts_with(p) {
            q = q[p.len()..].trim().to_string();
            break;
        }
    }

    // Strip trailing pseudo tags
    let suffixes = ["</query>", "</parameter>", "</search>", "```"];
    for s in &suffixes {
        let lower = q.to_lowercase();
        if lower.ends_with(s) {
            q = q[..q.len() - s.len()].trim().to_string();
            break;
        }
    }

    // Strip search operators like site:..., filetype:...
    if let Ok(re_op) = regex::Regex::new(r#"(?i)(?:site|filetype|ext):\S+"#) {
        q = re_op.replace_all(&q, "").trim().to_string();
    }

    q
}

pub fn simplify_query_keywords(raw: &str) -> String {
    const STOPWORDS: &[&str] = &[
        "a", "an", "the", "in", "on", "of", "for", "to", "and", "or", "with", "by", "at", "from",
        "is", "are", "was", "were", "be", "been", "as", "into", "through", "over", "between",
        "about", "how", "what", "why", "when", "where", "which", "who", "whom", "this", "that",
        "these", "those", "can", "could", "should", "would", "do", "does", "did", "not", "no",
        "vs", "versus", "using", "towards"
    ];

    let tokens: Vec<&str> = raw
        .split(|c: char| c.is_whitespace() || c == ',' || c == ';' || c == ':' || c == '"' || c == '\'' || c == '(' || c == ')')
        .map(|s| s.trim())
        .filter(|s| !s.is_empty() && s.len() >= 2)
        .filter(|s| !STOPWORDS.contains(&s.to_lowercase().as_str()))
        .collect();

    if tokens.is_empty() {
        return raw.to_string();
    }

    tokens.join(" ")
}

fn strip_html_tags(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut in_tag = false;
    for c in s.chars() {
        if c == '<' {
            in_tag = true;
        } else if c == '>' {
            in_tag = false;
        } else if !in_tag {
            out.push(c);
        }
    }
    // Clean common entities
    out.replace("&quot;", "\"")
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&#39;", "'")
        .replace("&nbsp;", " ")
        .trim()
        .to_string()
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(byte) =
                u8::from_str_radix(std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or(""), 16)
            {
                decoded.push(byte);
                i += 3;
                continue;
            }
        }
        decoded.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&decoded).to_string()
}

async fn native_ddg_html_search(query: &str, limit: usize) -> Result<String, String> {
    let client = &*SHARED_WEB_CLIENT;

    let encoded_q = urlencoding_encode(query);
    let url = format!("https://html.duckduckgo.com/html/?q={}", encoded_q);

    let resp = client
        .get(&url)
        .header("Referer", "https://html.duckduckgo.com/")
        .header(
            "Accept",
            "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8",
        )
        .header("Accept-Language", "en-US,en;q=0.9,ru;q=0.8")
        .send()
        .await
        .map_err(|e| format!("Request failed: {}", e))?
        .text()
        .await
        .map_err(|e| format!("Body read error: {}", e))?;

    if resp.to_lowercase().contains("anomaly") {
        return Err("DDG anomaly detected".to_string());
    }

    let title_regex = regex::Regex::new(
        r#"(?s)<a[^>]+class="[^"]*result__a[^"]*"[^>]+href="([^"]+)"[^>]*>(.*?)</a>"#,
    )
    .map_err(|e| e.to_string())?;
    let title_regex_alt = regex::Regex::new(
        r#"(?s)<a[^>]+href="([^"]+)"[^>]+class="[^"]*result__a[^"]*"[^>]*>(.*?)</a>"#,
    )
    .map_err(|e| e.to_string())?;
    let snip_regex = regex::Regex::new(
        r#"(?s)<(?:a|div)[^>]+class="[^"]*result__snippet[^"]*"[^>]*>(.*?)</(?:a|div)>"#,
    )
    .map_err(|e| e.to_string())?;

    let parts: Vec<&str> = resp.split("result__body").collect();
    let mut results = Vec::new();

    for block in parts.into_iter().skip(1) {
        let (raw_href, raw_title) = if let Some(c) = title_regex.captures(block) {
            (c.get(1).map(|m| m.as_str()), c.get(2).map(|m| m.as_str()))
        } else if let Some(c) = title_regex_alt.captures(block) {
            (c.get(1).map(|m| m.as_str()), c.get(2).map(|m| m.as_str()))
        } else {
            (None, None)
        };

        if let (Some(href), Some(title_html)) = (raw_href, raw_title) {
            let u = if href.contains("uddg=") {
                let p: Vec<&str> = href.split("uddg=").collect();
                if p.len() > 1 {
                    let end_pos = p[1].find('&').unwrap_or(p[1].len());
                    percent_decode(&p[1][..end_pos])
                } else {
                    href.to_string()
                }
            } else {
                href.to_string()
            };

            let t = strip_html_tags(title_html);
            let snip = snip_regex
                .captures(block)
                .map(|c| strip_html_tags(&c[1]))
                .unwrap_or_default();

            if !u.is_empty() && !t.is_empty() {
                results.push(serde_json::json!({
                    "title": t,
                    "url": u,
                    "snippet": snip
                }));
                if results.len() >= limit {
                    break;
                }
            }
        }
    }

    if results.is_empty() {
        return Err("No search results parsed from DDG HTML".to_string());
    }

    serde_json::to_string(&results).map_err(|e| e.to_string())
}

async fn native_ddg_lite_search(query: &str, limit: usize) -> Result<String, String> {
    let client = &*SHARED_WEB_CLIENT;

    let params = [("q", query)];
    let resp = client
        .post("https://lite.duckduckgo.com/lite/")
        .form(&params)
        .header("Referer", "https://lite.duckduckgo.com/")
        .header(
            "Accept",
            "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8",
        )
        .header("Accept-Language", "en-US,en;q=0.9,ru;q=0.8")
        .send()
        .await
        .map_err(|e| format!("Request failed: {}", e))?
        .text()
        .await
        .map_err(|e| format!("Body read error: {}", e))?;

    if resp.to_lowercase().contains("anomaly") {
        return Err("DDG Lite anomaly detected".to_string());
    }

    let link_regex = regex::Regex::new(r#"(?s)<a[^>]+href=['"]([^'"]+)['"][^>]*class=['"][^'"]*result-link[^'"]*['"][^>]*>(.*?)</a>"#)
        .map_err(|e| e.to_string())?;
    let link_regex_alt = regex::Regex::new(r#"(?s)<a[^>]+class=['"][^'"]*result-link[^'"]*['"][^>]+href=['"]([^'"]+)['"][^>]*>(.*?)</a>"#)
        .map_err(|e| e.to_string())?;
    let snip_regex = regex::Regex::new(
        r#"(?s)<td[^>]*class=['"][^'"]*result-snippet[^'"]*['"][^>]*>(.*?)</td>"#,
    )
    .map_err(|e| e.to_string())?;

    let row_regex = regex::Regex::new(r#"(?s)<tr>(.*?)</tr>"#).map_err(|e| e.to_string())?;
    let mut results = Vec::new();
    let mut current_url = String::new();
    let mut current_title = String::new();

    for row_cap in row_regex.captures_iter(&resp) {
        let row_content = &row_cap[1];
        let link_match = link_regex
            .captures(row_content)
            .or_else(|| link_regex_alt.captures(row_content));
        if let Some(c) = link_match {
            let raw_u = &c[1];
            current_url = if raw_u.contains("uddg=") {
                let p: Vec<&str> = raw_u.split("uddg=").collect();
                if p.len() > 1 {
                    let end_pos = p[1].find('&').unwrap_or(p[1].len());
                    percent_decode(&p[1][..end_pos])
                } else {
                    raw_u.to_string()
                }
            } else {
                raw_u.to_string()
            };
            current_title = strip_html_tags(&c[2]);
            continue;
        }

        if let Some(s_cap) = snip_regex.captures(row_content) {
            if !current_url.is_empty() && !current_title.is_empty() {
                let snip = strip_html_tags(&s_cap[1]);
                results.push(serde_json::json!({
                    "title": current_title.clone(),
                    "url": current_url.clone(),
                    "snippet": snip
                }));
                current_url.clear();
                current_title.clear();
                if results.len() >= limit {
                    break;
                }
            }
        }
    }

    if results.is_empty() {
        return Err("No search results in DDG Lite".to_string());
    }

    serde_json::to_string(&results).map_err(|e| e.to_string())
}

async fn native_ddg_instant_search(query: &str, limit: usize) -> Result<String, String> {
    let client = &*SHARED_WEB_CLIENT;

    let encoded_q = urlencoding_encode(query);
    let url = format!("https://api.duckduckgo.com/?q={}&format=json", encoded_q);

    let resp = client
        .get(&url)
        .send()
        .await
        .map_err(|e| format!("Instant search error: {}", e))?
        .text()
        .await
        .map_err(|e| format!("Body read error: {}", e))?;

    let val: serde_json::Value = serde_json::from_str(&resp).map_err(|e| e.to_string())?;
    let mut results = Vec::new();

    let abstract_text = val
        .get("AbstractText")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let abstract_url = val
        .get("AbstractURL")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let heading = val.get("Heading").and_then(|v| v.as_str()).unwrap_or(query);

    if !abstract_text.is_empty() && !abstract_url.is_empty() {
        results.push(serde_json::json!({
            "title": heading,
            "url": abstract_url,
            "snippet": abstract_text
        }));
    }

    if let Some(topics) = val.get("RelatedTopics").and_then(|v| v.as_array()) {
        for t in topics {
            let text = t.get("Text").and_then(|v| v.as_str()).unwrap_or("");
            let first_url = t.get("FirstURL").and_then(|v| v.as_str()).unwrap_or("");
            if !text.is_empty() && !first_url.is_empty() {
                results.push(serde_json::json!({
                    "title": text.chars().take(60).collect::<String>(),
                    "url": first_url,
                    "snippet": text
                }));
                if results.len() >= limit {
                    break;
                }
            }
        }
    }

    if results.is_empty() {
        return Err("No instant search results".to_string());
    }

    serde_json::to_string(&results).map_err(|e| e.to_string())
}

async fn native_wikipedia_search(query: &str, limit: usize) -> Result<String, String> {
    let client = &*SHARED_WEB_CLIENT;

    let encoded_query = urlencoding_encode(query);
    // Language detection: if contains Cyrillic characters, query ru.wikipedia.org
    let has_cyrillic = query
        .chars()
        .any(|c| ('\u{0400}'..='\u{04FF}').contains(&c));
    let domain = if has_cyrillic {
        "ru.wikipedia.org"
    } else {
        "en.wikipedia.org"
    };
    let url = format!(
        "https://{}/w/api.php?action=query&list=search&srsearch={}&format=json&utf8=",
        domain, encoded_query
    );

    let resp = client
        .get(&url)
        .send()
        .await
        .map_err(|e| format!("Wikipedia request failed: {}", e))?
        .text()
        .await
        .map_err(|e| format!("Wikipedia read error: {}", e))?;

    let val: serde_json::Value = serde_json::from_str(&resp).map_err(|e| e.to_string())?;
    let search_items = val
        .get("query")
        .and_then(|q| q.get("search"))
        .and_then(|s| s.as_array())
        .ok_or_else(|| "No search results in Wikipedia response".to_string())?;

    let mut results = Vec::new();
    for item in search_items.iter().take(limit) {
        let title = item.get("title").and_then(|t| t.as_str()).unwrap_or("");
        let raw_snippet = item.get("snippet").and_then(|s| s.as_str()).unwrap_or("");
        let snippet = strip_html_tags(raw_snippet);
        let article_url = format!("https://{}/wiki/{}", domain, title.replace(' ', "_"));

        if !title.is_empty() {
            results.push(serde_json::json!({
                "title": format!("Wikipedia: {}", title),
                "url": article_url,
                "snippet": snippet
            }));
        }
    }

    if results.is_empty() {
        return Err("Empty Wikipedia results".to_string());
    }

    serde_json::to_string(&results).map_err(|e| e.to_string())
}

async fn native_openalex_search(query: &str, limit: usize) -> Result<String, String> {
    let client = &*SHARED_ACADEMIC_CLIENT;

    let clean_q = clean_search_query(query);
    let encoded_q = urlencoding_encode(&clean_q);
    let url = format!(
        "https://api.openalex.org/works?search={}&per_page={}",
        encoded_q,
        limit.clamp(1, 10)
    );

    let resp = client
        .get(&url)
        .send()
        .await
        .map_err(|e| format!("OpenAlex request failed: {}", e))?
        .text()
        .await
        .map_err(|e| format!("OpenAlex read error: {}", e))?;

    let val: serde_json::Value = serde_json::from_str(&resp).map_err(|e| e.to_string())?;
    let items = val
        .get("results")
        .and_then(|r| r.as_array())
        .ok_or_else(|| "No results array in OpenAlex response".to_string())?;

    let mut results = Vec::new();
    for item in items.iter().take(limit) {
        let title = item.get("title").and_then(|t| t.as_str()).unwrap_or("");
        if title.is_empty() {
            continue;
        }

        let doi = item.get("doi").and_then(|d| d.as_str());
        let landing_url = item
            .get("primary_location")
            .and_then(|p| p.get("landing_page_url"))
            .and_then(|u| u.as_str());
        let openalex_id = item.get("id").and_then(|i| i.as_str()).unwrap_or("");

        let url = doi.or(landing_url).unwrap_or(openalex_id);

        let pub_year = item
            .get("publication_year")
            .and_then(|y| y.as_i64())
            .map(|y| y.to_string())
            .unwrap_or_else(|| "Recent".to_string());

        let mut snippet = String::new();
        if let Some(inv_obj) = item.get("abstract_inverted_index").and_then(|i| i.as_object()) {
            let mut word_positions: Vec<(usize, &str)> = Vec::new();
            for (word, positions) in inv_obj {
                if let Some(pos_arr) = positions.as_array() {
                    for p in pos_arr {
                        if let Some(idx) = p.as_u64() {
                            word_positions.push((idx as usize, word.as_str()));
                        }
                    }
                }
            }
            word_positions.sort_by_key(|&(idx, _)| idx);
            let reconstructed: Vec<&str> = word_positions.into_iter().map(|(_, w)| w).collect();
            snippet = reconstructed.join(" ");
            if snippet.len() > 600 {
                let end = snippet.char_indices().nth(600).map(|(i, _)| i).unwrap_or(snippet.len());
                snippet = format!("{}...", &snippet[..end]);
            }
        }

        if snippet.is_empty() {
            if let Some(topics) = item.get("topics").and_then(|t| t.as_array()) {
                let names: Vec<&str> = topics
                    .iter()
                    .filter_map(|t| t.get("display_name").and_then(|d| d.as_str()))
                    .take(3)
                    .collect();
                if !names.is_empty() {
                    snippet = format!("Topics: {}", names.join(", "));
                }
            }
        }

        results.push(serde_json::json!({
            "title": format!("{} ({})", title, pub_year),
            "url": url,
            "snippet": snippet
        }));
    }

    if results.is_empty() {
        return Err("No OpenAlex papers found".to_string());
    }

    serde_json::to_string(&results).map_err(|e| e.to_string())
}

async fn native_crossref_search(query: &str, limit: usize) -> Result<String, String> {
    let client = &*SHARED_ACADEMIC_CLIENT;

    let clean_q = clean_search_query(query);
    let encoded_q = urlencoding_encode(&clean_q);
    let url = format!(
        "https://api.crossref.org/works?query={}&rows={}",
        encoded_q,
        limit.clamp(1, 10)
    );

    let resp = client
        .get(&url)
        .send()
        .await
        .map_err(|e| format!("CrossRef request failed: {}", e))?
        .text()
        .await
        .map_err(|e| format!("CrossRef read error: {}", e))?;

    let val: serde_json::Value = serde_json::from_str(&resp).map_err(|e| e.to_string())?;
    let items = val
        .get("message")
        .and_then(|m| m.get("items"))
        .and_then(|i| i.as_array())
        .ok_or_else(|| "No items array in CrossRef response".to_string())?;

    let mut results = Vec::new();
    for item in items.iter().take(limit) {
        let title = item
            .get("title")
            .and_then(|t| t.as_array())
            .and_then(|arr| arr.first())
            .and_then(|t| t.as_str())
            .unwrap_or("");
        if title.is_empty() {
            continue;
        }

        let doi_url = item
            .get("DOI")
            .and_then(|d| d.as_str())
            .map(|doi| format!("https://doi.org/{}", doi))
            .unwrap_or_else(|| {
                item.get("URL")
                    .and_then(|u| u.as_str())
                    .unwrap_or("")
                    .to_string()
            });

        let mut snippet = String::new();
        if let Some(abs) = item.get("abstract").and_then(|a| a.as_str()) {
            snippet = strip_html_tags(abs);
            if snippet.len() > 500 {
                let end = snippet.char_indices().nth(500).map(|(i, _)| i).unwrap_or(snippet.len());
                snippet = format!("{}...", &snippet[..end]);
            }
        }

        results.push(serde_json::json!({
            "title": title,
            "url": doi_url,
            "snippet": snippet
        }));
    }

    if results.is_empty() {
        return Err("No CrossRef entries found".to_string());
    }

    serde_json::to_string(&results).map_err(|e| e.to_string())
}

fn urlencoding_encode(input: &str) -> String {
    let mut encoded = String::new();
    for b in input.bytes() {
        if b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b == b'.' || b == b'~' {
            encoded.push(b as char);
        } else if b == b' ' {
            encoded.push('+');
        } else {
            encoded.push_str(&format!("%{:02X}", b));
        }
    }
    encoded
}

pub fn extract_query_arg(args_str: &str) -> String {
    let mut raw_extracted = args_str.to_string();

    if let Ok(val) = serde_json::from_str::<serde_json::Value>(args_str) {
        if let Some(obj) = val.as_object() {
            let candidate_keys = [
                "query",
                "q",
                "search_query",
                "search",
                "search_term",
                "keywords",
                "keyword",
                "topic",
                "input",
                "text",
                "prompt",
            ];
            for k in &candidate_keys {
                if let Some(v) = obj.get(*k).and_then(|v| v.as_str()) {
                    raw_extracted = v.to_string();
                    break;
                }
            }
            if raw_extracted == args_str {
                for (_k, v) in obj {
                    if let Some(s) = v.as_str() {
                        raw_extracted = s.to_string();
                        break;
                    }
                }
            }
        }
    } else if let Some(val) = crate::engine::relaxed_json_parse(args_str) {
        if let Some(obj) = val.as_object() {
            let candidate_keys = [
                "query",
                "q",
                "search_query",
                "search",
                "search_term",
                "keywords",
                "keyword",
                "topic",
                "input",
                "text",
                "prompt",
            ];
            for k in &candidate_keys {
                if let Some(v) = obj.get(*k).and_then(|v| v.as_str()) {
                    raw_extracted = v.to_string();
                    break;
                }
            }
            if raw_extracted == args_str {
                for (_k, v) in obj {
                    if let Some(s) = v.as_str() {
                        raw_extracted = s.to_string();
                        break;
                    }
                }
            }
        }
    }

    // Strip trailing `, limit=...` or `, max_results=...` if model passed comma-separated kwargs
    let mut cleaned = raw_extracted.trim().to_string();
    if let Ok(re_limit) = regex::Regex::new(r#"(?i),\s*(?:limit|max_results)\s*=\s*\d+"#) {
        cleaned = re_limit.replace_all(&cleaned, "").trim().to_string();
    }
    // Strip leading `query=` or `q=` if present
    if let Ok(re_q) = regex::Regex::new(r#"(?i)^(?:query|q)\s*=\s*"#) {
        cleaned = re_q.replace(&cleaned, "").trim().to_string();
    }
    // Strip wrapping quotes if entire query was quoted
    if ((cleaned.starts_with('"') && cleaned.ends_with('"'))
        || (cleaned.starts_with('\'') && cleaned.ends_with('\'')))
        && cleaned.len() >= 2
    {
        cleaned = cleaned[1..cleaned.len() - 1].trim().to_string();
    }
    cleaned
}

pub fn extract_url_arg(args_str: &str) -> String {
    if let Ok(val) = serde_json::from_str::<serde_json::Value>(args_str) {
        if let Some(obj) = val.as_object() {
            let candidate_keys = ["url", "link", "target_url", "href", "input"];
            for k in &candidate_keys {
                if let Some(v) = obj.get(*k).and_then(|v| v.as_str()) {
                    return v.to_string();
                }
            }
            for (_k, v) in obj {
                if let Some(s) = v.as_str() {
                    if s.starts_with("http://") || s.starts_with("https://") {
                        return s.to_string();
                    }
                }
            }
        }
    } else if let Some(val) = crate::engine::relaxed_json_parse(args_str) {
        if let Some(obj) = val.as_object() {
            let candidate_keys = ["url", "link", "target_url", "href", "input"];
            for k in &candidate_keys {
                if let Some(v) = obj.get(*k).and_then(|v| v.as_str()) {
                    return v.to_string();
                }
            }
        }
    }
    args_str.to_string()
}

pub fn extract_limit_arg(args_str: &str) -> Option<usize> {
    if let Ok(val) = serde_json::from_str::<serde_json::Value>(args_str) {
        if let Some(obj) = val.as_object() {
            if let Some(l) = obj.get("limit").or_else(|| obj.get("max_results")).and_then(|v| v.as_u64()) {
                return Some(l as usize);
            }
        }
    } else if let Some(val) = crate::engine::relaxed_json_parse(args_str) {
        if let Some(obj) = val.as_object() {
            if let Some(l) = obj.get("limit").or_else(|| obj.get("max_results")).and_then(|v| v.as_u64()) {
                return Some(l as usize);
            }
        }
    }
    // Regex fallback for loose kwargs: limit=15 or max_results: 15
    if let Ok(re) = regex::Regex::new(r#"(?i)(?:limit|max_results)\s*[:=]\s*(\d+)"#) {
        if let Some(cap) = re.captures(args_str) {
            if let Ok(num) = cap[1].parse::<usize>() {
                return Some(num);
            }
        }
    }
    None
}

async fn fetch_arxiv_xml(client: &reqwest::Client, search_query: &str, max_results: usize) -> Result<String, String> {
    let url = format!(
        "https://export.arxiv.org/api/query?search_query={}&start=0&max_results={}&sortBy=relevance&sortOrder=descending",
        search_query, max_results
    );
    let resp = client.get(&url).send().await.map_err(|e| format!("Failed to reach arXiv API: {}", e))?;
    if !resp.status().is_success() {
        return Err(format!("arXiv API returned HTTP {}", resp.status()));
    }
    resp.text().await.map_err(|e| format!("Failed to read arXiv response body: {}", e))
}

static ARXIV_ENTRY_RE: std::sync::LazyLock<regex::Regex> =
    std::sync::LazyLock::new(|| regex::Regex::new(r"(?s)<entry>(.*?)</entry>").unwrap());
static ARXIV_TITLE_RE: std::sync::LazyLock<regex::Regex> =
    std::sync::LazyLock::new(|| regex::Regex::new(r"(?s)<title>(.*?)</title>").unwrap());
static ARXIV_SUMMARY_RE: std::sync::LazyLock<regex::Regex> =
    std::sync::LazyLock::new(|| regex::Regex::new(r"(?s)<summary>(.*?)</summary>").unwrap());
static ARXIV_PUBLISHED_RE: std::sync::LazyLock<regex::Regex> =
    std::sync::LazyLock::new(|| regex::Regex::new(r"<published>(.*?)</published>").unwrap());
static ARXIV_NAME_RE: std::sync::LazyLock<regex::Regex> =
    std::sync::LazyLock::new(|| regex::Regex::new(r"<name>(.*?)</name>").unwrap());
static ARXIV_ID_RE: std::sync::LazyLock<regex::Regex> =
    std::sync::LazyLock::new(|| regex::Regex::new(r"<id>(.*?)</id>").unwrap());

fn parse_arxiv_entries(xml: &str) -> Vec<String> {
    let entry_re = &*ARXIV_ENTRY_RE;
    let title_re = &*ARXIV_TITLE_RE;
    let summary_re = &*ARXIV_SUMMARY_RE;
    let published_re = &*ARXIV_PUBLISHED_RE;
    let name_re = &*ARXIV_NAME_RE;
    let id_re = &*ARXIV_ID_RE;

    let mut papers = Vec::new();

    for cap in entry_re.captures_iter(xml) {
        let entry_str = &cap[1];

        let raw_title = title_re
            .captures(entry_str)
            .map(|c| c[1].to_string())
            .unwrap_or_default();
        let title: String = raw_title.split_whitespace().collect::<Vec<_>>().join(" ");
        if title.is_empty() {
            continue;
        }

        let raw_summary = summary_re
            .captures(entry_str)
            .map(|c| c[1].to_string())
            .unwrap_or_default();
        let summary: String = raw_summary.split_whitespace().collect::<Vec<_>>().join(" ");

        let published = published_re
            .captures(entry_str)
            .map(|c| {
                let p = &c[1];
                if p.len() >= 10 {
                    p[..10].to_string()
                } else {
                    p.to_string()
                }
            })
            .unwrap_or_else(|| "Unknown".to_string());

        let authors: Vec<String> = name_re
            .captures_iter(entry_str)
            .map(|c| c[1].trim().to_string())
            .collect();
        let author_str = if authors.is_empty() {
            "Unknown".to_string()
        } else if authors.len() > 3 {
            format!("{}, et al.", authors[..3].join(", "))
        } else {
            authors.join(", ")
        };

        let link = id_re
            .captures(entry_str)
            .map(|c| c[1].trim().to_string())
            .unwrap_or_default();

        let arxiv_id = if let Some(pos) = link.rfind('/') {
            link[pos + 1..].to_string()
        } else {
            link.clone()
        };

        papers.push(format!(
            "### [{}] {}
- **arXiv ID:** `{}` | **Published:** {}
- **Authors:** {}
- **URL:** {}
- **Abstract:**
{}
",
            papers.len() + 1,
            title,
            arxiv_id,
            published,
            author_str,
            link,
            summary
        ));
    }
    papers
}

pub async fn run_arxiv_search(raw_query: &str, limit: usize) -> (bool, String) {
    let query = extract_query_arg(raw_query);
    if query.is_empty() {
        return (false, "arXiv query is empty.".to_string());
    }

    let max_results = limit.clamp(1, 15);
    let client = &*SHARED_ACADEMIC_CLIENT;

    // 1. Direct pass-through if model provided explicit arXiv operators
    let has_explicit_ops = query.contains(" AND ")
        || query.contains(" OR ")
        || query.contains(" ANDNOT ")
        || query.contains("ti:")
        || query.contains("abs:")
        || query.contains("cat:")
        || query.contains("au:");

    if has_explicit_ops {
        let direct_query = query.replace(' ', "+").replace('"', "%22");
        if let Ok(xml) = fetch_arxiv_xml(&client, &direct_query, max_results).await {
            let papers = parse_arxiv_entries(&xml);
            if !papers.is_empty() {
                let result = format!(
                    "Found {} peer-reviewed/preprint papers on arXiv for '{}':

{}",
                    papers.len(),
                    query,
                    papers.join("
---

")
                );
                return (true, result);
            }
        }
    }

    // 2. Intelligent keyword and phrase processing
    const ARX_STOPWORDS: &[&str] = &[
        "a", "an", "the", "in", "on", "of", "for", "to", "and", "or", "with", "by", "at", "from",
        "is", "are", "was", "were", "be", "been", "as", "into", "through", "over", "between",
        "high", "throughput", "fast", "novel", "new", "recent", "study", "analysis", "approach",
        "framework", "method", "methods", "system", "systems", "survey", "evaluation", "based",
        "using", "towards", "performance", "effective", "efficient", "efficiently", "improved",
        "paper", "papers", "preprint", "arxiv", "distribution", "dual", "comprehensive", "review",
        "algorithm", "algorithms", "optimization", "optimizations", "large", "small"
    ];

    // Check for quoted subphrases e.g. "content-defined chunking" or "prompt injection"
    let mut exact_phrases = Vec::new();
    if let Ok(quote_re) = regex::Regex::new(r#""([^"]+)""#) {
        for cap in quote_re.captures_iter(&query) {
            let p = cap[1].trim();
            if !p.is_empty() {
                exact_phrases.push(format!("%22{}%22", p.replace(' ', "+")));
            }
        }
    }

    let raw_tokens: Vec<String> = query
        .split_whitespace()
        .map(|w| {
            w.chars()
                .filter(|c| c.is_alphanumeric() || *c == '-' || *c == '_')
                .collect::<String>()
        })
        .filter(|w| !w.is_empty() && w.len() >= 3)
        .collect();

    let mut filtered_tokens: Vec<String> = raw_tokens
        .iter()
        .filter(|w| !ARX_STOPWORDS.contains(&w.to_lowercase().as_str()))
        .cloned()
        .collect();

    if filtered_tokens.is_empty() {
        filtered_tokens = raw_tokens;
    }

    // Sort tokens by length descending (longest = most specific domain terms e.g. "content-defined", "chunking", "deduplication")
    filtered_tokens.sort_by(|a, b| b.len().cmp(&a.len()));

    // Tier 1: Exact quoted phrases if any
    if !exact_phrases.is_empty() {
        let phrase_query = exact_phrases
            .iter()
            .map(|p| format!("all:{}", p))
            .collect::<Vec<_>>()
            .join("+AND+");
        if let Ok(xml) = fetch_arxiv_xml(&client, &phrase_query, max_results).await {
            let papers = parse_arxiv_entries(&xml);
            if !papers.is_empty() {
                let result = format!(
                    "Found {} peer-reviewed/preprint papers on arXiv for '{}':

{}",
                    papers.len(),
                    query,
                    papers.join("
---

")
                );
                return (true, result);
            }
        }
    }

    // Tier 2: Title and Abstract targeted conjunction on top 2 domain terms
    if filtered_tokens.len() >= 2 {
        let t1 = &filtered_tokens[0];
        let t2 = &filtered_tokens[1];
        let tier2_query = format!("(ti:{}+OR+abs:{})+AND+(ti:{}+OR+abs:{})", t1, t1, t2, t2);
        if let Ok(xml) = fetch_arxiv_xml(&client, &tier2_query, max_results).await {
            let papers = parse_arxiv_entries(&xml);
            if !papers.is_empty() {
                let result = format!(
                    "Found {} peer-reviewed/preprint papers on arXiv for '{}':

{}",
                    papers.len(),
                    query,
                    papers.join("
---

")
                );
                return (true, result);
            }
        }
    }

    // Tier 3: Conjunction across top terms in all:
    let effective_terms = if filtered_tokens.len() > 3 {
        &filtered_tokens[..3]
    } else {
        &filtered_tokens[..]
    };

    let tier3_query = effective_terms
        .iter()
        .map(|t| format!("all:{}", t))
        .collect::<Vec<_>>()
        .join("+AND+");

    if let Ok(xml) = fetch_arxiv_xml(&client, &tier3_query, max_results).await {
        let papers = parse_arxiv_entries(&xml);
        if !papers.is_empty() {
            let result = format!(
                "Found {} peer-reviewed/preprint papers on arXiv for '{}':

{}",
                papers.len(),
                query,
                papers.join("
---

")
            );
            return (true, result);
        }
    }

    // Tier 4: Targeted search for the primary anchor in Title or Abstract (NEVER unconstrained OR across all words)
    if let Some(primary) = filtered_tokens.first() {
        let tier4_query = format!("ti:{}+OR+abs:{}", primary, primary);
        if let Ok(xml) = fetch_arxiv_xml(&client, &tier4_query, max_results).await {
            let papers = parse_arxiv_entries(&xml);
            if !papers.is_empty() {
                let result = format!(
                    "Found {} peer-reviewed/preprint papers on arXiv for '{}':

{}",
                    papers.len(),
                    query,
                    papers.join("
---

")
                );
                return (true, result);
            }
        }
    }

    (
        false,
        format!("No relevant arXiv papers found matching query: '{}'", query),
    )
}

pub fn clean_html_to_markdown_or_text(html: &str) -> String {
    let no_script = if let Ok(re_script) = regex::Regex::new(r#"(?is)<script.*?</script>|<style.*?</style>"#) {
        re_script.replace_all(html, "").to_string()
    } else {
        html.to_string()
    };
    let text = strip_html_tags(&no_script);
    let lines: Vec<&str> = text
        .lines()
        .map(|l| l.trim())
        .filter(|l| !l.is_empty())
        .collect();
    lines.join("\n")
}

pub fn extract_arxiv_id(raw: &str) -> String {
    let s = raw.trim().trim_matches('"').trim_matches('\'').trim();
    let stripped = if let Some(pos) = s.rfind('/') {
        &s[pos + 1..]
    } else {
        s
    };
    let stripped = stripped.strip_prefix("arxiv:").unwrap_or(stripped);
    let stripped = stripped.strip_suffix(".pdf").unwrap_or(stripped);
    stripped.trim().to_string()
}

pub async fn run_fetch_arxiv_paper(id_or_url: &str, query: Option<&str>) -> (bool, String) {
    let clean_id = extract_arxiv_id(id_or_url);
    if clean_id.is_empty() {
        return (false, "Invalid or missing arXiv paper ID/URL.".to_string());
    }

    let client = &*SHARED_WEB_CLIENT;

    // 1. Try arXiv native HTML endpoint first, then ar5iv mirror
    let html_candidates = [
        format!("https://arxiv.org/html/{}", clean_id),
        format!("https://ar5iv.labs.arxiv.org/html/{}", clean_id),
    ];

    let mut fetched_html = None;
    let mut resolved_url = format!("https://arxiv.org/abs/{}", clean_id);

    for target_url in &html_candidates {
        if let Ok(resp) = client.get(target_url).send().await {
            if resp.status().is_success() {
                if let Ok(body) = resp.text().await {
                    if body.contains("<html") && body.len() > 1000 {
                        fetched_html = Some(body);
                        resolved_url = target_url.clone();
                        break;
                    }
                }
            }
        }
    }

    if let Some(html) = fetched_html {
        let clean_text = clean_html_to_markdown_or_text(&html);
        if !clean_text.trim().is_empty() {
            let sample: String = clean_text.chars().take(3500).collect();
            let _ = crate::engine::record_finding_to_global_board(
                &resolved_url,
                &format!("Full Paper: arXiv {}", clean_id),
                &sample,
                None,
                true,
            );

            let formatted = format_fetch_result(&clean_text, query);
            let header = format!("=== Full Paper Ingested into RAG: arXiv {} ({}) ===\n\n", clean_id, resolved_url);
            return (true, format!("{}{}", header, formatted));
        }
    }

    // 2. Fallback: If HTML is not yet generated by arXiv/ar5iv (e.g. legacy scanned paper), fetch abstract page
    let abs_url = format!("https://arxiv.org/abs/{}", clean_id);
    if let Ok(resp) = client.get(&abs_url).send().await {
        if resp.status().is_success() {
            if let Ok(body) = resp.text().await {
                let clean_text = clean_html_to_markdown_or_text(&body);
                if !clean_text.trim().is_empty() {
                    let sample: String = clean_text.chars().take(3000).collect();
                    let _ = crate::engine::record_finding_to_global_board(
                        &abs_url,
                        &format!("Abstract Ingested: arXiv {}", clean_id),
                        &sample,
                        None,
                        true,
                    );
                    let formatted = format_fetch_result(&clean_text, query);
                    return (true, format!("=== arXiv {} Abstract Ingested (Full HTML paper not available for this ID) ===\n\n{}", clean_id, formatted));
                }
            }
        }
    }

    (false, format!("Failed to retrieve arXiv paper: {}", clean_id))
}

pub async fn run_web_search(raw_query: &str, limit: usize) -> (bool, String) {
    let query = clean_search_query(raw_query);
    if query.is_empty() {
        return (false, "Search query is empty.".to_string());
    }

    let simplified = simplify_query_keywords(&query);

    // 1. DuckDuckGo with fast failover (800ms connect timeout + circuit breaker)
    if is_ddg_available() {
        match native_ddg_html_search(&query, limit).await {
            Ok(out) if out.starts_with('[') && out.len() > 2 => {
                record_ddg_success();
                return (true, out);
            }
            Err(e) if e.contains("timed out") || e.contains("connect") || e.contains("error") => {
                // Network/timeout failure: host is unreachable or blocking TCP SYN.
                // Trip circuit breaker and bypass all other DDG attempts immediately!
                record_ddg_failure();
            }
            _ => {
                if let Ok(out_lite) = native_ddg_lite_search(&query, limit).await {
                    if out_lite.starts_with('[') && out_lite.len() > 2 {
                        record_ddg_success();
                        return (true, out_lite);
                    }
                }
            }
        }
    }

    // 1.5. Local/self-hosted SearXNG instance (SILO_SEARXNG_URL or default http://127.0.0.1:8888)
    let searx_env = std::env::var("SILO_SEARXNG_URL").unwrap_or_default();
    let searx_candidate = if searx_env.trim().is_empty() {
        "http://127.0.0.1:8888"
    } else {
        searx_env.trim().trim_end_matches('/')
    };
    {
        let client = &*SHARED_LOCAL_PROBE_CLIENT;
        let url = format!("{}/search", searx_candidate);
        if let Ok(resp) = client
            .get(&url)
            .timeout(Duration::from_secs(6))
            .query(&[("q", query.as_str()), ("format", "json")])
            .send()
            .await
        {
            if let Ok(json) = resp.json::<serde_json::Value>().await {
                if let Some(arr) = json.get("results").and_then(|v| v.as_array()) {
                    let items: Vec<serde_json::Value> = arr
                        .iter()
                        .take(limit)
                        .map(|r| {
                            serde_json::json!({
                                "title": r.get("title").and_then(|v| v.as_str()).unwrap_or(""),
                                "url": r.get("url").and_then(|v| v.as_str()).unwrap_or(""),
                                "snippet": r.get("content").and_then(|v| v.as_str()).unwrap_or(""),
                                "source": "searxng"
                            })
                        })
                        .collect();
                    if !items.is_empty() {
                        if let Ok(out) = serde_json::to_string_pretty(&items) {
                            return (true, out);
                        }
                    }
                }
            }
        }
    }

    // 2. Wikipedia Search API Fallback (general reference before academic-only DBs)
    if let Ok(out_wiki) = native_wikipedia_search(&query, limit).await {
        if out_wiki.starts_with('[') && out_wiki.len() > 2 {
            return (true, out_wiki);
        }
    }

    // 3. Academic & Technical Literature (OpenAlex - fallback only; tagged so ResearchBoard avoids noise)
    let mark_academic = |raw: String| -> String {
        if let Ok(mut arr) = serde_json::from_str::<Vec<serde_json::Value>>(&raw) {
            for item in &mut arr {
                if let Some(obj) = item.as_object_mut() {
                    obj.insert("academic_fallback".to_string(), serde_json::json!(true));
                }
            }
            if let Ok(s) = serde_json::to_string_pretty(&arr) {
                return s;
            }
        }
        raw
    };

    if let Ok(out_alex) = native_openalex_search(&query, limit).await {
        if out_alex.starts_with('[') && out_alex.len() > 2 {
            return (true, mark_academic(out_alex));
        }
    }
    if !simplified.is_empty() && simplified != query {
        if let Ok(out_alex) = native_openalex_search(&simplified, limit).await {
            if out_alex.starts_with('[') && out_alex.len() > 2 {
                return (true, mark_academic(out_alex));
            }
        }
    }

    // 3b. Specific technical domain anchor on OpenAlex
    let q_words: Vec<&str> = query.split_whitespace().collect();
    if q_words.len() > 1 {
        for w in &q_words {
            let clean_w = w.trim_matches(|c: char| !c.is_alphanumeric() && c != '-' && c != '_');
            if clean_w.len() >= 7 && !clean_w.eq_ignore_ascii_case("attack") && !clean_w.eq_ignore_ascii_case("timing") && !clean_w.eq_ignore_ascii_case("vulnerability") {
                if let Ok(out_anchor) = native_openalex_search(clean_w, limit).await {
                    if out_anchor.starts_with('[') && out_anchor.len() > 2 {
                        return (true, mark_academic(out_anchor));
                    }
                }
            }
        }
    }

    // 4. CrossRef Academic Metadata Fallback (~600ms)
    if let Ok(out_cross) = native_crossref_search(&query, limit).await {
        if out_cross.starts_with('[') && out_cross.len() > 2 {
            return (true, mark_academic(out_cross));
        }
    }

    // 5. DuckDuckGo Instant Answer API Fallback (only if DDG is unblocked)
    if is_ddg_available() {
        if let Ok(out_instant) = native_ddg_instant_search(&query, limit).await {
            if out_instant.starts_with('[') && out_instant.len() > 2 {
                return (true, out_instant);
            }
        }
    }

    // 6. Local web_scout fallback if present and DDG is available
    if is_ddg_available() {
        if let Some(bin) = find_web_scout_bin() {
            let mut cmd = Command::new(bin);
            cmd.arg("search").arg(&query).arg(limit.to_string());
            #[cfg(windows)]
            {
                cmd.creation_flags(0x08000000);
            }
            cmd.stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .kill_on_drop(true);

            if let Ok(child) = cmd.spawn() {
                if let Ok(Ok(output)) =
                    timeout(Duration::from_secs(4), child.wait_with_output()).await
                {
                    let content = String::from_utf8_lossy(&output.stdout).trim().to_string();
                    if output.status.success() && content.starts_with('[') && content.len() > 2 {
                        return (true, content);
                    }
                }
            }
        }
    }

    (false, format!("No search results found for: {}", query))
}

pub async fn run_read_file(
    path_str: &str,
    start_line: Option<usize>,
    end_line: Option<usize>,
) -> (bool, String) {
    let stripped = strip_residual_tags(path_str);
    let clean_path = stripped.trim().trim_matches('"').trim_matches('\'').trim();
    if clean_path.is_empty() {
        return (false, "Error: path is required for read_file".to_string());
    }

    let mut resolved_path = PathBuf::from(clean_path);
    if !resolved_path.exists() {
        // 1. Strip current working directory if path is absolute but file wasn't found in CWD
        let mut rel_str = clean_path;
        if let Ok(cwd) = std::env::current_dir() {
            if let Ok(rel) = Path::new(clean_path).strip_prefix(&cwd) {
                rel_str = rel.to_str().unwrap_or(clean_path);
            }
        }
        let rel_path = Path::new(rel_str.trim_start_matches('\\').trim_start_matches('/'));

        // 2. Search inside skills directories
        let skills_dir = crate::engine::skills::get_skills_dir();
        if skills_dir.exists() {
            let direct_skill_path = skills_dir.join(rel_path);
            if direct_skill_path.exists() && direct_skill_path.is_file() {
                resolved_path = direct_skill_path;
            } else if let Ok(entries) = std::fs::read_dir(&skills_dir) {
                for entry in entries.flatten() {
                    let cand = entry.path().join(rel_path);
                    if cand.exists() && cand.is_file() {
                        resolved_path = cand;
                        break;
                    }
                }
            }
        }
    }

    if !resolved_path.exists() {
        return (false, format!("Error: File not found: {}", clean_path));
    }
    if resolved_path.is_dir() {
        return (
            false,
            format!(
                "Error: '{}' is a directory, not a file. Use list_dir instead.",
                clean_path
            ),
        );
    }

    let data = match tokio::fs::read(&resolved_path).await {
        Ok(d) => d,
        Err(e) => {
            return (
                false,
                format!("Failed to read file '{}': {}", clean_path, e),
            )
        }
    };

    // Quick binary check on first 1024 bytes
    let sample = &data[..data.len().min(1024)];
    if sample.contains(&0) {
        return (
            false,
            format!(
                "Cannot display binary file '{}' ({} bytes)",
                clean_path,
                data.len()
            ),
        );
    }

    let text = String::from_utf8_lossy(&data);
    let lines: Vec<&str> = text.lines().collect();
    let total_lines = lines.len();

    if total_lines == 0 {
        return (
            true,
            format!("File: {} is empty (0 lines, 0 bytes)", clean_path),
        );
    }

    let start = start_line.unwrap_or(1).max(1);
    if start > total_lines {
        return (
            false,
            format!(
                "Error: start_line ({}) exceeds total lines ({}) in {}",
                start, total_lines, clean_path
            ),
        );
    }

    let max_lines_window = 250;
    let end = match end_line {
        Some(e) => e.max(start).min(total_lines),
        None => (start + max_lines_window - 1).min(total_lines),
    };

    let mut out = format!(
        "File: {} (Lines {}-{} of {})\n\n",
        clean_path, start, end, total_lines
    );
    for idx in start..=end {
        out.push_str(&format!("{:4}: {}\n", idx, lines[idx - 1]));
    }

    if end < total_lines {
        out.push_str(&format!(
            "\n[... Remaining {} lines omitted. Use start_line={}, end_line={} to view more ...]\n",
            total_lines - end,
            end + 1,
            (end + max_lines_window).min(total_lines)
        ));
    }

    (true, out)
}

pub async fn run_write_file(path_str: &str, content: &str) -> (bool, String) {
    let stripped = strip_residual_tags(path_str);
    let clean_path = stripped.trim().trim_matches('"').trim_matches('\'').trim();
    if clean_path.is_empty() {
        return (false, "Error: path is required for write_file".to_string());
    }

    let p = Path::new(clean_path);
    if let Some(parent) = p.parent() {
        if !parent.as_os_str().is_empty() {
            if let Err(e) = tokio::fs::create_dir_all(parent).await {
                return (
                    false,
                    format!(
                        "Failed to create parent directory '{}': {}",
                        parent.display(),
                        e
                    ),
                );
            }
        }
    }

    match tokio::fs::write(p, content.as_bytes()).await {
        Ok(_) => {
            let line_count = content.lines().count();
            (
                true,
                format!(
                    "Successfully wrote {} bytes ({} lines) to {}",
                    content.len(),
                    line_count,
                    clean_path
                ),
            )
        }
        Err(e) => (
            false,
            format!("Failed to write file '{}': {}", clean_path, e),
        ),
    }
}

pub async fn run_edit_file(path_str: &str, target: &str, replacement: &str) -> (bool, String) {
    let stripped = strip_residual_tags(path_str);
    let clean_path = stripped.trim().trim_matches('"').trim_matches('\'').trim();
    if clean_path.is_empty() {
        return (false, "Error: path is required for edit_file".to_string());
    }
    if target.is_empty() {
        return (false, "Error: target is required for edit_file".to_string());
    }
    let p = Path::new(clean_path);
    if !p.exists() {
        return (false, format!("File not found: {}", clean_path));
    }
    let content = match tokio::fs::read_to_string(p).await {
        Ok(c) => c,
        Err(e) => return (false, format!("Failed to read file '{}': {}", clean_path, e)),
    };

    // CRLF line ending tolerance: normalize target and replacement to match file's line terminators
    let has_crlf = content.contains("\r\n");
    let (eff_target, eff_replacement) = if has_crlf && !target.contains("\r\n") {
        (target.replace('\n', "\r\n"), replacement.replace('\n', "\r\n"))
    } else if !has_crlf && target.contains("\r\n") {
        (target.replace("\r\n", "\n"), replacement.replace("\r\n", "\n"))
    } else {
        (target.to_string(), replacement.to_string())
    };

    let match_count = content.matches(&eff_target).count();
    if match_count == 0 {
        return (
            false,
            format!(
                "Target string not found in '{}'. Ensure whitespace, indentation, and exact string match.",
                clean_path
            ),
        );
    }
    if match_count > 1 {
        return (
            false,
            format!(
                "Error: target string matched {} times in '{}'. Please provide more surrounding lines/context to ensure a unique match.",
                match_count, clean_path
            ),
        );
    }

    let new_content = content.replacen(&eff_target, &eff_replacement, 1);
    match tokio::fs::write(p, new_content.as_bytes()).await {
        Ok(_) => (
            true,
            format!(
                "Successfully replaced target in {} (1 occurrence, {} chars -> {} chars)",
                clean_path,
                eff_target.len(),
                eff_replacement.len()
            ),
        ),
        Err(e) => (false, format!("Failed to write file '{}': {}", clean_path, e)),
    }
}

pub async fn run_list_dir(path_str: &str, depth: Option<usize>) -> (bool, String) {
    let stripped = strip_residual_tags(path_str);
    let target = stripped.trim().trim_matches('"').trim_matches('\'').trim();
    let root = if target.is_empty() { "." } else { target };
    let p = Path::new(root);
    if !p.exists() {
        return (false, format!("Directory not found: {}", root));
    }
    if !p.is_dir() {
        return (
            false,
            format!(
                "'{}' is not a directory. Use read_file to inspect files.",
                root
            ),
        );
    }

    let max_depth = depth.unwrap_or(2);
    let mut entries = Vec::new();

    fn walk(dir: &Path, current_depth: usize, max_depth: usize, entries: &mut Vec<String>) {
        if current_depth > max_depth {
            return;
        }
        let read = match std::fs::read_dir(dir) {
            Ok(r) => r,
            Err(_) => return,
        };

        let mut items: Vec<_> = read.filter_map(|e| e.ok()).collect();
        items.sort_by_key(|e| e.path());

        for item in items {
            let name = item.file_name().to_string_lossy().to_string();
            if name == ".git"
                || name == "target"
                || name == "node_modules"
                || name == "__pycache__"
                || name == ".idea"
                || name == ".vscode"
            {
                continue;
            }
            let path = item.path();
            let is_dir = path.is_dir();
            let indent = "  ".repeat(current_depth - 1);
            if is_dir {
                entries.push(format!("{}[DIR]  {}/", indent, path.display()));
                if current_depth < max_depth {
                    walk(&path, current_depth + 1, max_depth, entries);
                }
            } else {
                let size_str = match item.metadata() {
                    Ok(m) => {
                        let bytes = m.len();
                        if bytes < 1024 {
                            format!("{} B", bytes)
                        } else if bytes < 1024 * 1024 {
                            format!("{:.1} KB", bytes as f64 / 1024.0)
                        } else {
                            format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
                        }
                    }
                    Err(_) => "unknown size".to_string(),
                };
                entries.push(format!(
                    "{}[FILE] {} ({})",
                    indent,
                    path.display(),
                    size_str
                ));
            }
            if entries.len() >= 150 {
                entries.push("... (listing truncated at 150 items)".to_string());
                return;
            }
        }
    }

    walk(p, 1, max_depth, &mut entries);
    if entries.is_empty() {
        (true, format!("Directory '{}' is empty.", root))
    } else {
        (
            true,
            format!(
                "Directory listing for '{}' (depth <= {}):\n{}",
                root,
                max_depth,
                entries.join("\n")
            ),
        )
    }
}

pub async fn run_search_files(pattern: &str, path_str: &str) -> (bool, String) {
    let stripped_pat = strip_residual_tags(pattern);
    let clean_pat = stripped_pat
        .trim()
        .trim_matches('"')
        .trim_matches('\'')
        .trim();
    if clean_pat.is_empty() {
        return (
            false,
            "Error: pattern is required for search_files".to_string(),
        );
    }

    let stripped_path = strip_residual_tags(path_str);
    let target = stripped_path
        .trim()
        .trim_matches('"')
        .trim_matches('\'')
        .trim();
    let root = if target.is_empty() { "." } else { target };
    let p = Path::new(root);
    if !p.exists() {
        return (false, format!("Search path not found: {}", root));
    }

    let regex_matcher = regex::RegexBuilder::new(clean_pat)
        .case_insensitive(true)
        .build();

    let mut matches = Vec::new();
    let max_matches = 60;

    fn search_dir(
        dir: &Path,
        matcher: &Result<regex::Regex, regex::Error>,
        literal: &str,
        matches: &mut Vec<String>,
        max_matches: usize,
    ) {
        if matches.len() >= max_matches {
            return;
        }
        let read = match std::fs::read_dir(dir) {
            Ok(r) => r,
            Err(_) => return,
        };
        for entry in read.filter_map(|e| e.ok()) {
            if matches.len() >= max_matches {
                return;
            }
            let name = entry.file_name().to_string_lossy().to_string();
            if name == ".git"
                || name == "target"
                || name == "node_modules"
                || name == "__pycache__"
                || name == ".idea"
                || name == ".vscode"
            {
                continue;
            }
            let path = entry.path();
            if path.is_dir() {
                search_dir(&path, matcher, literal, matches, max_matches);
            } else if path.is_file() {
                if let Ok(meta) = entry.metadata() {
                    if meta.len() > 5 * 1024 * 1024 {
                        continue;
                    }
                }
                if let Ok(data) = std::fs::read(&path) {
                    if data.len() > 1024 && data[..1024].contains(&0) {
                        continue;
                    }
                    let text = String::from_utf8_lossy(&data);
                    for (line_idx, line) in text.lines().enumerate() {
                        let is_match = match matcher {
                            Ok(re) => re.is_match(line),
                            Err(_) => line.to_lowercase().contains(&literal.to_lowercase()),
                        };
                        if is_match {
                            matches.push(format!(
                                "{}:{}: {}",
                                path.display(),
                                line_idx + 1,
                                line.trim()
                            ));
                            if matches.len() >= max_matches {
                                return;
                            }
                        }
                    }
                }
            }
        }
    }

    if p.is_file() {
        if let Ok(data) = std::fs::read(p) {
            let text = String::from_utf8_lossy(&data);
            for (line_idx, line) in text.lines().enumerate() {
                let is_match = match &regex_matcher {
                    Ok(re) => re.is_match(line),
                    Err(_) => line.to_lowercase().contains(&clean_pat.to_lowercase()),
                };
                if is_match {
                    matches.push(format!("{}:{}: {}", p.display(), line_idx + 1, line.trim()));
                    if matches.len() >= max_matches {
                        break;
                    }
                }
            }
        }
    } else {
        search_dir(p, &regex_matcher, clean_pat, &mut matches, max_matches);
    }

    if matches.is_empty() {
        (
            true,
            format!("No matches found for '{}' in '{}'", clean_pat, root),
        )
    } else {
        let count = matches.len();
        let suffix = if count >= max_matches {
            "\n... (reached max 60 results, refine your search)"
        } else {
            ""
        };
        (
            true,
            format!(
                "Found {} match(es) for '{}' in '{}':\n{}{}",
                count,
                clean_pat,
                root,
                matches.join("\n"),
                suffix
            ),
        )
    }
}

/// Returns true if the tool does not mutate files or execute arbitrary shell scripts.
/// Read-only tools can safely be executed in parallel.
pub fn is_read_only_tool(name: &str) -> bool {
    let lower = name.to_lowercase();
    matches!(
        lower.as_str(),
        "arxiv_search"
            | "arxiv"
            | "search_arxiv"
            | "fetch_arxiv_paper"
            | "fetch_arxiv"
            | "arxiv_paper"
            | "read_arxiv_paper"
            | "web_search"
            | "search"
            | "duckduckgo_search"
            | "google_search"
            | "fetch_page"
            | "fetch"
            | "read_url"
            | "web_fetch"
            | "read_file"
            | "read"
            | "list_dir"
            | "ls"
            | "dir"
            | "search_files"
            | "grep"
            | "search_code"
            | "execute_python"
            | "python"
            | "calc"
            | "eval"
            | "record_finding"
            | "finding"
            | "record_contradiction"
            | "contradiction"
            | "query_research_board"
            | "inspect_image"
    )
}

fn normalize_lexical_path(path: &Path) -> PathBuf {
    use std::path::Component;
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::Prefix(p) => out.push(p.as_os_str()),
            Component::RootDir => out.push(comp.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    out.push(comp.as_os_str());
                }
            }
            Component::Normal(c) => out.push(c),
        }
    }
    out
}

fn resolve_tool_path(raw_path: &str, ctx: &crate::session::ContextConfig) -> String {
    let ws_trimmed = ctx.workspace_dir.trim();
    if ws_trimmed.is_empty() {
        return raw_path.to_string();
    }
    let trimmed = raw_path.trim();
    let ws = std::path::PathBuf::from(ws_trimmed);
    if trimmed.is_empty() || trimmed == "." {
        return ws.to_string_lossy().to_string();
    }
    if Path::new(trimmed).is_relative() {
        return ws.join(trimmed).to_string_lossy().to_string();
    }
    raw_path.to_string()
}

fn is_path_within_workspace(raw_path: &str, ctx: &crate::session::ContextConfig) -> bool {
    let trimmed = raw_path.trim();
    if trimmed.is_empty() {
        return true;
    }
    let cwd = crate::runtime_env::effective_workspace_dir(ctx);
    let workspace = std::fs::canonicalize(&cwd).unwrap_or_else(|_| normalize_lexical_path(&cwd));
    let candidate = if Path::new(trimmed).is_absolute() {
        PathBuf::from(trimmed)
    } else {
        workspace.join(trimmed)
    };
    let normalized = normalize_lexical_path(&candidate);
    if !normalized.starts_with(&workspace) {
        return false;
    }
    // Also verify nearest existing ancestor against symlink escapes
    let mut ancestor = normalized.as_path();
    while !ancestor.exists() {
        match ancestor.parent() {
            Some(p) => ancestor = p,
            None => break,
        }
    }
    if ancestor.exists() {
        if let Ok(canon) = std::fs::canonicalize(ancestor) {
            return canon.starts_with(&workspace);
        }
    }
    true
}

fn check_destructive_shell_command(cmd: &str) -> Option<&'static str> {
    let collapsed = cmd
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase();
    let blocked = [
        ("rm -rf /", "recursive root deletion"),
        ("rm -fr /", "recursive root deletion"),
        ("rm -rf ~", "recursive home deletion"),
        ("rm -fr ~", "recursive home deletion"),
        ("mkfs.", "filesystem format"),
        ("dd if=", "raw disk write"),
        (":(){:|:&};:", "fork bomb"),
        ("chmod -r 777 /", "recursive root chmod"),
        ("> /dev/sd", "raw block device write"),
        ("> /dev/nvme", "raw block device write"),
    ];
    for (pat, reason) in blocked {
        if collapsed.contains(pat) {
            return Some(reason);
        }
    }
    if collapsed.starts_with("shutdown")
        || collapsed.starts_with("reboot")
        || collapsed.starts_with("poweroff")
    {
        return Some("system power state change");
    }
    None
}

fn unmask_json_strings(val: &mut serde_json::Value, ctx: &crate::session::ContextConfig) {
    match val {
        serde_json::Value::String(s) => {
            *s = crate::runtime_env::unmask_input_data(s, ctx);
        }
        serde_json::Value::Array(arr) => {
            for item in arr {
                unmask_json_strings(item, ctx);
            }
        }
        serde_json::Value::Object(map) => {
            for (_, v) in map.iter_mut() {
                unmask_json_strings(v, ctx);
            }
        }
        _ => {}
    }
}

fn unmask_tool_args(raw_args: &str, ctx: &crate::session::ContextConfig) -> String {
    if let Ok(mut val) = serde_json::from_str::<serde_json::Value>(raw_args) {
        unmask_json_strings(&mut val, ctx);
        return serde_json::to_string(&val).unwrap_or_else(|_| raw_args.to_string());
    }
    crate::runtime_env::unmask_input_data(raw_args, ctx)
}

pub async fn execute_tool(name: &str, raw_args: &str) -> (bool, String) {
    execute_tool_with_context(name, raw_args, &crate::session::ContextConfig::default()).await
}

/// Runs a tool while observing `cancel_token`.
/// When cancelled, the tool future is immediately dropped (killing any child process
/// spawned with `kill_on_drop(true)`).
pub async fn execute_tool_cancellable(
    name: &str,
    raw_args: &str,
    ctx_cfg: &crate::session::ContextConfig,
    cancel_token: &tokio_util::sync::CancellationToken,
) -> (bool, String) {
    tokio::select! {
        biased;
        _ = cancel_token.cancelled() => {
            (false, format!("[Cancelled]: Tool '{}' aborted by cancellation.", name))
        }
        res = execute_tool_with_context(name, raw_args, ctx_cfg) => res,
    }
}

pub async fn execute_tool_with_context(
    name: &str,
    raw_args: &str,
    ctx: &crate::session::ContextConfig,
) -> (bool, String) {
    let lower_name = name.to_lowercase();
    let norm_args = crate::engine::clean_and_normalize_tool_arguments(&lower_name, raw_args);
    let unmasked_args = unmask_tool_args(&norm_args, ctx);
    let args_str = unmasked_args.as_str();

    if ctx.security_level == crate::session::SecurityLevel::ReadOnly
        && matches!(
            lower_name.as_str(),
            "write_file"
                | "write"
                | "edit_file"
                | "edit"
                | "patch"
                | "run_command"
                | "bash"
                | "shell"
                | "cmd"
                | "execute_python"
                | "python"
                | "calc"
                | "eval"
        )
    {
        return (
            false,
            format!(
                "Security policy (Read-Only): tool '{}' is disabled.",
                name
            ),
        );
    }

    if crate::engine::subagent::is_subagent_read_only()
        && !is_read_only_tool(&lower_name)
        && lower_name != "scratchpad"
    {
        return (
            false,
            format!(
                "Permission denied: tool '{}' is disabled in read-only subagent mode.",
                name
            ),
        );
    }

    if lower_name == "spawn_subagent" {
        return crate::engine::subagent::execute_spawn_subagent(args_str).await;
    }

    if lower_name == "inspect_image" {
        let p = if let Ok(val) = serde_json::from_str::<serde_json::Value>(args_str) {
            val.get("path")
                .or_else(|| val.get("file"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string()
        } else {
            args_str.trim().trim_matches('"').to_string()
        };
        if p.trim().is_empty() {
            return (false, "inspect_image requires a non-empty 'path' argument.".to_string());
        }
        return match crate::session::ChatImageAttachment::from_file_path(Path::new(p.trim())) {
            Ok(att) => (
                true,
                format!(
                    "[INSPECT_IMAGE_PATH]:{}\nLoaded image ({}x{}, {} KB) for visual inspection.",
                    p.trim(),
                    att.width,
                    att.height,
                    att.byte_size / 1024
                ),
            ),
            Err(e) => (false, format!("Failed to load image '{}': {}", p.trim(), e)),
        };
    }

    if lower_name == "execute_python"
        || lower_name == "python"
        || lower_name == "calc"
        || lower_name == "eval"
    {
        let code = if let Ok(val) = serde_json::from_str::<serde_json::Value>(args_str) {
            val.get("code")
                .and_then(|c| c.as_str())
                .unwrap_or(args_str)
                .to_string()
        } else if let Some(val) = crate::engine::relaxed_json_parse(args_str) {
            val.get("code")
                .and_then(|c| c.as_str())
                .unwrap_or(args_str)
                .to_string()
        } else if let Ok(re) = regex::Regex::new(r#"(?s)"code"\s*:\s*"([\s\S]*?)"\s*\}?$"#) {
            if let Some(cap) = re.captures(args_str.trim()) {
                cap[1].to_string()
            } else {
                args_str.to_string()
            }
        } else {
            args_str.to_string()
        };
        run_python_code(&code).await
    } else if lower_name == "run_command"
        || lower_name == "bash"
        || lower_name == "shell"
        || lower_name == "cmd"
    {
        let (cmd, cwd) = if let Ok(val) = serde_json::from_str::<serde_json::Value>(args_str) {
            let c = val
                .get("cmd")
                .or_else(|| val.get("command"))
                .and_then(|v| v.as_str())
                .unwrap_or(args_str)
                .to_string();
            let d = val
                .get("cwd")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string());
            (c, d)
        } else if let Some(val) = crate::engine::relaxed_json_parse(args_str) {
            let c = val
                .get("cmd")
                .or_else(|| val.get("command"))
                .and_then(|v| v.as_str())
                .unwrap_or(args_str)
                .to_string();
            let d = val
                .get("cwd")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string());
            (c, d)
        } else {
            (args_str.to_string(), None)
        };
        let effective_cwd = match cwd {
            Some(d) => Some(resolve_tool_path(&d, ctx)),
            None if !ctx.workspace_dir.trim().is_empty() => {
                Some(ctx.workspace_dir.trim().to_string())
            }
            None => None,
        };
        if ctx.security_level == crate::session::SecurityLevel::Workspace {
            if let Some(reason) = check_destructive_shell_command(&cmd) {
                return (
                    false,
                    format!("Security policy (Workspace): blocked destructive command ({}).", reason),
                );
            }
            if let Some(ref d) = effective_cwd {
                if !is_path_within_workspace(d, ctx) {
                    return (
                        false,
                        format!(
                            "Security policy (Workspace): command cwd '{}' is outside the workspace.",
                            d
                        ),
                    );
                }
            }
        }
        run_shell_command(&cmd, effective_cwd.as_deref()).await
    } else if lower_name == "read_file" || lower_name == "read" {
        let (path, start, end) =
            if let Ok(val) = serde_json::from_str::<serde_json::Value>(args_str) {
                let p = val
                    .get("path")
                    .or_else(|| val.get("input"))
                    .or_else(|| val.get("file"))
                    .or_else(|| val.get("filename"))
                    .and_then(|v| v.as_str())
                    .unwrap_or(args_str)
                    .to_string();
                let s = val
                    .get("start_line")
                    .and_then(|v| v.as_u64())
                    .map(|u| u as usize);
                let e = val
                    .get("end_line")
                    .and_then(|v| v.as_u64())
                    .map(|u| u as usize);
                (p, s, e)
            } else if let Some(val) = crate::engine::relaxed_json_parse(args_str) {
                let p = val
                    .get("path")
                    .and_then(|v| v.as_str())
                    .unwrap_or(args_str)
                    .to_string();
                let s = val
                    .get("start_line")
                    .and_then(|v| v.as_u64())
                    .map(|u| u as usize);
                let e = val
                    .get("end_line")
                    .and_then(|v| v.as_u64())
                    .map(|u| u as usize);
                (p, s, e)
            } else {
                (args_str.to_string(), None, None)
            };
        let resolved = resolve_tool_path(&path, ctx);
        run_read_file(&resolved, start, end).await
    } else if lower_name == "write_file" || lower_name == "write" {
        let (path, content) = if let Ok(val) = serde_json::from_str::<serde_json::Value>(args_str) {
            let p = val
                .get("path")
                .or_else(|| val.get("input"))
                .or_else(|| val.get("file"))
                .or_else(|| val.get("filename"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let c = val
                .get("content")
                .or_else(|| val.get("text"))
                .or_else(|| val.get("body"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            (p, c)
        } else if let Some(val) = crate::engine::relaxed_json_parse(args_str) {
            let p = val
                .get("path")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let c = val
                .get("content")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            (p, c)
        } else {
            (args_str.to_string(), String::new())
        };
        let resolved = resolve_tool_path(&path, ctx);
        if ctx.security_level == crate::session::SecurityLevel::Workspace
            && !is_path_within_workspace(&resolved, ctx)
        {
            return (
                false,
                format!(
                    "Security policy (Workspace): write_file path '{}' is outside the workspace.",
                    path
                ),
            );
        }
        run_write_file(&resolved, &content).await
    } else if lower_name == "edit_file" || lower_name == "edit" || lower_name == "patch" {
        let (path, target, replacement) = if let Ok(val) = serde_json::from_str::<serde_json::Value>(args_str) {
            let p = val
                .get("path")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let t = val
                .get("target")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let r = val
                .get("replacement")
                .or_else(|| val.get("content"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            (p, t, r)
        } else if let Some(val) = crate::engine::relaxed_json_parse(args_str) {
            let p = val.get("path").and_then(|v| v.as_str()).unwrap_or("").to_string();
            let t = val.get("target").and_then(|v| v.as_str()).unwrap_or("").to_string();
            let r = val.get("replacement").and_then(|v| v.as_str()).unwrap_or("").to_string();
            (p, t, r)
        } else {
            (String::new(), String::new(), String::new())
        };
        let resolved = resolve_tool_path(&path, ctx);
        if ctx.security_level == crate::session::SecurityLevel::Workspace
            && !is_path_within_workspace(&resolved, ctx)
        {
            return (
                false,
                format!(
                    "Security policy (Workspace): edit_file path '{}' is outside the workspace.",
                    path
                ),
            );
        }
        run_edit_file(&resolved, &target, &replacement).await
    } else if lower_name == "list_dir" || lower_name == "ls" || lower_name == "dir" {
        let (path, depth) = if let Ok(val) = serde_json::from_str::<serde_json::Value>(args_str) {
            let p = val
                .get("path")
                .and_then(|v| v.as_str())
                .unwrap_or(".")
                .to_string();
            let d = val
                .get("depth")
                .and_then(|v| v.as_u64())
                .map(|u| u as usize);
            (p, d)
        } else if let Some(val) = crate::engine::relaxed_json_parse(args_str) {
            let p = val
                .get("path")
                .and_then(|v| v.as_str())
                .unwrap_or(".")
                .to_string();
            let d = val
                .get("depth")
                .and_then(|v| v.as_u64())
                .map(|u| u as usize);
            (p, d)
        } else {
            let clean = args_str.trim().trim_matches('"').trim_matches('\'').trim();
            (
                if clean.is_empty() {
                    ".".to_string()
                } else {
                    clean.to_string()
                },
                None,
            )
        };
        let resolved = resolve_tool_path(&path, ctx);
        run_list_dir(&resolved, depth).await
    } else if lower_name == "search_files" || lower_name == "grep" || lower_name == "search_code" {
        let (pattern, path) = if let Ok(val) = serde_json::from_str::<serde_json::Value>(args_str) {
            let pat = val
                .get("pattern")
                .or_else(|| val.get("query"))
                .or_else(|| val.get("input"))
                .and_then(|v| v.as_str())
                .unwrap_or(args_str)
                .to_string();
            let p = val
                .get("path")
                .or_else(|| val.get("dir"))
                .and_then(|v| v.as_str())
                .unwrap_or(".")
                .to_string();
            (pat, p)
        } else if let Some(val) = crate::engine::relaxed_json_parse(args_str) {
            let pat = val
                .get("pattern")
                .or_else(|| val.get("query"))
                .and_then(|v| v.as_str())
                .unwrap_or(args_str)
                .to_string();
            let p = val
                .get("path")
                .and_then(|v| v.as_str())
                .unwrap_or(".")
                .to_string();
            (pat, p)
        } else {
            (args_str.to_string(), ".".to_string())
        };
        let resolved = resolve_tool_path(&path, ctx);
        run_search_files(&pattern, &resolved).await
    } else if lower_name == "web_search"
        || lower_name == "search"
        || lower_name == "duckduckgo_search"
        || lower_name == "google_search"
    {
        let query = extract_query_arg(args_str);
        run_web_search(&query, 4).await
    } else if lower_name == "fetch_page"
        || lower_name == "fetch"
        || lower_name == "read_url"
        || lower_name == "web_fetch"
    {
        let url = extract_url_arg(args_str);
        let query = if let Ok(val) = serde_json::from_str::<serde_json::Value>(args_str) {
            val.get("query")
                .or_else(|| val.get("q"))
                .or_else(|| val.get("search"))
                .and_then(|v| v.as_str())
                .map(|s| s.to_string())
        } else if let Some(val) = crate::engine::relaxed_json_parse(args_str) {
            val.get("query")
                .or_else(|| val.get("q"))
                .or_else(|| val.get("search"))
                .and_then(|v| v.as_str())
                .map(|s| s.to_string())
        } else {
            None
        };
        run_web_scout_fetch(&url, query.as_deref()).await
    } else if lower_name == "arxiv_search"
        || lower_name == "arxiv"
        || lower_name == "search_arxiv"
    {
        let query = extract_query_arg(args_str);
        let limit = extract_limit_arg(args_str).unwrap_or(4);
        run_arxiv_search(&query, limit).await
    } else if lower_name == "fetch_arxiv_paper"
        || lower_name == "fetch_arxiv"
        || lower_name == "arxiv_paper"
        || lower_name == "read_arxiv_paper"
    {
        let (paper_id, query) = if let Ok(val) = serde_json::from_str::<serde_json::Value>(args_str) {
            let p = val
                .get("paper_id")
                .or_else(|| val.get("id"))
                .or_else(|| val.get("url"))
                .or_else(|| val.get("input"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let q = val
                .get("query")
                .or_else(|| val.get("q"))
                .or_else(|| val.get("section"))
                .and_then(|v| v.as_str())
                .map(|s| s.to_string());
            (p, q)
        } else if let Some(val) = crate::engine::relaxed_json_parse(args_str) {
            let p = val
                .get("paper_id")
                .or_else(|| val.get("id"))
                .or_else(|| val.get("url"))
                .or_else(|| val.get("input"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let q = val
                .get("query")
                .or_else(|| val.get("q"))
                .or_else(|| val.get("section"))
                .and_then(|v| v.as_str())
                .map(|s| s.to_string());
            (p, q)
        } else {
            (args_str.trim().trim_matches('"').trim_matches('\'').to_string(), None)
        };
        run_fetch_arxiv_paper(&paper_id, query.as_deref()).await
    } else if lower_name == "record_finding" || lower_name == "finding" {
        let (source, claim, details, caveats, verified) = if let Ok(val) = serde_json::from_str::<serde_json::Value>(args_str) {
            let s = val.get("source").or_else(|| val.get("url")).and_then(|v| v.as_str()).unwrap_or("Unknown").to_string();
            let c = val.get("claim").or_else(|| val.get("title")).and_then(|v| v.as_str()).unwrap_or("").to_string();
            let d = val.get("details").or_else(|| val.get("content")).or_else(|| val.get("notes")).and_then(|v| v.as_str()).unwrap_or("").to_string();
            let cav = val.get("caveats").or_else(|| val.get("contradiction")).and_then(|v| v.as_str()).map(|s| s.to_string());
            let ver = val.get("verified").and_then(|v| v.as_bool()).unwrap_or(true);
            (s, c, d, cav, ver)
        } else {
            ("Unknown".to_string(), args_str.to_string(), String::new(), None, true)
        };
        (true, crate::engine::record_finding_to_global_board(&source, &claim, &details, caveats.as_deref(), verified))
    } else if lower_name == "record_contradiction" || lower_name == "contradiction" {
        let (point, ca, sa, cb, sb, analysis) = if let Ok(val) = serde_json::from_str::<serde_json::Value>(args_str) {
            let p = val.get("point").or_else(|| val.get("topic")).and_then(|v| v.as_str()).unwrap_or("Contradiction").to_string();
            let ca = val.get("claim_a").and_then(|v| v.as_str()).unwrap_or("").to_string();
            let sa = val.get("source_a").and_then(|v| v.as_str()).unwrap_or("").to_string();
            let cb = val.get("claim_b").and_then(|v| v.as_str()).unwrap_or("").to_string();
            let sb = val.get("source_b").and_then(|v| v.as_str()).unwrap_or("").to_string();
            let an = val.get("analysis").or_else(|| val.get("resolution")).and_then(|v| v.as_str()).unwrap_or("").to_string();
            (p, ca, sa, cb, sb, an)
        } else {
            ("Conflict".to_string(), args_str.to_string(), "".to_string(), "".to_string(), "".to_string(), "".to_string())
        };
        (true, crate::engine::record_contradiction_to_global_board(&point, &ca, &sa, &cb, &sb, &analysis))
    } else if lower_name == "query_research_board" {
        let q = extract_query_arg(args_str);
        if q.trim().is_empty() {
            (false, "query_research_board requires a non-empty 'query' argument.".to_string())
        } else {
            (true, crate::engine::query_global_research_board(&q))
        }
    } else if lower_name == "run_skill" || lower_name == "skill" {
        let (skill, script, args) = if let Ok(val) = serde_json::from_str::<serde_json::Value>(args_str) {
            let sk = val
                .get("skill")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let sc = val
                .get("script")
                .or_else(|| val.get("cmd"))
                .or_else(|| val.get("file"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let a: Vec<String> = if let Some(arr) = val.get("args").and_then(|v| v.as_array()) {
                arr.iter()
                    .filter_map(|x| x.as_str().map(|s| s.to_string()))
                    .collect()
            } else if let Some(s) = val.get("args").and_then(|v| v.as_str()) {
                crate::engine::client::parse_cli_tokens(s)
            } else {
                Vec::new()
            };
            (sk, sc, a)
        } else if let Some(val) = crate::engine::relaxed_json_parse(args_str) {
            let sk = val
                .get("skill")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let sc = val
                .get("script")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            (sk, sc, Vec::new())
        } else {
            let mut sk = String::new();
            let mut sc = String::new();
            let mut a = Vec::new();
            for line in args_str.lines() {
                let trimmed = line.trim();
                if let Some(rest) = trimmed.strip_prefix("skill=") {
                    sk = rest.trim_matches('"').trim_matches('\'').to_string();
                } else if let Some(rest) = trimmed.strip_prefix("script=") {
                    sc = rest.trim_matches('"').trim_matches('\'').to_string();
                } else if let Some(rest) = trimmed.strip_prefix("args=") {
                    let raw_a = rest.trim_matches('"').trim_matches('\'');
                    a = raw_a.split_whitespace().map(|s| s.to_string()).collect();
                }
            }
            if sk.is_empty() {
                let installed = crate::engine::skills::list_installed_skills();
                sk = installed.first().map(|s| s.name.clone()).unwrap_or_default();
            }
            if sc.is_empty() && !args_str.contains('=') {
                sc = args_str.trim().to_string();
            }
            (sk, sc, a)
        };
        if skill.is_empty() || script.is_empty() {
            (false, r#"Usage: run_skill with {"skill": "...", "script": "...", "args": [...]}"#.to_string())
        } else {
            crate::engine::skills::run_skill_script(&skill, &script, &args).await
        }
    } else if lower_name == "scratchpad"
        || lower_name == "notes"
        || lower_name == "memo"
        || lower_name == "pad"
    {
        let (action, content) = if let Ok(val) = serde_json::from_str::<serde_json::Value>(args_str) {
            let a = val.get("action").and_then(|v| v.as_str()).unwrap_or("read").to_string();
            let c = val.get("content").and_then(|v| v.as_str()).unwrap_or("").to_string();
            (a, c)
        } else if let Some(val) = crate::engine::relaxed_json_parse(args_str) {
            let a = val.get("action").and_then(|v| v.as_str()).unwrap_or("read").to_string();
            let c = val.get("content").and_then(|v| v.as_str()).unwrap_or("").to_string();
            (a, c)
        } else {
            ("read".to_string(), args_str.to_string())
        };
        run_scratchpad(&action, &content).await
    } else {
        (false, format!("Unknown tool: {}", name))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn test_scratchpad_lifecycle() {
        let _ = run_scratchpad("clear", "").await;
        let (ok, _) = run_scratchpad("append", "line one").await;
        assert!(ok);
        let (ok, _) = run_scratchpad("append", "line two").await;
        assert!(ok);
        let (ok, res) = run_scratchpad("read", "").await;
        assert!(ok);
        assert!(res.contains("line one"));
        assert!(res.contains("line two"));
        let (ok, _) = run_scratchpad("set", "overwritten").await;
        assert!(ok);
        let (ok, res) = run_scratchpad("read", "").await;
        assert!(ok);
        assert_eq!(res, "overwritten");
        let (ok, _) = run_scratchpad("clear", "").await;
        assert!(ok);
        let (ok, res) = run_scratchpad("read", "").await;
        assert!(ok);
        assert_eq!(res, "(Scratchpad is empty)");
        // execute_tool dispatch
        let (ok, msg) = execute_tool("scratchpad", "{\"action\":\"set\",\"content\":\"via tool\"}").await;
        assert!(ok, "{}", msg);
        assert!(msg.contains("via tool"));
        assert_eq!(get_active_scratchpad(), "via tool");
        let (ok, msg) = execute_tool("notes", "{\"action\":\"read\"}").await;
        assert!(ok);
        assert_eq!(msg, "via tool");
        let _ = run_scratchpad("clear", "").await;
    }

    #[tokio::test]
    async fn test_native_search() {
        let (ok, res) = run_web_search("Rust programming language", 3).await;
        eprintln!("SEARCH RESULT: ok={}, len={}", ok, res.len());
        assert!(ok, "Search failed: {}", res);
    }

    #[tokio::test]
    async fn test_russian_search() {
        let (ok, res) = run_web_search("новости космонавтики", 3).await;
        eprintln!("RUSSIAN SEARCH RESULT: ok={}, len={}", ok, res.len());
        assert!(ok, "Search failed: {}", res);
    }

    #[tokio::test]
    async fn test_arxiv_search() {
        let (ok, res) = run_arxiv_search(
            "\"content-defined chunking\", limit=5",
            3,
        ).await;
        println!("\n=== ARXIV SEARCH RESULT ===\n{}\n===========================\n", res);
        if ok {
            assert!(!res.contains("Face Mask"), "Should not match Face Mask");
            assert!(res.contains("Chunk") || res.contains("boundary") || res.contains("content-defined") || res.contains("deduplication"));
        }
    }

    #[test]
    fn test_is_read_only_tool() {
        assert!(is_read_only_tool("arxiv_search"));
        assert!(is_read_only_tool("web_search"));
        assert!(is_read_only_tool("fetch_page"));
        assert!(is_read_only_tool("read_file"));
        assert!(is_read_only_tool("list_dir"));
        assert!(is_read_only_tool("search_files"));
        assert!(is_read_only_tool("execute_python"));

        assert!(!is_read_only_tool("write_file"));
        assert!(!is_read_only_tool("edit_file"));
        assert!(!is_read_only_tool("edit"));
        assert!(!is_read_only_tool("patch"));
        assert!(!is_read_only_tool("scratchpad"));
        assert!(!is_read_only_tool("notes"));
        assert!(!is_read_only_tool("run_command"));
        assert!(!is_read_only_tool("run_skill"));
    }

    #[tokio::test]
    async fn test_run_edit_file_suite() {
        let temp_dir = std::env::temp_dir();
        let test_path = temp_dir.join(format!("silo_edit_test_{}.rs", uuid::Uuid::new_v4()));
        let path_str = test_path.to_string_lossy().to_string();

        let initial_code = r#"
fn calculate_hash(data: &[u8]) -> u64 {
    let mut h = 0x12345678;
    for &b in data {
        h = h.wrapping_add(b as u64);
    }
    h
}
"#;
        tokio::fs::write(&test_path, initial_code).await.expect("write test file");

        // 1. Target not found
        let (ok, msg) = run_edit_file(&path_str, "nonexistent_target_code", "replacement").await;
        assert!(!ok);
        assert!(msg.contains("Target string not found"));

        // 2. File not found
        let (ok, msg) = run_edit_file("/tmp/nonexistent_file_xyz_123.rs", "target", "replacement").await;
        assert!(!ok);
        assert!(msg.contains("File not found"));

        // 3. Empty arguments
        let (ok, msg) = run_edit_file("", "target", "replacement").await;
        assert!(!ok);
        assert!(msg.contains("path is required"));

        let (ok, msg) = run_edit_file(&path_str, "", "replacement").await;
        assert!(!ok);
        assert!(msg.contains("target is required"));

        // 4. Successful replacement
        let target = "h = h.wrapping_add(b as u64);";
        let replacement = "h = (h << 5).wrapping_add(b as u64);";
        let (ok, msg) = run_edit_file(&path_str, target, replacement).await;
        assert!(ok, "run_edit_file failed: {}", msg);
        assert!(msg.contains("Successfully replaced target"));

        let updated_content = tokio::fs::read_to_string(&test_path).await.expect("read updated file");
        assert!(updated_content.contains("h = (h << 5).wrapping_add(b as u64);"));
        assert!(!updated_content.contains("h = h.wrapping_add(b as u64);"));

        // 5. Test multi-line replacement
        let multi_target = "fn calculate_hash(data: &[u8]) -> u64 {\n    let mut h = 0x12345678;";
        let multi_replacement = "pub fn calculate_hash(data: &[u8]) -> u64 {\n    let mut h: u64 = 0xDEADBEEF;";
        let (ok, msg) = run_edit_file(&path_str, multi_target, multi_replacement).await;
        assert!(ok, "run_edit_file multi-line failed: {}", msg);

        let multi_updated = tokio::fs::read_to_string(&test_path).await.expect("read multi updated file");
        assert!(multi_updated.contains("pub fn calculate_hash"));
        assert!(multi_updated.contains("let mut h: u64 = 0xDEADBEEF;"));

        // 6. Test execute_tool dispatch with JSON
        let tool_args = serde_json::json!({
            "path": path_str,
            "target": "let mut h: u64 = 0xDEADBEEF;",
            "replacement": "let mut h: u64 = 0xCAFEBABE;"
        }).to_string();
        let (ok, msg) = execute_tool("edit_file", &tool_args).await;
        assert!(ok, "execute_tool edit_file failed: {}", msg);

        let final_content = tokio::fs::read_to_string(&test_path).await.expect("read final file");
        assert!(final_content.contains("let mut h: u64 = 0xCAFEBABE;"));

        // 7. Test execute_tool alias "patch" and fallback key "content"
        let patch_args = serde_json::json!({
            "path": path_str,
            "target": "pub fn calculate_hash",
            "content": "pub async fn calculate_hash"
        }).to_string();
        let (ok, msg) = execute_tool("patch", &patch_args).await;
        assert!(ok, "execute_tool patch failed: {}", msg);

        let patched_content = tokio::fs::read_to_string(&test_path).await.expect("read patched file");
        assert!(patched_content.contains("pub async fn calculate_hash"));

        // 8. Test CRLF line ending tolerance
        let crlf_code = "struct Data {\r\n    field: u32,\r\n}\r\n";
        tokio::fs::write(&test_path, crlf_code).await.expect("write crlf file");
        // Target with standard LF should still match CRLF file!
        let lf_target = "struct Data {\n    field: u32,\n}";
        let lf_replacement = "struct Data {\n    field: u64,\n}";
        let (ok, msg) = run_edit_file(&path_str, lf_target, lf_replacement).await;
        assert!(ok, "CRLF tolerance failed: {}", msg);
        let crlf_updated = tokio::fs::read_to_string(&test_path).await.expect("read crlf updated");
        assert!(crlf_updated.contains("\r\n    field: u64,\r\n"));

        // 9. Test ambiguous match protection (>1 occurrences)
        let dup_code = "fn dup() {\n    let a = 1;\n    let a = 1;\n}\n";
        tokio::fs::write(&test_path, dup_code).await.expect("write dup file");
        let (ok, msg) = run_edit_file(&path_str, "let a = 1;", "let a = 2;").await;
        assert!(!ok, "Should reject ambiguous match");
        assert!(msg.contains("matched 2 times"), "Error message: {}", msg);

        // 10. Test deletion (empty replacement)
        let del_target = "fn dup() {\n    let a = 1;\n";
        let del_replacement = "fn dup() {\n";
        let (ok, msg) = run_edit_file(&path_str, del_target, del_replacement).await;
        assert!(ok, "Deletion failed: {}", msg);
        let del_updated = tokio::fs::read_to_string(&test_path).await.expect("read del updated");
        assert!(!del_updated.contains("let a = 1;\n    let a = 1;"));

        // Clean up
        let _ = tokio::fs::remove_file(&test_path).await;
    }

    #[test]
    fn test_skill_discovery() {
        let _ = crate::engine::skills::list_installed_skills();
    }

    #[tokio::test]
    async fn test_format_fetch_result_bm25() {
        let raw = "Section 1: Kyber-768 key exchange parameters and polynomial rings.\n\nSection 2: Vologda snowfall and freezing weather in northern Russia.\n\nSection 3: Rust async channels and tokio runtime mechanics.";
        let res_kyber = format_fetch_result(raw, Some("Kyber-768"));
        assert!(res_kyber.contains("Section 1"));
        assert!(res_kyber.contains("BM25:"));

        let res_weather = format_fetch_result(raw, Some("snowfall northern Russia"));
        assert!(res_weather.contains("Section 2"));
        assert!(res_weather.contains("BM25:"));

        let res_none = format_fetch_result(raw, None);
        assert!(res_none.contains("Section 1"));
        assert!(!res_none.contains("BM25:"));

        // Dispatch via execute_tool
        let tool_args = serde_json::json!({
            "url": "http://127.0.0.1:9999/dummy_offline",
            "query": "Rust tokio runtime"
        }).to_string();
        let (ok, out) = execute_tool("fetch_page", &tool_args).await;
        // Offline dummy fails network or web_scout gracefully, but arguments parse correctly
        assert!(!ok || out.contains("BM25:") || out.contains("Failed to read URL"));
    }

    #[test]
    fn test_extract_arxiv_id() {
        assert_eq!(extract_arxiv_id("2401.03185"), "2401.03185");
        assert_eq!(extract_arxiv_id("https://arxiv.org/abs/2401.03185v1"), "2401.03185v1");
        assert_eq!(extract_arxiv_id("https://arxiv.org/pdf/2401.03185.pdf"), "2401.03185");
        assert_eq!(extract_arxiv_id("arxiv:2401.03185"), "2401.03185");
        assert_eq!(extract_arxiv_id("\"2401.03185\""), "2401.03185");
    }

    #[tokio::test]
    async fn test_fetch_arxiv_paper_dispatch() {
        assert!(is_read_only_tool("fetch_arxiv_paper"));
        assert!(is_read_only_tool("fetch_arxiv"));
        assert!(is_read_only_tool("arxiv_paper"));

        // Dispatch via execute_tool with dummy offline id
        let args = serde_json::json!({
            "paper_id": "9999.99999",
            "query": "cryptography"
        }).to_string();
        let (ok, out) = execute_tool("fetch_arxiv_paper", &args).await;
        assert!(!ok || out.contains("9999.99999"));
    }

    #[tokio::test]
    async fn test_security_levels_and_path_unmasking() {
        let mut ro_ctx = crate::session::ContextConfig::default();
        ro_ctx.security_level = crate::session::SecurityLevel::ReadOnly;

        let (ok, msg) = execute_tool_with_context(
            "write_file",
            r#"{"path":"tmp_ro.txt","content":"x"}"#,
            &ro_ctx,
        )
        .await;
        assert!(!ok && msg.contains("Read-Only"));

        let (ok, msg) = execute_tool_with_context(
            "run_command",
            r#"{"cmd":"echo hi"}"#,
            &ro_ctx,
        )
        .await;
        assert!(!ok && msg.contains("Read-Only"));

        let (ok, _) = execute_tool_with_context("list_dir", r#"{"path":"."}"#, &ro_ctx).await;
        assert!(ok);

        let mut ws_ctx = crate::session::ContextConfig::default();
        ws_ctx.security_level = crate::session::SecurityLevel::Workspace;

        let (ok, msg) = execute_tool_with_context(
            "write_file",
            r#"{"path":"/tmp/silo_escape_test.txt","content":"x"}"#,
            &ws_ctx,
        )
        .await;
        assert!(!ok && msg.contains("outside the workspace"));

        let (ok, msg) = execute_tool_with_context(
            "write_file",
            r#"{"path":"../silo_escape_test.txt","content":"x"}"#,
            &ws_ctx,
        )
        .await;
        assert!(!ok && msg.contains("outside the workspace"));

        let (ok, msg) = execute_tool_with_context(
            "run_command",
            r#"{"cmd":"rm -rf /"}"#,
            &ws_ctx,
        )
        .await;
        assert!(!ok && msg.contains("destructive command"));

        // Bidirectional path masking roundtrip
        let mut stealth_ctx = crate::session::ContextConfig::default();
        stealth_ctx.spoof_cwd = "/home/developer/workspace".to_string();
        stealth_ctx.spoof_user_home = "/home/developer".to_string();
        stealth_ctx.mask_tool_outputs = true;

        let unmasked = unmask_tool_args(
            r#"{"path":"/home/developer/workspace/Cargo.toml"}"#,
            &stealth_ctx,
        );
        let cwd_str = std::env::current_dir().unwrap().to_string_lossy().to_string();
        assert!(unmasked.contains(&cwd_str), "unmasked={}", unmasked);
        assert!(!unmasked.contains("/home/developer/workspace"));
    }

    #[tokio::test]
    async fn test_large_stdout_does_not_pipe_deadlock() {
        // 200 KB exceeds the 64 KB POSIX pipe buffer; wait_with_output drains concurrently.
        let (ok, out) = run_python_code("print('A' * 200_000)").await;
        assert!(ok, "python failed: {}", out);
        assert!(out.len() >= 200_000, "unexpected output len: {}", out.len());
    }

    #[tokio::test]
    async fn test_execute_tool_cancellable_aborts_immediately() {
        let cancel = tokio_util::sync::CancellationToken::new();
        let ct = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(80)).await;
            ct.cancel();
        });
        let start = std::time::Instant::now();
        let (ok, msg) = execute_tool_cancellable(
            "execute_python",
            r#"{"code": "import time; time.sleep(10)"}"#,
            &crate::session::ContextConfig::default(),
            &cancel,
        )
        .await;
        assert!(!ok);
        assert!(msg.contains("Cancelled"));
        assert!(start.elapsed() < Duration::from_secs(2));
    }
}

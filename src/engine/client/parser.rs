use super::ToolCallInfo;
use regex::Regex;
use serde_json::{json, Value};

/// Normalizes literal newlines and tabs inside JSON strings (equivalent to Python json.loads(..., strict=False))
pub fn relaxed_json_parse(raw: &str) -> Option<Value> {
    if let Ok(v) = serde_json::from_str::<Value>(raw) {
        return Some(v);
    }

    let mut normalized = String::with_capacity(raw.len() + 32);
    let mut in_str = false;
    let mut escaped = false;

    for c in raw.chars() {
        if c == '"' && !escaped {
            in_str = !in_str;
            normalized.push(c);
        } else if in_str {
            if c == '\n' {
                normalized.push_str("\\n");
            } else if c == '\r' {
                // skip carriage return
            } else if c == '\t' {
                normalized.push_str("\\t");
            } else {
                if c == '\\' {
                    escaped = !escaped;
                } else {
                    escaped = false;
                }
                normalized.push(c);
            }
        } else {
            normalized.push(c);
        }
    }

    serde_json::from_str::<Value>(&normalized).ok()
}

pub fn parse_fn_call_arguments(fn_name: &str, raw_args: &str) -> String {
    let raw = raw_args.trim();
    if let Some(v) = relaxed_json_parse(raw) {
        if v.is_object() {
            return v.to_string();
        }
    }

    // Match read_file with path, start_line, end_line
    if fn_name == "read_file" || fn_name == "read" {
        let mut path = String::new();
        let mut start_line = None;
        let mut end_line = None;

        if let Ok(p_re) = Regex::new(r#"path\s*[:=]\s*["'](.*?)["']"#) {
            if let Some(cap) = p_re.captures(raw) {
                path = cap[1].to_string();
            }
        }
        if let Ok(s_re) = Regex::new(r#"start_line\s*[:=]\s*(\d+)"#) {
            if let Some(cap) = s_re.captures(raw) {
                start_line = cap[1].parse::<usize>().ok();
            }
        }
        if let Ok(e_re) = Regex::new(r#"end_line\s*[:=]\s*(\d+)"#) {
            if let Some(cap) = e_re.captures(raw) {
                end_line = cap[1].parse::<usize>().ok();
            }
        }

        if !path.is_empty() {
            let mut obj = json!({ "path": path });
            if let Some(s) = start_line {
                obj["start_line"] = json!(s);
            }
            if let Some(e) = end_line {
                obj["end_line"] = json!(e);
            }
            return obj.to_string();
        }
    }

    // Match search_files with pattern and optional path
    if fn_name == "search_files" || fn_name == "grep" || fn_name == "search_code" {
        let mut pattern = String::new();
        let mut path = ".".to_string();
        if let Ok(p_re) = Regex::new(r#"(?:pattern|query)\s*[:=]\s*["'](.*?)["']"#) {
            if let Some(cap) = p_re.captures(raw) {
                pattern = cap[1].to_string();
            }
        }
        if let Ok(p_re) = Regex::new(r#"path\s*[:=]\s*["'](.*?)["']"#) {
            if let Some(cap) = p_re.captures(raw) {
                path = cap[1].to_string();
            }
        }
        if !pattern.is_empty() {
            return json!({ "pattern": pattern, "path": path }).to_string();
        }
    }

    // Match query: "...", query="...", code: "...", cmd: "...", etc.
    if let Ok(re) = Regex::new(
        r#"(?s)(?:query|url|code|cmd|path|pattern)\s*[:=]\s*["'](.*?)["'](?:\s*,\s*|\s*$)"#,
    ) {
        if let Some(cap) = re.captures(raw) {
            let val = cap[1].to_string();
            return match fn_name {
                "web_search" | "search" => json!({ "query": val }).to_string(),
                "fetch_page" | "fetch" => json!({ "url": val }).to_string(),
                "execute_python" | "python" => json!({ "code": val }).to_string(),
                "run_command" | "cmd" => json!({ "cmd": val }).to_string(),
                "read_file" | "read" => json!({ "path": val }).to_string(),
                "list_dir" | "ls" | "dir" => json!({ "path": val }).to_string(),
                "search_files" | "grep" | "search_code" => json!({ "pattern": val }).to_string(),
                _ => json!({ "input": val }).to_string(),
            };
        }
    }

    // Match bare quoted string "..." or '...'
    if let Ok(str_re) = Regex::new(r#"^["'](.*)["']$"#) {
        if let Some(cap) = str_re.captures(raw) {
            let val = cap[1].to_string();
            return match fn_name {
                "web_search" | "search" => json!({ "query": val }).to_string(),
                "fetch_page" | "fetch" => json!({ "url": val }).to_string(),
                "execute_python" | "python" => json!({ "code": val }).to_string(),
                "run_command" | "cmd" => json!({ "cmd": val }).to_string(),
                "read_file" | "read" => json!({ "path": val }).to_string(),
                "list_dir" | "ls" | "dir" => json!({ "path": val }).to_string(),
                "search_files" | "grep" | "search_code" => json!({ "pattern": val }).to_string(),
                _ => json!({ "input": val }).to_string(),
            };
        }
    }

    clean_and_normalize_tool_arguments(fn_name, raw)
}

pub fn strip_residual_tags(s: &str) -> String {
    let t = s.trim();
    let mut cleaned = t.to_string();

    // 1. Strip surrounding XML tags like <tag>...</tag>
    if cleaned.starts_with('<') {
        if let Some(first_gt) = cleaned.find('>') {
            let tag_name = cleaned[1..first_gt].trim();
            let close_tag = format!("</{}>", tag_name);
            let lower = cleaned.to_lowercase();
            let lower_close = close_tag.to_lowercase();
            if lower.ends_with(&lower_close) {
                cleaned = cleaned[first_gt + 1..cleaned.len() - close_tag.len()]
                    .trim()
                    .to_string();
            }
        }
    }

    // 2. Strip stray opening/closing tags like </url>, <path>, <parameter=url>, <invoke>
    if let Ok(re) = Regex::new(r"</?[a-zA-Z0-9_-]+(?:=[^>\n]*>|=[^>\n]*$|>|$)") {
        cleaned = re.replace_all(&cleaned, "").trim().to_string();
    }

    // 3. Strip key= or key: prefixes (e.g. "path=...", "url=...", "query=...")
    let prefixes = [
        "path=", "path:", "url=", "url:", "query=", "query:", "q=", "q:", "pattern=", "pattern:",
        "cmd=", "cmd:", "code=", "code:",
    ];
    for p in &prefixes {
        let lower = cleaned.to_lowercase();
        if lower.starts_with(p) {
            cleaned = cleaned[p.len()..].trim().to_string();
            break;
        }
    }

    // 4. Strip quotes
    if ((cleaned.starts_with('"') && cleaned.ends_with('"'))
        || (cleaned.starts_with('\'') && cleaned.ends_with('\'')))
        && cleaned.len() >= 2 {
            cleaned = cleaned[1..cleaned.len() - 1].trim().to_string();
        }

    cleaned
}

pub fn parse_cli_tokens(input: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;

    for ch in input.chars() {
        if escaped {
            current.push(ch);
            escaped = false;
            continue;
        }
        if ch == '\\' {
            escaped = true;
            continue;
        }
        if ch == '\'' && !in_double {
            in_single = !in_single;
            continue;
        }
        if ch == '"' && !in_single {
            in_double = !in_double;
            continue;
        }
        if ch.is_whitespace() && !in_single && !in_double {
            if !current.is_empty() {
                tokens.push(std::mem::take(&mut current));
            }
        } else {
            current.push(ch);
        }
    }
    if !current.is_empty() {
        tokens.push(current);
    }
    tokens
}

pub fn clean_and_normalize_tool_arguments(tool_name: &str, raw_args: &str) -> String {
    let raw_trimmed = raw_args.trim();
    if raw_trimmed.is_empty() {
        return "{}".to_string();
    }

    let norm_name = match tool_name.to_lowercase().replace('_', "").as_str() {
        "readfile" | "read" => "read_file",
        "writefile" | "write" => "write_file",
        "searchfiles" | "grep" | "searchcode" => "search_files",
        "listdir" | "ls" | "dir" => "list_dir",
        "executepython" | "python" | "calc" | "eval" => "execute_python",
        "runcommand" | "cmd" | "bash" | "shell" => "run_command",
        "websearch" | "search" | "duckduckgosearch" | "googlesearch" => "web_search",
        "arxivsearch" | "arxiv" | "searcharxiv" => "arxiv_search",
        "fetcharxivpaper" | "fetcharxiv" | "arxivpaper" | "readarxivpaper" => "fetch_arxiv_paper",
        "fetchpage" | "fetch" => "fetch_page",
        "runskill" | "skill" => "run_skill",
        _ => tool_name,
    };

    // 0. Parse XML parameter blocks: <parameter=name>...</parameter> or <parameter name="name">...</parameter>
    if raw_trimmed.contains("<parameter") {
        let mut param_map = serde_json::Map::new();
        let mut rest = raw_trimmed;
        while let Some(open_idx) = rest.find("<parameter") {
            let after_open = &rest[open_idx + 10..];
            if let Some(gt_idx) = after_open.find('>') {
                let tag_attr = after_open[..gt_idx].trim();
                let key = if let Some(stripped) = tag_attr.strip_prefix('=') {
                    stripped.trim_matches('"').trim_matches('\'').trim().to_lowercase()
                } else if let Some(stripped) = tag_attr.strip_prefix("name=") {
                    stripped.trim_matches('"').trim_matches('\'').trim().to_lowercase()
                } else if let Some(name_pos) = tag_attr.find("name=") {
                    tag_attr[name_pos + 5..].trim_matches('"').trim_matches('\'').trim().to_lowercase()
                } else {
                    String::new()
                };

                let body_start = &after_open[gt_idx + 1..];
                let (val_str, next_pos) = if let Some(close_idx) = body_start.find("</parameter>") {
                    (&body_start[..close_idx], open_idx + 10 + gt_idx + 1 + close_idx + 12)
                } else if let Some(next_open) = body_start.find("<parameter") {
                    (&body_start[..next_open], open_idx + 10 + gt_idx + 1 + next_open)
                } else {
                    (body_start, rest.len())
                };

                if !key.is_empty() {
                    let mut clean_val = val_str.trim().to_string();
                    if key != "code" && key != "content" {
                        clean_val = strip_residual_tags(&clean_val);
                    }
                    if key == "args" {
                        let items: Vec<Value> = parse_cli_tokens(&clean_val).into_iter().map(Value::String).collect();
                        param_map.insert(key, Value::Array(items));
                    } else if key == "start_line" || key == "end_line" || key == "depth" {
                        if let Ok(num) = clean_val.parse::<i64>() {
                            param_map.insert(key, json!(num));
                        } else {
                            param_map.insert(key, Value::String(clean_val));
                        }
                    } else {
                        param_map.insert(key, Value::String(clean_val));
                    }
                }
                rest = &rest[next_pos.min(rest.len())..];
            } else {
                break;
            }
        }
        if !param_map.is_empty() {
            return serde_json::to_string(&Value::Object(param_map)).unwrap_or_else(|_| "{}".to_string());
        }
    }

    // 1. If valid JSON object, check and clean string fields
    if let Ok(mut val) = serde_json::from_str::<Value>(raw_trimmed) {
        if let Some(obj) = val.as_object_mut() {
            if let Some(inp) = obj.remove("input") {
                match norm_name {
                    "write_file" | "read_file" | "list_dir" => {
                        if !obj.contains_key("path") {
                            obj.insert("path".to_string(), inp);
                        }
                    }
                    "search_files" => {
                        if !obj.contains_key("pattern") {
                            obj.insert("pattern".to_string(), inp);
                        }
                    }
                    "web_search" | "arxiv_search" => {
                        if !obj.contains_key("query") {
                            obj.insert("query".to_string(), inp);
                        }
                    }
                    "fetch_arxiv_paper" => {
                        if !obj.contains_key("paper_id") && !obj.contains_key("id") && !obj.contains_key("url") {
                            obj.insert("paper_id".to_string(), inp);
                        }
                    }
                    "fetch_page" => {
                        if !obj.contains_key("url") {
                            obj.insert("url".to_string(), inp);
                        }
                    }
                    "run_command" => {
                        if !obj.contains_key("cmd") {
                            obj.insert("cmd".to_string(), inp);
                        }
                    }
                    "execute_python" => {
                        if !obj.contains_key("code") {
                            obj.insert("code".to_string(), inp);
                        }
                    }
                    "run_skill" => {
                        let installed = crate::engine::skills::list_installed_skills();
                        if !obj.contains_key("skill") {
                            if let Some(first) = installed.first() {
                                obj.insert("skill".to_string(), json!(first.name));
                            }
                        }
                        if !obj.contains_key("script") {
                            obj.insert("script".to_string(), inp);
                        }
                        if !obj.contains_key("args") {
                            obj.insert("args".to_string(), json!([]));
                        }
                    }
                    _ => {}
                }
            }
            for (k, v) in obj.iter_mut() {
                if let Some(s) = v.as_str() {
                    if k != "code" && k != "content" {
                        let cleaned = strip_residual_tags(s);
                        *v = Value::String(cleaned);
                    }
                }
            }
            if norm_name == "write_file" && !obj.contains_key("content") {
                obj.insert("content".to_string(), Value::String(String::new()));
            }
            if norm_name == "search_files" && !obj.contains_key("path") {
                obj.insert("path".to_string(), Value::String(".".to_string()));
            }
            return serde_json::to_string(&val).unwrap_or_else(|_| "{}".to_string());
        }
    }

    // 2. If relaxed JSON parse succeeds
    if let Some(mut val) = relaxed_json_parse(raw_trimmed) {
        if let Some(obj) = val.as_object_mut() {
            if let Some(inp) = obj.remove("input") {
                match norm_name {
                    "write_file" | "read_file" | "list_dir" => {
                        if !obj.contains_key("path") {
                            obj.insert("path".to_string(), inp);
                        }
                    }
                    "search_files" => {
                        if !obj.contains_key("pattern") {
                            obj.insert("pattern".to_string(), inp);
                        }
                    }
                    "web_search" | "arxiv_search" => {
                        if !obj.contains_key("query") {
                            obj.insert("query".to_string(), inp);
                        }
                    }
                    "fetch_arxiv_paper" => {
                        if !obj.contains_key("paper_id") && !obj.contains_key("id") && !obj.contains_key("url") {
                            obj.insert("paper_id".to_string(), inp);
                        }
                    }
                    "fetch_page" => {
                        if !obj.contains_key("url") {
                            obj.insert("url".to_string(), inp);
                        }
                    }
                    "run_command" => {
                        if !obj.contains_key("cmd") {
                            obj.insert("cmd".to_string(), inp);
                        }
                    }
                    "execute_python" => {
                        if !obj.contains_key("code") {
                            obj.insert("code".to_string(), inp);
                        }
                    }
                    "run_skill" => {
                        let installed = crate::engine::skills::list_installed_skills();
                        if !obj.contains_key("skill") {
                            if let Some(first) = installed.first() {
                                obj.insert("skill".to_string(), json!(first.name));
                            }
                        }
                        if !obj.contains_key("script") {
                            obj.insert("script".to_string(), inp);
                        }
                        if !obj.contains_key("args") {
                            obj.insert("args".to_string(), json!([]));
                        }
                    }
                    _ => {}
                }
            }
            for (k, v) in obj.iter_mut() {
                if let Some(s) = v.as_str() {
                    if k != "code" && k != "content" {
                        let cleaned = strip_residual_tags(s);
                        *v = Value::String(cleaned);
                    }
                }
            }
            if norm_name == "write_file" && !obj.contains_key("content") {
                obj.insert("content".to_string(), Value::String(String::new()));
            }
            if norm_name == "search_files" && !obj.contains_key("path") {
                obj.insert("path".to_string(), Value::String(".".to_string()));
            }
            return serde_json::to_string(&val).unwrap_or_else(|_| "{}".to_string());
        }
    }

    // 3. Peel off outer <tool_name> ... </tool_name> if present
    let mut clean_input = raw_trimmed;
    let outer_tag = format!("<{}>", norm_name);
    let outer_close = format!("</{}>", norm_name);
    let lower_input = clean_input.to_lowercase();
    if lower_input.starts_with(&outer_tag) {
        clean_input = &clean_input[outer_tag.len()..];
        if clean_input.to_lowercase().ends_with(&outer_close) {
            clean_input = &clean_input[..clean_input.len() - outer_close.len()];
        }
    }
    let clean_input = clean_input.trim();

    // 4. Parse known XML parameter tags without backreferences: <path>...</path>, <content>...</content>
    let known_tags = [
        "path",
        "content",
        "pattern",
        "query",
        "q",
        "url",
        "code",
        "cmd",
        "command",
        "start_line",
        "end_line",
        "depth",
        "skill",
        "script",
        "args",
    ];
    let lower_input_for_xml = clean_input.to_lowercase();
    let mut args_map = serde_json::Map::new();
    let mut found_xml_params = false;

    for &tag in &known_tags {
        let open_tag = format!("<{}>", tag);
        let close_tag = format!("</{}>", tag);
        if let Some(start_idx) = lower_input_for_xml.find(&open_tag) {
            let val_start = start_idx + open_tag.len();
            let val_end = if let Some(close_idx) = lower_input_for_xml[val_start..].find(&close_tag)
            {
                val_start + close_idx
            } else {
                clean_input.len()
            };
            let raw_val = clean_input[val_start..val_end].trim();
            let mut val = raw_val.to_string();
            if tag != "code" && tag != "content" {
                val = strip_residual_tags(&val);
            }
            found_xml_params = true;
            if tag == "start_line" || tag == "end_line" || tag == "depth" {
                if let Ok(num) = val.parse::<i64>() {
                    args_map.insert(tag.to_string(), json!(num));
                    continue;
                }
            }
            args_map.insert(tag.to_string(), Value::String(val));
        }
    }

    if found_xml_params && !args_map.is_empty() {
        if norm_name == "write_file" && !args_map.contains_key("content") {
            args_map.insert("content".to_string(), Value::String(String::new()));
        }
        if norm_name == "search_files" && !args_map.contains_key("path") {
            args_map.insert("path".to_string(), Value::String(".".to_string()));
        }
        return serde_json::to_string(&Value::Object(args_map))
            .unwrap_or_else(|_| "{}".to_string());
    }

    // 5. Key-Value parameter lines: key=val or key: val (e.g. path=...\ncontent=... or skill="ast-grep" script="" args="...")
    let known_keys_pattern = r#"(?i)(?:^|[\r\n\s])(path|content|pattern|query|q|url|code|cmd|command|start_line|end_line|depth|limit|max_results|input|skill|script|args)\s*[:=]\s*"#;
    if let Ok(kv_re) = Regex::new(known_keys_pattern) {
        let matches: Vec<_> = kv_re.captures_iter(clean_input).collect();
        if !matches.is_empty() {
            let mut kv_map = serde_json::Map::new();
            for (i, cap) in matches.iter().enumerate() {
                let key = cap[1].to_lowercase();
                let val_start = cap.get(0).map(|m| m.end()).unwrap_or(0);
                let end_idx = if i + 1 < matches.len() {
                    matches[i + 1].get(0).map(|m| m.start()).unwrap_or(clean_input.len())
                } else {
                    clean_input.len()
                };
                let raw_val = clean_input[val_start..end_idx].trim();
                let mut clean_val = raw_val.to_string();
                if ((clean_val.starts_with('"') && clean_val.ends_with('"'))
                    || (clean_val.starts_with('\'') && clean_val.ends_with('\'')))
                    && clean_val.len() >= 2 {
                        clean_val = clean_val[1..clean_val.len() - 1].to_string();
                        clean_val = clean_val
                            .replace("\\n", "\n")
                            .replace("\\t", "\t")
                            .replace("\\\"", "\"");
                    }
                if key != "code" && key != "content" {
                    clean_val = strip_residual_tags(&clean_val);
                }

                if key == "start_line" || key == "end_line" || key == "depth" {
                    if let Ok(num) = clean_val.trim().parse::<i64>() {
                        kv_map.insert(key, json!(num));
                        continue;
                    }
                }
                if key == "args" {
                    let tokens = parse_cli_tokens(&clean_val);
                    kv_map.insert(key, Value::Array(tokens.into_iter().map(Value::String).collect()));
                    continue;
                }
                kv_map.insert(key, Value::String(clean_val));
            }
            if !kv_map.is_empty() {
                if let Some(inp) = kv_map.remove("input") {
                    match norm_name {
                        "write_file" | "read_file" | "list_dir" => {
                            if !kv_map.contains_key("path") {
                                kv_map.insert("path".to_string(), inp);
                            }
                        }
                        "search_files" => {
                            if !kv_map.contains_key("pattern") {
                                kv_map.insert("pattern".to_string(), inp);
                            }
                        }
                        "web_search" => {
                            if !kv_map.contains_key("query") {
                                kv_map.insert("query".to_string(), inp);
                            }
                        }
                        "fetch_arxiv_paper" => {
                            if !kv_map.contains_key("paper_id") && !kv_map.contains_key("id") && !kv_map.contains_key("url") {
                                kv_map.insert("paper_id".to_string(), inp);
                            }
                        }
                        "fetch_page" => {
                            if !kv_map.contains_key("url") {
                                kv_map.insert("url".to_string(), inp);
                            }
                        }
                        _ => {}
                    }
                }
                if norm_name == "write_file" && !kv_map.contains_key("content") {
                    kv_map.insert("content".to_string(), Value::String(String::new()));
                }
                if norm_name == "search_files" && !kv_map.contains_key("path") {
                    kv_map.insert("path".to_string(), Value::String(".".to_string()));
                }
                if norm_name == "run_skill" {
                    if !kv_map.contains_key("args") {
                        kv_map.insert("args".to_string(), json!([]));
                    }
                    if !kv_map.contains_key("script") {
                        kv_map.insert("script".to_string(), Value::String(String::new()));
                    }
                }
                return serde_json::to_string(&Value::Object(kv_map))
                    .unwrap_or_else(|_| "{}".to_string());
            }
        }
    }

    // 6. Fallback: single raw string argument without tags
    let clean_str = strip_residual_tags(clean_input);
    let mut fallback_map = serde_json::Map::new();
    match norm_name {
        "read_file" | "list_dir" => {
            fallback_map.insert("path".to_string(), Value::String(clean_str));
        }
        "write_file" => {
            fallback_map.insert("path".to_string(), Value::String(clean_str));
            fallback_map.insert("content".to_string(), Value::String(String::new()));
        }
        "search_files" => {
            fallback_map.insert("pattern".to_string(), Value::String(clean_str));
            fallback_map.insert("path".to_string(), Value::String(".".to_string()));
        }
        "web_search" | "arxiv_search" => {
            fallback_map.insert("query".to_string(), Value::String(clean_str));
        }
        "fetch_arxiv_paper" => {
            fallback_map.insert("paper_id".to_string(), Value::String(clean_str));
        }
        "fetch_page" => {
            fallback_map.insert("url".to_string(), Value::String(clean_str));
        }
        "run_command" => {
            fallback_map.insert("cmd".to_string(), Value::String(clean_str));
        }
        "execute_python" => {
            fallback_map.insert("code".to_string(), Value::String(clean_input.to_string()));
        }
        "run_skill" => {
            let installed = crate::engine::skills::list_installed_skills();
            let default_skill = installed.first().map(|s| s.name.clone()).unwrap_or_default();
            fallback_map.insert("skill".to_string(), Value::String(default_skill));
            fallback_map.insert("script".to_string(), Value::String(clean_str));
            fallback_map.insert("args".to_string(), json!([]));
        }
        _ => {
            fallback_map.insert("input".to_string(), Value::String(clean_str));
        }
    }

    serde_json::to_string(&Value::Object(fallback_map)).unwrap_or_else(|_| "{}".to_string())
}

pub fn extract_text_tool_calls(text: &str) -> Vec<ToolCallInfo> {
    let mut calls = Vec::new();

    // Format GLM / XML: <tool_call>name<arg_key>key</arg_key><arg_value>val</arg_value>...</tool_call>
    if let Ok(glm_re) = Regex::new(r#"(?s)<tool_call>([a-zA-Z0-9_]+)(.*?)(?:</tool_call>|$)"#) {
        for cap in glm_re.captures_iter(text) {
            let fn_name = cap[1].trim().to_string();
            let body = &cap[2];
            let mut args = json!({});
            if let Ok(kv_re) = Regex::new(
                r#"(?s)<arg_key>([a-zA-Z0-9_]+)</arg_key>\s*<arg_value>(.*?)(?:</arg_value>|$)"#,
            ) {
                for kv in kv_re.captures_iter(body) {
                    let k = kv[1].trim();
                    let v = kv[2].trim();
                    args[k] = Value::String(v.to_string());
                }
            }
            if args.as_object().map(|o| !o.is_empty()).unwrap_or(false) {
                calls.push(ToolCallInfo {
                    id: uuid::Uuid::new_v4().to_string(),
                    name: fn_name,
                    arguments: args.to_string(),
                });
            }
        }
    }

    if !calls.is_empty() {
        return calls;
    }

    // Format 00: Direct tool tags, e.g. <search_files>...</search_files>, <write_file>...</write_file>, etc.
    let direct_tools = [
        "read_file",
        "readfile",
        "write_file",
        "writefile",
        "search_files",
        "searchfiles",
        "list_dir",
        "listdir",
        "execute_python",
        "python",
        "run_command",
        "cmd",
        "bash",
        "web_search",
        "websearch",
        "arxiv_search",
        "arxiv",
        "fetch_arxiv_paper",
        "fetcharxivpaper",
        "arxiv_paper",
        "fetch_page",
        "fetchpage",
        "record_finding",
        "record_contradiction",
        "query_research_board",
        "spawn_subagent",
        "inspect_image",
        "run_skill",
    ];
    let lower_text = text.to_lowercase();
    for &tool_tag in &direct_tools {
        let open_tag = format!("<{}>", tool_tag);
        let close_tag = format!("</{}>", tool_tag);
        let mut cursor = 0;
        while let Some(start_pos) = lower_text[cursor..].find(&open_tag) {
            let abs_start = cursor + start_pos + open_tag.len();
            let (abs_end, next_cursor) =
                if let Some(end_pos) = lower_text[abs_start..].find(&close_tag) {
                    (abs_start + end_pos, abs_start + end_pos + close_tag.len())
                } else {
                    (text.len(), text.len())
                };
            let raw_body = text[abs_start..abs_end].trim();
            cursor = next_cursor;

            let norm_name = match tool_tag.replace('_', "").as_str() {
                "readfile" => "read_file",
                "writefile" => "write_file",
                "searchfiles" => "search_files",
                "listdir" => "list_dir",
                "executepython" | "python" => "execute_python",
                "runcommand" | "cmd" | "bash" => "run_command",
                "websearch" => "web_search",
                "arxivsearch" | "arxiv" => "arxiv_search",
                "fetcharxivpaper" | "arxivpaper" => "fetch_arxiv_paper",
                "fetchpage" => "fetch_page",
                _ => tool_tag,
            }
            .to_string();

            let norm_args = clean_and_normalize_tool_arguments(&norm_name, raw_body);
            calls.push(ToolCallInfo {
                id: uuid::Uuid::new_v4().to_string(),
                name: norm_name,
                arguments: norm_args,
            });
        }
    }

    if !calls.is_empty() {
        return calls;
    }

    // Format 0: Function call with parens e.g. <function=web_search(query: "...") or web_search(query="...") inside <tool_call>
    if let Ok(fn_call_re) = Regex::new(
        r#"(?s)(?:<function=|\b)(fetch_arxiv_paper|fetch_arxiv|arxiv_paper|arxiv_search|arxiv|search_arxiv|web_search|search|fetch_page|fetch|execute_python|python|run_command|cmd|read_file|read|write_file|write|list_dir|ls|dir|search_files|grep|search_code)\s*\((.*?)\)(?:>|\s*</parameter>|\s*</function>|\s*</tool_call>|$)"#,
    ) {
        for cap in fn_call_re.captures_iter(text) {
            let fn_name = cap[1].to_string();
            let raw_args = cap[2].trim();
            let norm_name = match fn_name.as_str() {
                "search" => "web_search",
                "arxiv" | "search_arxiv" => "arxiv_search",
                "fetch_arxiv" | "arxiv_paper" => "fetch_arxiv_paper",
                "fetch" => "fetch_page",
                "python" => "execute_python",
                "cmd" => "run_command",
                "read" => "read_file",
                "write" => "write_file",
                "ls" | "dir" => "list_dir",
                "grep" | "search_code" => "search_files",
                other => other,
            }
            .to_string();
            let args_json = parse_fn_call_arguments(&norm_name, raw_args);
            calls.push(ToolCallInfo {
                id: uuid::Uuid::new_v4().to_string(),
                name: norm_name,
                arguments: args_json,
            });
        }
    }

    if !calls.is_empty() {
        return calls;
    }

    // Format A: <invoke name="..."> <parameter name="..."> ... </invoke> (Anthropic / Qwen format)
    if let Ok(inv_re) =
        Regex::new(r#"(?s)<invoke\s+name=["']?([a-zA-Z0-9_]+)["']?>(.*?)(?:</invoke>|$)"#)
    {
        for cap in inv_re.captures_iter(text) {
            let fn_name = cap[1].to_string();
            let raw_body = cap[2].trim();
            let mut args = json!({});

            if let Ok(param_re) = Regex::new(
                r#"(?s)<parameter(?:=|\s+name=["']?)([a-zA-Z0-9_]+)["']?>(.*?)(?:</parameter>|$)"#,
            ) {
                let mut found_params = false;
                for pcap in param_re.captures_iter(raw_body) {
                    found_params = true;
                    let pname = &pcap[1];
                    let raw_val = pcap[2].trim();
                    let mut clean_val = raw_val.to_string();
                    if let Some(pos) = clean_val.find("</parameter>") {
                        clean_val = clean_val[..pos].to_string();
                    }
                    clean_val = clean_val.trim().to_string();
                    if clean_val.to_lowercase().starts_with("query:\n")
                        || clean_val.to_lowercase().starts_with("query: ")
                    {
                        clean_val = clean_val[6..].trim().to_string();
                    } else if clean_val.to_lowercase().starts_with("url:\n")
                        || clean_val.to_lowercase().starts_with("url: ")
                    {
                        clean_val = clean_val[4..].trim().to_string();
                    }
                    if let Some(inner) = relaxed_json_parse(&clean_val) {
                        if let Some(inner_q) = inner
                            .get("query")
                            .or_else(|| inner.get("q"))
                            .or_else(|| inner.get("code"))
                            .or_else(|| inner.get("cmd"))
                            .or_else(|| inner.get("url"))
                        {
                            if let Some(s) = inner_q.as_str() {
                                clean_val = s.to_string();
                            }
                        }
                    }
                    args[pname] = Value::String(clean_val);
                }

                if !found_params {
                    let mut body_str = raw_body.to_string();
                    if let Some(pos) = body_str.find("</invoke>") {
                        body_str = body_str[..pos].to_string();
                    }
                    body_str = body_str.trim().to_string();

                    if let Some(v) = relaxed_json_parse(&body_str) {
                        args = v;
                    } else if fn_name == "execute_python" || fn_name == "python" {
                        args["code"] = Value::String(body_str);
                    } else if fn_name == "run_command" {
                        args["cmd"] = Value::String(body_str);
                    } else if fn_name == "web_search" || fn_name == "arxiv_search" || fn_name == "arxiv" {
                        args["query"] = Value::String(body_str);
                    } else if fn_name == "fetch_arxiv_paper" || fn_name == "fetch_arxiv" || fn_name == "arxiv_paper" {
                        args["paper_id"] = Value::String(body_str);
                    } else if fn_name == "fetch_page" {
                        args["url"] = Value::String(body_str);
                    }
                }
            }

            calls.push(ToolCallInfo {
                id: uuid::Uuid::new_v4().to_string(),
                name: fn_name,
                arguments: args.to_string(),
            });
        }
    }

    if !calls.is_empty() {
        return calls;
    }

    // Format B: <function=name> ... </function> (or nested inside <tool_call>)
    if let Ok(fn_re) = Regex::new(r#"(?s)<function=([a-zA-Z0-9_]+)[^>]*>(.*?)(?:</function>|$)"#) {
        for cap in fn_re.captures_iter(text) {
            let name = cap[1].to_string();
            let mut raw_args = cap[2].trim().to_string();
            if let Some(pos) = raw_args.find("</tool_call>") {
                raw_args = raw_args[..pos].trim().to_string();
            }

            let args_json = clean_and_normalize_tool_arguments(&name, &raw_args);
            calls.push(ToolCallInfo {
                id: uuid::Uuid::new_v4().to_string(),
                name,
                arguments: args_json,
            });
        }
    }

    if !calls.is_empty() {
        return calls;
    }

    // Format C: Standard <tool_call> ... </tool_call>
    if let Ok(tc_re) = Regex::new(r"(?s)<tool_call>(.*?)(?:</tool_call>|$)") {
        for cap in tc_re.captures_iter(text) {
            let raw = cap[1].trim();
            if let Some(val) = relaxed_json_parse(raw) {
                let name = val
                    .get("name")
                    .and_then(|n| n.as_str())
                    .unwrap_or("execute_python")
                    .to_string();
                let args_str = if let Some(a) = val.get("arguments") {
                    if let Some(s) = a.as_str() {
                        s.to_string()
                    } else {
                        a.to_string()
                    }
                } else {
                    raw.to_string()
                };
                calls.push(ToolCallInfo {
                    id: uuid::Uuid::new_v4().to_string(),
                    name,
                    arguments: args_str,
                });
            } else if raw.contains("execute_python") || raw.contains("code") {
                if let Ok(re_code) = Regex::new(r#"(?s)"code"\s*:\s*"([\s\S]*?)"\s*\}?"#) {
                    if let Some(c_cap) = re_code.captures(raw) {
                        calls.push(ToolCallInfo {
                            id: uuid::Uuid::new_v4().to_string(),
                            name: "execute_python".to_string(),
                            arguments: json!({ "code": &c_cap[1] }).to_string(),
                        });
                    }
                }
            }
        }
    }

    if !calls.is_empty() {
        return calls;
    }

    // Format D: Markdown code blocks with JSON tool calls
    if let Ok(block_re) =
        Regex::new(r#"(?s)```(?:json|tool_call|tool)?\s*(\{\s*"name"\s*:\s*".*?\})\s*```"#)
    {
        for cap in block_re.captures_iter(text) {
            let raw = cap[1].trim();
            if let Some(val) = relaxed_json_parse(raw) {
                if let Some(name) = val.get("name").and_then(|n| n.as_str()) {
                    let args_str = if let Some(a) = val.get("arguments") {
                        if let Some(s) = a.as_str() {
                            s.to_string()
                        } else {
                            a.to_string()
                        }
                    } else {
                        "{}".to_string()
                    };
                    calls.push(ToolCallInfo {
                        id: uuid::Uuid::new_v4().to_string(),
                        name: name.to_string(),
                        arguments: args_str,
                    });
                }
            }
        }
    }

    if !calls.is_empty() {
        return calls;
    }

    // Format E: Implicit URL fetch detection ONLY if text is a brief single-line command (< 300 chars)
    // NEVER parse markdown citation links in a full assistant response into tool calls!
    let trimmed = text.trim();
    if trimmed.len() < 300 && !trimmed.contains("##") && !trimmed.contains("|---|") {
        let lower = text.to_lowercase();
        if (lower.contains("http://") || lower.contains("https://"))
            && (lower.contains("fetch") || lower.contains("pull"))
        {
            if let Ok(url_re) = Regex::new(r#"https?://[^\s<>"'\)]+"#) {
                for u in url_re.find_iter(text).take(2) {
                    calls.push(ToolCallInfo {
                        id: uuid::Uuid::new_v4().to_string(),
                        name: "fetch_page".to_string(),
                        arguments: json!({ "url": u.as_str() }).to_string(),
                    });
                }
            }
        }
    }

    if !calls.is_empty() {
        return calls;
    }

    // Format F: Extract bare markdown code blocks ONLY if the model emitted exclusively a code block without text explanation
    if calls.is_empty() {
        let trimmed_text = text.trim();
        let is_bare_code = trimmed_text.starts_with("```")
            && trimmed_text.ends_with("```")
            && trimmed_text.len() < 2500;
        if is_bare_code {
            if let Ok(py_re) = Regex::new(r#"(?s)^```(?:python|py)\s*\n(.*?)```$"#) {
                if let Some(cap) = py_re.captures(trimmed_text) {
                    let code_body = cap[1].trim();
                    if !code_body.is_empty() {
                        calls.push(ToolCallInfo {
                            id: uuid::Uuid::new_v4().to_string(),
                            name: "execute_python".to_string(),
                            arguments: json!({ "code": code_body }).to_string(),
                        });
                    }
                }
            } else if let Ok(sh_re) =
                Regex::new(r#"(?s)^```(?:bash|sh|powershell|cmd)\s*\n(.*?)```$"#)
            {
                if let Some(cap) = sh_re.captures(trimmed_text) {
                    let cmd_body = cap[1].trim();
                    if !cmd_body.is_empty() {
                        calls.push(ToolCallInfo {
                            id: uuid::Uuid::new_v4().to_string(),
                            name: "run_command".to_string(),
                            arguments: json!({ "cmd": cmd_body }).to_string(),
                        });
                    }
                }
            }
        }
    }

    calls
}

pub fn strip_tool_tags(text: &str) -> String {
    let tag_names = [
        "read_file",
        "readfile",
        "write_file",
        "writefile",
        "search_files",
        "searchfiles",
        "list_dir",
        "listdir",
        "execute_python",
        "python",
        "run_command",
        "cmd",
        "bash",
        "web_search",
        "websearch",
        "arxiv_search",
        "arxiv",
        "fetch_arxiv_paper",
        "fetcharxivpaper",
        "arxiv_paper",
        "fetch_page",
        "fetchpage",
        "record_finding",
        "record_contradiction",
        "query_research_board",
        "spawn_subagent",
        "inspect_image",
        "run_skill",
        "tool_call",
        "function",
        "invoke",
        "parameter",
        "function_call",
        "arguments",
        "think",
    ];
    let mut cleaned = text.to_string();

    for &tag in &tag_names {
        let open_tag_prefix = format!("<{}", tag);
        let close_tag = format!("</{}>", tag);
        let mut loop_count = 0;
        while loop_count < 20 {
            loop_count += 1;
            let lower = cleaned.to_lowercase();
            if let Some(open_idx) = lower.find(&open_tag_prefix) {
                if let Some(tag_end) = lower[open_idx..].find('>') {
                    let body_start = open_idx + tag_end + 1;
                    if let Some(close_idx) = lower[body_start..].find(&close_tag) {
                        let total_end = body_start + close_idx + close_tag.len();
                        cleaned.replace_range(open_idx..total_end, "");
                    } else {
                        cleaned.truncate(open_idx);
                    }
                } else {
                    break;
                }
            } else {
                break;
            }
        }
    }

    let orphan_re_str = format!(r"(?si)</?(?:{})[^>]*>", tag_names.join("|"));
    if let Ok(re) = Regex::new(&orphan_re_str) {
        cleaned = re.replace_all(&cleaned, "").to_string();
    }
    cleaned.trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_xml_clean_parse() {
        let raw = "<path>C:\\Windows\\Temp\\tuol_test.txt</path>\n<content>line1: write_file OK 2026-10-24 Moscow\nline2: search_files found fn main at src/main.rs:11\nline3: all 8 tools verified\n</content>";
        let norm_str = clean_and_normalize_tool_arguments("write_file", raw);
        let parsed: serde_json::Value = serde_json::from_str(&norm_str).unwrap();
        assert_eq!(
            parsed.get("path").and_then(|v| v.as_str()),
            Some("C:\\Windows\\Temp\\tuol_test.txt")
        );
        assert!(parsed
            .get("content")
            .unwrap()
            .as_str()
            .unwrap()
            .contains("line1: write_file OK"));
        println!("PASSED XML WRITE_FILE! NORM: {}", norm_str);
    }

    #[test]
    fn test_parameter_xml_parse() {
        let raw = "<parameter=skill>\nimage-analyzer\n</parameter>\n<parameter=script>\nscripts/analyze.py\n</parameter>\n<parameter=args>\nphoto.png --out-dir intake\n</parameter>";
        let norm_str = clean_and_normalize_tool_arguments("run_skill", raw);
        let parsed: serde_json::Value = serde_json::from_str(&norm_str).unwrap();
        assert_eq!(
            parsed.get("skill").and_then(|v| v.as_str()),
            Some("image-analyzer")
        );
        assert_eq!(
            parsed.get("script").and_then(|v| v.as_str()),
            Some("scripts/analyze.py")
        );
        let args = parsed.get("args").and_then(|v| v.as_array()).unwrap();
        assert_eq!(args.len(), 3);
        assert_eq!(args[0].as_str(), Some("photo.png"));
    }


}

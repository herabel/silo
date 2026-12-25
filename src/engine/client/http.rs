use super::parser::{clean_and_normalize_tool_arguments, extract_text_tool_calls, strip_tool_tags};
use super::tool_defs::build_tool_definitions_for_security;
use super::{ModelInfo, StreamUpdate, ToolCallInfo};
use crate::engine::stream_parser::{ParsedChunk, StreamParser};
use crate::session::{ChatMessage, SecurityLevel};
use futures_util::StreamExt;
use reqwest::Client;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::LazyLock;
use std::time::Duration;
use tokio::sync::mpsc::UnboundedSender;
use tokio_util::sync::CancellationToken;

static HTTP_CLIENT: LazyLock<Client> = LazyLock::new(|| {
    Client::builder()
        .connect_timeout(Duration::from_secs(15))
        .build()
        .unwrap_or_default()
});

const STREAM_CHUNK_IDLE_TIMEOUT: Duration = Duration::from_secs(180);
const MAX_TRANSIENT_RETRIES: usize = 2;

pub struct CompletionRequest<'a> {
    pub base_url: &'a str,
    pub api_key: Option<&'a str>,
    pub model: &'a str,
    pub system_prompt: &'a str,
    pub messages: &'a [ChatMessage],
    pub enable_tools: bool,
    pub forced_tool: Option<String>,
    pub security_level: SecurityLevel,
    pub context_window_tokens: usize,
    pub max_output_tokens: usize,
    pub temperature_override: Option<f32>,
    pub top_p_override: Option<f32>,
    pub reasoning_effort_override: Option<&'a str>,
}

pub async fn fetch_available_models(base_url: &str, api_key: Option<&str>) -> Vec<ModelInfo> {
    let client = Client::builder()
        .timeout(std::time::Duration::from_secs(4))
        .build()
        .unwrap_or_default();

    let clean_base = base_url.trim().trim_end_matches('/');
    let mut models = Vec::new();

    // 1. Try native api/v0/models if not ending in /v1 (LM Studio convention)
    if !clean_base.ends_with("/v1") {
        let mut req = client.get(format!("{}/api/v0/models", clean_base));
        if let Some(key) = api_key {
            if !key.trim().is_empty() {
                req = req.header("Authorization", format!("Bearer {}", key.trim()));
            }
        }
        if let Ok(resp) = req.send().await {
            if let Ok(val) = resp.json::<Value>().await {
                if let Some(arr) = val.get("data").and_then(|d| d.as_array()) {
                    for item in arr {
                        if let Some(id) = item.get("id").and_then(|s| s.as_str()) {
                            let state = item.get("state").and_then(|s| s.as_str()).unwrap_or("");
                            let is_loaded = state == "loaded";
                            models.push(ModelInfo {
                                id: id.to_string(),
                                is_loaded,
                            });
                        }
                    }
                }
            }
        }
    }

    // 2. Standard OpenAI /v1/models (llama.cpp, Ollama, vLLM, OpenRouter, Groq, etc.)
    if models.is_empty() {
        let v1_url = if clean_base.ends_with("/v1") {
            format!("{}/models", clean_base)
        } else {
            format!("{}/v1/models", clean_base)
        };
        let mut req = client.get(&v1_url);
        if let Some(key) = api_key {
            if !key.trim().is_empty() {
                req = req.header("Authorization", format!("Bearer {}", key.trim()));
            }
        }
        if let Ok(resp) = req.send().await {
            if let Ok(val) = resp.json::<Value>().await {
                if let Some(arr) = val.get("data").and_then(|d| d.as_array()) {
                    for item in arr {
                        if let Some(id) = item.get("id").and_then(|s| s.as_str()) {
                            models.push(ModelInfo {
                                id: id.to_string(),
                                is_loaded: true,
                            });
                        }
                    }
                }
            }
        }
    }

    models
}


pub async fn stream_completion(
    req_cfg: CompletionRequest<'_>,
    tx: UnboundedSender<StreamUpdate>,
    cancel_token: CancellationToken,
) {
    let CompletionRequest {
        base_url,
        api_key,
        model,
        system_prompt,
        messages,
        enable_tools,
        forced_tool,
        security_level,
        context_window_tokens,
        max_output_tokens,
        temperature_override,
        top_p_override,
        reasoning_effort_override,
    } = req_cfg;

    let client = &*HTTP_CLIENT;
    let clean_base = base_url.trim().trim_end_matches('/');
    let url = if clean_base.ends_with("/v1") {
        format!("{}/chat/completions", clean_base)
    } else {
        format!("{}/v1/chat/completions", clean_base)
    };

    let payload_messages = crate::engine::context_governor::build_governed_payload_messages(
        messages,
        system_prompt,
        context_window_tokens,
        max_output_tokens,
        enable_tools,
    );

    let is_inkling = model.to_lowercase().contains("inkling");
    let (default_temp, default_top_p, default_effort) = if is_inkling {
        (1.0_f32, 1.0_f32, Some("low"))
    } else {
        (0.3_f32, 0.9_f32, None)
    };

    let temperature = temperature_override.unwrap_or(default_temp);
    let top_p = top_p_override.unwrap_or(default_top_p);
    let reasoning_effort = reasoning_effort_override.or(default_effort);

    let est_prompt_tokens: usize = payload_messages
        .iter()
        .map(|m| {
            m.get("content")
                .and_then(|v| v.as_str())
                .map(|s| s.len() / 4 + 12)
                .unwrap_or(16)
        })
        .sum();
    let available_for_output = context_window_tokens
        .saturating_sub(est_prompt_tokens)
        .max(512);
    let effective_max_tokens = max_output_tokens.min(available_for_output).max(256);

    let mut body = json!({
        "model": model,
        "messages": payload_messages,
        "temperature": temperature,
        "top_p": top_p,
        "max_tokens": effective_max_tokens,
        "stream": true,
    });

    if let Some(effort) = reasoning_effort {
        body["reasoning_effort"] = json!(effort);
    }

    if enable_tools {
        let base_tools = build_tool_definitions_for_security(security_level);
        let tools = if let Some(tool_name) = &forced_tool {
            let filtered: Vec<Value> = base_tools
                .iter()
                .filter(|t| {
                    t.get("function")
                        .and_then(|f| f.get("name"))
                        .and_then(|n| n.as_str())
                        == Some(tool_name.as_str())
                })
                .cloned()
                .collect();
            if filtered.is_empty() {
                base_tools
            } else {
                filtered
            }
        } else {
            base_tools
        };

        body["tools"] = Value::Array(tools);
        body["tool_choice"] = if let Some(tool_name) = &forced_tool {
            json!({
                "type": "function",
                "function": { "name": tool_name }
            })
        } else {
            json!("auto")
        };
    }

    if let Ok(pretty) = serde_json::to_string_pretty(&body) {
        let _ = tx.send(StreamUpdate::Payload(pretty));
    }

    let start_time = std::time::Instant::now();
    let num_tools = if enable_tools {
        body.get("tools")
            .and_then(|t| t.as_array())
            .map(|a| a.len())
            .unwrap_or(0)
    } else {
        0
    };

    let _ = tx.send(StreamUpdate::Log(format!(
        "🚀 [API Req] Model: {} | Messages: {} | Tools: {}",
        model,
        payload_messages.len(),
        num_tools
    )));

    for (i, m) in payload_messages.iter().enumerate() {
        let r = m.get("role").and_then(|v| v.as_str()).unwrap_or("?");
        let (content_len, preview) = if let Some(s) = m.get("content").and_then(|v| v.as_str()) {
            let one_line = s.lines().next().unwrap_or("").trim();
            let p = if one_line.chars().count() > 40 {
                format!("{}...", one_line.chars().take(37).collect::<String>())
            } else {
                one_line.to_string()
            };
            (s.len(), p)
        } else if let Some(arr) = m.get("content").and_then(|v| v.as_array()) {
            let num_parts = arr.len();
            let num_images = arr
                .iter()
                .filter(|p| p.get("type").and_then(|t| t.as_str()) == Some("image_url"))
                .count();
            let text_preview = arr
                .iter()
                .find_map(|p| {
                    if p.get("type").and_then(|t| t.as_str()) == Some("text") {
                        p.get("text").and_then(|t| t.as_str())
                    } else {
                        None
                    }
                })
                .unwrap_or("");
            let approx_len = serde_json::to_string(arr).map(|s| s.len()).unwrap_or(0);
            (
                approx_len,
                format!("[{} parts, {} img] {}", num_parts, num_images, text_preview),
            )
        } else {
            (0, String::new())
        };

        let _ = tx.send(StreamUpdate::Log(format!(
            "   [{}] {:<9} ({} bytes) \"{}\"",
            i, r, content_len, preview
        )));
    }

    let mut resp_opt = None;
    for attempt in 0..=MAX_TRANSIENT_RETRIES {
        if cancel_token.is_cancelled() {
            let _ = tx.send(StreamUpdate::Error(
                "[Generation cancelled by user]".to_string(),
            ));
            return;
        }

        let mut req = client
            .post(&url)
            .header("Content-Type", "application/json")
            .json(&body);

        if let Some(key) = api_key {
            if !key.trim().is_empty() {
                req = req.header("Authorization", format!("Bearer {}", key.trim()));
            }
        }

        let send_res = tokio::select! {
            biased;
            _ = cancel_token.cancelled() => {
                let _ = tx.send(StreamUpdate::Log(
                    "🛑 [API Cancelled] Generation cancelled while waiting for server".to_string(),
                ));
                let _ = tx.send(StreamUpdate::Error(
                    "[Generation cancelled by user]".to_string(),
                ));
                return;
            }
            r = req.send() => r,
        };

        match send_res {
            Ok(r) => {
                let st = r.status();
                let transient_http = matches!(st.as_u16(), 429 | 502 | 503 | 504);
                if transient_http && attempt < MAX_TRANSIENT_RETRIES {
                    let wait_secs = 1u64 << attempt;
                    let _ = tx.send(StreamUpdate::Log(format!(
                        "[API Retry] HTTP {} (attempt {}/{}), retrying in {}s...",
                        st,
                        attempt + 1,
                        MAX_TRANSIENT_RETRIES,
                        wait_secs
                    )));
                    tokio::select! {
                        biased;
                        _ = cancel_token.cancelled() => {
                            let _ = tx.send(StreamUpdate::Error(
                                "[Generation cancelled by user]".to_string(),
                            ));
                            return;
                        }
                        _ = tokio::time::sleep(Duration::from_secs(wait_secs)) => {}
                    }
                    continue;
                }
                resp_opt = Some(r);
                break;
            }
            Err(e) => {
                if attempt < MAX_TRANSIENT_RETRIES && (e.is_connect() || e.is_timeout()) {
                    let wait_secs = 1u64 << attempt;
                    let _ = tx.send(StreamUpdate::Log(format!(
                        "[API Retry] Transient network error (attempt {}/{}): {}. Retrying in {}s...",
                        attempt + 1,
                        MAX_TRANSIENT_RETRIES,
                        e,
                        wait_secs
                    )));
                    tokio::select! {
                        biased;
                        _ = cancel_token.cancelled() => {
                            let _ = tx.send(StreamUpdate::Error(
                                "[Generation cancelled by user]".to_string(),
                            ));
                            return;
                        }
                        _ = tokio::time::sleep(Duration::from_secs(wait_secs)) => {}
                    }
                    continue;
                }
                let err_msg = format!("Network Error connecting to {}: {}", url, e);
                let _ = tx.send(StreamUpdate::Log(format!("❌ [API Error] {}", err_msg)));
                let _ = tx.send(StreamUpdate::Error(err_msg));
                return;
            }
        }
    }

    let Some(resp) = resp_opt else {
        let _ = tx.send(StreamUpdate::Error(
            "Failed to receive HTTP response after retries".to_string(),
        ));
        return;
    };

    let ttft_ms = start_time.elapsed().as_millis();
    let status_code = resp.status();
    let _ = tx.send(StreamUpdate::Log(format!(
        "📡 [API Resp] HTTP {} | TTFT: {}ms",
        status_code, ttft_ms
    )));

    if !resp.status().is_success() {
        let status = resp.status();
        let body_text = resp.text().await.unwrap_or_default();
        let trimmed_body = body_text.trim();
        let err_msg = if !trimmed_body.is_empty() {
            format!("HTTP {}: {}", status, trimmed_body)
        } else {
            format!("Server returned HTTP status: {}", status)
        };
        let _ = tx.send(StreamUpdate::Log(format!("❌ [API Error] {}", err_msg)));
        let _ = tx.send(StreamUpdate::Error(err_msg));
        return;
    }

    let mut byte_stream = resp.bytes_stream();
    let mut buffer = String::new();
    let mut stream_parser = StreamParser::new();
    let mut tool_calls_map: HashMap<usize, (String, String, String)> = HashMap::new();
    let mut raw_full_output = String::new();
    let mut last_finish_reason: Option<String> = None;
    let mut usage_info: Option<(u64, u64, u64)> = None;
    let mut chunk_count = 0usize;
    let mut first_token_time: Option<u64> = None;

    loop {
        let next_item = tokio::select! {
            biased;
            _ = cancel_token.cancelled() => {
                let _ = tx.send(StreamUpdate::Log(
                    "🛑 [API Cancelled] Generation cancelled by user".to_string(),
                ));
                let _ = tx.send(StreamUpdate::Error(
                    "[Generation cancelled by user]".to_string(),
                ));
                return;
            }
            chunk_res = tokio::time::timeout(STREAM_CHUNK_IDLE_TIMEOUT, byte_stream.next()) => {
                match chunk_res {
                    Ok(Some(item)) => item,
                    Ok(None) => break,
                    Err(_) => {
                        let err_msg = format!(
                            "Stream stalled: no data received for {}s",
                            STREAM_CHUNK_IDLE_TIMEOUT.as_secs()
                        );
                        let _ = tx.send(StreamUpdate::Log(format!("❌ [Stream Timeout] {}", err_msg)));
                        let _ = tx.send(StreamUpdate::Error(err_msg));
                        return;
                    }
                }
            }
        };

        let bytes = match next_item {
            Ok(b) => b,
            Err(e) => {
                let err_msg = format!("Stream read error: {}", e);
                let _ = tx.send(StreamUpdate::Log(format!("❌ [Stream Error] {}", err_msg)));
                let _ = tx.send(StreamUpdate::Error(err_msg));
                return;
            }
        };

        buffer.push_str(&String::from_utf8_lossy(&bytes));

        while let Some(nl_pos) = buffer.find('\n') {
            let line = buffer[..nl_pos].trim().to_string();
            buffer = buffer[nl_pos + 1..].to_string();

            if line.is_empty() || line == "data: [DONE]" {
                continue;
            }

            if let Some(json_str) = line.strip_prefix("data: ") {
                if let Ok(val) = serde_json::from_str::<Value>(json_str) {
                    if let Some(choices) = val.get("choices").and_then(|c| c.as_array()) {
                        if let Some(first_choice) = choices.first() {
                            if let Some(fr) =
                                first_choice.get("finish_reason").and_then(|f| f.as_str())
                            {
                                last_finish_reason = Some(fr.to_string());
                            }
                        }
                    }
                    if let Some(usage) = val.get("usage") {
                        let pt = usage
                            .get("prompt_tokens")
                            .and_then(|v| v.as_u64())
                            .unwrap_or(0);
                        let ct = usage
                            .get("completion_tokens")
                            .and_then(|v| v.as_u64())
                            .unwrap_or(0);
                        let tt = usage
                            .get("total_tokens")
                            .and_then(|v| v.as_u64())
                            .unwrap_or(0);
                        usage_info = Some((pt, ct, tt));
                    }

                    if let Some(delta) = val
                        .get("choices")
                        .and_then(|c| c.get(0))
                        .and_then(|c| c.get("delta"))
                    {
                        // 1. Direct reasoning / reasoning_content field (OpenAI, DeepSeek, Z.ai, Aitunnel, OpenRouter)
                        let reasoning_opt = delta
                            .get("reasoning_content")
                            .or_else(|| delta.get("reasoning"))
                            .and_then(|r| r.as_str());

                        if let Some(reasoning) = reasoning_opt {
                            if !reasoning.is_empty() {
                                if first_token_time.is_none() {
                                    first_token_time = Some(start_time.elapsed().as_millis() as u64);
                                }
                                chunk_count += 1;
                                stream_parser.accumulated_thinking.push_str(reasoning);
                                let _ = tx.send(StreamUpdate::Thinking(reasoning.to_string()));
                            }
                        }

                        // 2. Native tool_calls chunks
                        if let Some(tool_calls) = delta.get("tool_calls").and_then(|t| t.as_array())
                        {
                            for tc in tool_calls {
                                if first_token_time.is_none() {
                                    first_token_time = Some(start_time.elapsed().as_millis() as u64);
                                }
                                chunk_count += 1;
                                let idx =
                                    tc.get("index").and_then(|i| i.as_u64()).unwrap_or(0) as usize;
                                let entry = tool_calls_map.entry(idx).or_insert_with(|| {
                                    (String::new(), String::new(), String::new())
                                });
                                if let Some(call_id) = tc.get("id").and_then(|s| s.as_str()) {
                                    entry.0.push_str(call_id);
                                }
                                if let Some(fn_obj) = tc.get("function") {
                                    if let Some(n) = fn_obj.get("name").and_then(|s| s.as_str()) {
                                        entry.1.push_str(n);
                                    }
                                    if let Some(a) =
                                        fn_obj.get("arguments").and_then(|s| s.as_str())
                                    {
                                        entry.2.push_str(a);
                                        let _ = tx.send(StreamUpdate::ToolDrafting(a.to_string()));
                                    }
                                }
                            }
                        }

                        // 3. Content tokens processed through stream_parser (filters out <think> and tool tags from screen!)
                        if let Some(content) = delta.get("content").and_then(|c| c.as_str()) {
                            if !content.is_empty() {
                                if first_token_time.is_none() {
                                    first_token_time = Some(start_time.elapsed().as_millis() as u64);
                                }
                                chunk_count += 1;
                                raw_full_output.push_str(content);
                                let parsed_events = stream_parser.push_chunk(content);
                                for ev in parsed_events {
                                    match ev {
                                        ParsedChunk::Content(clean_txt) => {
                                            let _ = tx.send(StreamUpdate::Token(clean_txt));
                                        }
                                        ParsedChunk::Thinking(think_txt) => {
                                            let _ = tx.send(StreamUpdate::Thinking(think_txt));
                                        }
                                        ParsedChunk::ToolDraft(draft_txt) => {
                                            let _ = tx.send(StreamUpdate::ToolDrafting(draft_txt));
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    for ev in stream_parser.flush() {
        match ev {
            ParsedChunk::Content(clean_txt) => {
                let _ = tx.send(StreamUpdate::Token(clean_txt));
            }
            ParsedChunk::Thinking(think_txt) => {
                let _ = tx.send(StreamUpdate::Thinking(think_txt));
            }
            ParsedChunk::ToolDraft(draft_txt) => {
                let _ = tx.send(StreamUpdate::ToolDrafting(draft_txt));
            }
        }
    }

    let elapsed = start_time.elapsed();
    let elapsed_ms = elapsed.as_millis();
    let total_tokens_emitted = usage_info
        .map(|(_, ct, _)| ct)
        .filter(|&ct| ct > 0)
        .unwrap_or(chunk_count as u64);

    let tps = if elapsed.as_secs_f64() > 0.05 && total_tokens_emitted > 0 {
        total_tokens_emitted as f64 / elapsed.as_secs_f64()
    } else {
        0.0
    };

    let finish_str = last_finish_reason.as_deref().unwrap_or("unknown");
    let effective_ttft = first_token_time.unwrap_or(ttft_ms as u64);
    let _ = tx.send(StreamUpdate::Telemetry {
        ttft_ms: effective_ttft,
        tps,
        prompt_tokens: usage_info.map(|(p, _, _)| p),
        completion_tokens: usage_info.map(|(_, c, _)| c),
    });

    if let Some((pt, ct, tt)) = usage_info {
        let _ = tx.send(StreamUpdate::Log(format!(
            "🏁 [Stream Done] finish: \"{}\" | prompt: {} tok | completion: {} tok | total: {} tok | {}ms ({:.1} t/s)",
            finish_str, pt, ct, tt, elapsed_ms, tps
        )));
        if ct == 0 && finish_str == "stop" {
            let _ = tx.send(StreamUpdate::Log(
                "⚠️ [WARN] 0 completion tokens emitted with finish_reason='stop'! Prompt may exceed model context window or triggered stop token.".to_string()
            ));
        }
    } else {
        let _ = tx.send(StreamUpdate::Log(format!(
            "🏁 [Stream Done] finish: \"{}\" | chunks: {} | {}ms ({:.1} t/s)",
            finish_str, chunk_count, elapsed_ms, tps
        )));
    }

    let thinking_opt = if !stream_parser.accumulated_thinking.is_empty() {
        Some(stream_parser.accumulated_thinking.clone())
    } else {
        None
    };

    // 1. Finalize tool calls only if enabled
    let mut final_tool_calls = Vec::new();

    if enable_tools {
        let mut sorted_keys: Vec<_> = tool_calls_map.keys().copied().collect();
        sorted_keys.sort();
        for k in sorted_keys {
            if let Some((id, name, args)) = tool_calls_map.remove(&k) {
                if !name.is_empty() {
                    let call_id = if id.is_empty() {
                        uuid::Uuid::new_v4().to_string()
                    } else {
                        id
                    };
                    let norm_args = clean_and_normalize_tool_arguments(&name, &args);
                    final_tool_calls.push(ToolCallInfo {
                        id: call_id,
                        name,
                        arguments: norm_args,
                    });
                }
            }
        }

        // 2. If no native tool calls, extract from raw text (handles <tool_call>, <invoke>, <function=...>, ```tool_call)
        if final_tool_calls.is_empty() {
            final_tool_calls = extract_text_tool_calls(&raw_full_output);
            if final_tool_calls.is_empty() && !stream_parser.accumulated_tool_draft.is_empty() {
                final_tool_calls = extract_text_tool_calls(&stream_parser.accumulated_tool_draft);
            }
            if final_tool_calls.is_empty() {
                if let Some(th) = &thinking_opt {
                    final_tool_calls = extract_text_tool_calls(th);
                }
            }
        }
    }

    let clean_content = strip_tool_tags(&stream_parser.accumulated_content);

    let _ = tx.send(StreamUpdate::Finished {
        full_content: clean_content,
        full_thinking: thinking_opt,
        tool_calls: final_tool_calls,
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_reasoning_and_reasoning_content_delta_parsing() {
        let chunk1: Value = serde_json::from_str(r#"{"choices":[{"index":0,"delta":{"reasoning":"Analyzing memory bus..."}}]}"#).unwrap();
        let chunk2: Value = serde_json::from_str(r#"{"choices":[{"index":0,"delta":{"reasoning_content":"Checking NIST SP 800-90B..."}}]}"#).unwrap();

        let delta1 = chunk1.get("choices").and_then(|c| c.get(0)).and_then(|c| c.get("delta")).unwrap();
        let r1 = delta1.get("reasoning_content").or_else(|| delta1.get("reasoning")).and_then(|r| r.as_str());
        assert_eq!(r1, Some("Analyzing memory bus..."));

        let delta2 = chunk2.get("choices").and_then(|c| c.get(0)).and_then(|c| c.get("delta")).unwrap();
        let r2 = delta2.get("reasoning_content").or_else(|| delta2.get("reasoning")).and_then(|r| r.as_str());
        assert_eq!(r2, Some("Checking NIST SP 800-90B..."));
    }
}

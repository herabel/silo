pub mod http;
pub mod parser;
pub mod tool_defs;

pub use http::*;
pub use parser::*;

use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct ModelInfo {
    pub id: String,
    pub is_loaded: bool,
}

#[derive(Debug, Clone)]
pub struct ToolCallInfo {
    pub id: String,
    pub name: String,
    pub arguments: String,
}

#[derive(Debug, Clone)]
pub enum StreamUpdate {
    Token(String),
    Thinking(String),
    ToolDrafting(String),
    Log(String),
    Payload(String),
    #[allow(dead_code)]
    Telemetry {
        ttft_ms: u64,
        tps: f64,
        prompt_tokens: Option<u64>,
        completion_tokens: Option<u64>,
    },
    Finished {
        full_content: String,
        full_thinking: Option<String>,
        tool_calls: Vec<ToolCallInfo>,
    },
    Error(String),
}


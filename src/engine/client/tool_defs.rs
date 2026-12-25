use serde_json::{json, Value};

pub fn build_tool_definitions() -> Vec<Value> {
    let installed = crate::engine::skills::list_installed_skills();
    let skill_desc = if installed.is_empty() {
        "Executes a specialized agent skill script in an isolated environment via 'uv run'.".to_string()
    } else {
        let mut desc = "Executes a specialized agent skill script in an isolated environment via 'uv run'. Available skills:\n".to_string();
        for s in installed {
            desc.push_str(&format!("- {}: {}\n", s.name, s.description));
        }
        desc
    };

    vec![
        json!({
            "type": "function",
            "function": {
                "name": "execute_python",
                "description": "Executes Python code in an isolated subprocess. ALWAYS invoke this tool whenever the user asks for math calculations, simulations, verification, algorithms, or running Python code. Never output raw code into chat without executing this tool first.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "code": {"type": "string", "description": "The exact Python script or statements to execute."}
                    },
                    "required": ["code"]
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "run_command",
                "description": "Executes a shell command (e.g. 'cargo check', 'cargo test', 'git status', 'python') on the host system. Returns stdout, stderr, and exit code. ALWAYS invoke this tool whenever the user asks to run a command or inspect host state.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "cmd": {"type": "string", "description": "The exact shell command to execute."},
                        "cwd": {"type": "string", "description": "Optional working directory path"}
                    },
                    "required": ["cmd"]
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "arxiv_search",
                "description": "Searches peer-reviewed papers on arXiv. Supports boolean operators (AND, OR) and exact phrases in quotes. For best results, use 2-4 core technical keywords (e.g. 'chunking AND deduplication', '\"prompt injection\" AND defense', or 'Kyber AND \"side-channel\"'). Do NOT pass long conversational phrases.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "query": {"type": "string", "description": "Academic search query or topic (e.g. 'content-defined chunking fastcdc' or 'indirect prompt injection')"},
                        "limit": {"type": "integer", "description": "Number of papers to retrieve (default: 4, max: 10)"}
                    },
                    "required": ["query"]
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "fetch_arxiv_paper",
                "description": "Fetches and ingests the full technical text of an academic paper from arXiv into the RAG Research Board. When 'query' is provided, performs in-memory BM25 chunk ranking to extract the most relevant theorems, algorithms, or experimental sections. Accepts an arXiv ID (e.g. '2401.03185' or '2401.03185v1') or an arXiv URL.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "paper_id": {"type": "string", "description": "arXiv ID (e.g. '2401.03185') or URL (e.g. 'https://arxiv.org/abs/2401.03185')"},
                        "query": {"type": "string", "description": "Optional search query to rank and extract relevant sections via BM25 (e.g. 'timing leakage division algorithm' or 'proof of security')"}
                    },
                    "required": ["paper_id"]
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "web_search",
                "description": "Searches the web for relevant documentation, papers, or articles.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "query": {"type": "string", "description": "Search query terms"}
                    },
                    "required": ["query"]
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "fetch_page",
                "description": "Reads webpage Markdown content. When 'query' is provided, performs deterministic in-memory BM25 chunk ranking (RAG) to return only the most relevant sections instead of dumping raw page text.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "url": {"type": "string", "description": "Full URL to fetch"},
                        "query": {"type": "string", "description": "Optional search query to rank and extract only relevant chunks via BM25"}
                    },
                    "required": ["url"]
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "read_file",
                "description": "Reads file contents with 1-based line numbering (e.g. '123: line content'). To inspect specific functions or code sections without loading huge files, specify 'start_line' and 'end_line' (e.g. start_line: 275, end_line: 315). Always use search_files first if you need to locate where a function or symbol is defined.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": {"type": "string", "description": "Absolute or relative file path to read."},
                        "start_line": {"type": "integer", "description": "1-based starting line number (optional, default 1)."},
                        "end_line": {"type": "integer", "description": "1-based ending line number (optional, default reads up to 250 lines)."}
                    },
                    "required": ["path"]
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "write_file",
                "description": "Writes or overwrites a file with the given content. Creates parent directories automatically if they do not exist.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": {"type": "string", "description": "Absolute or relative file path to write."},
                        "content": {"type": "string", "description": "The exact full content to write into the file."}
                    },
                    "required": ["path", "content"]
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "edit_file",
                "description": "Replaces an exact target string in an existing file with a replacement string. Reads the file, finds the first exact occurrence of target, replaces it with replacement, and writes the file back.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": {"type": "string", "description": "Absolute or relative file path to edit."},
                        "target": {"type": "string", "description": "Exact string to find in the file."},
                        "replacement": {"type": "string", "description": "String to replace the target with."}
                    },
                    "required": ["path", "target", "replacement"]
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "scratchpad",
                "description": "In-RAM volatile session notepad for storing hypotheses, plans, checklists, and intermediate notes during complex coding or debugging tasks. Not saved to disk.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "action": {
                            "type": "string",
                            "enum": ["read", "append", "set", "clear"],
                            "description": "Operation to perform: 'read' (get notes), 'append' (add note with newline), 'set' (overwrite all notes), 'clear' (empty notepad)."
                        },
                        "content": {
                            "type": "string",
                            "description": "Text content to append or set (optional for 'read' and 'clear')."
                        }
                    },
                    "required": ["action"]
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "list_dir",
                "description": "Lists contents of a directory (subdirectories and files with sizes). Skips noisy build/vcs folders (.git, target, node_modules).",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": {"type": "string", "description": "Directory path (default: '.')"},
                        "depth": {"type": "integer", "description": "Recursion depth (default: 2)"}
                    }
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "search_files",
                "description": "Recursively searches for a text pattern or regex across files in a directory. Returns matching file paths and exact line numbers (e.g. 'pkg/auction/engine.go:42: func Run(...)'). Use this to find symbols or definitions before calling read_file.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "pattern": {"type": "string", "description": "Text substring or regex pattern to search for."},
                        "path": {"type": "string", "description": "Directory or file path to search in (default: '.')"}
                    },
                    "required": ["pattern"]
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "record_finding",
                "description": "Records an extracted technical fact, metric, CVE, or mechanism into the encrypted in-memory Research Board. Call this tool whenever you extract concrete data from search results, papers, or web pages to preserve it in working memory across deep research phases.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "source": {"type": "string", "description": "URL, DOI, or paper title of the source."},
                        "claim": {"type": "string", "description": "Short core statement or finding (e.g. 'KyberSlash leaks secret via non-constant-time division in division/poly_tomsg')."},
                        "details": {"type": "string", "description": "Concrete technical explanation, instructions involved (e.g. idiv, AVX2 vdivps), or metrics."},
                        "caveats": {"type": "string", "description": "Optional limitations, nuances, or counter-claims."},
                        "verified": {"type": "boolean", "description": "Whether this finding is verified by primary source evidence (default: true)."}
                    },
                    "required": ["source", "claim", "details"]
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "record_contradiction",
                "description": "Records conflicting or opposing technical claims between two sources or viewpoints into the Research Board for deep comparative analysis.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "point": {"type": "string", "description": "Subject of contradiction (e.g. 'Constant-time verification guarantee in pure Rust with LLVM')."},
                        "claim_a": {"type": "string", "description": "Claim from source A."},
                        "source_a": {"type": "string", "description": "Source A name or URL."},
                        "claim_b": {"type": "string", "description": "Opposing claim from source B."},
                        "source_b": {"type": "string", "description": "Source B name or URL."},
                        "analysis": {"type": "string", "description": "Technical evaluation or resolution of why the two differ."}
                    },
                    "required": ["point", "claim_a", "source_a", "claim_b", "source_b", "analysis"]
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "query_research_board",
                "description": "Searches the accumulated Research Board (all recorded findings, verified facts, and contradictions) using BM25 keyword ranking. Use this during long multi-step investigations to retrieve specific older facts without overflowing context.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "query": {"type": "string", "description": "Search keywords to match against recorded findings and contradictions."}
                    },
                    "required": ["query"]
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "spawn_subagent",
                "description": "Launch an isolated subagent with its own clean context and scratchpad. Runs sequentially by default (or in parallel if --parallel-agents > 1, with automatic fallback). Use for focused coding, research, or read-only verification.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "role": {"type": "string", "enum": ["worker", "coder", "verifier", "researcher"], "description": "Subagent role ('verifier' defaults to read_only=true)."},
                        "task": {"type": "string", "description": "Self-contained task brief with file paths, requirements, and definition of done."},
                        "effort": {"type": "string", "enum": ["off", "low", "high", "xhigh"], "description": "Optional reasoning effort override for this subagent."},
                        "max_steps": {"type": "integer", "description": "Max tool steps for the subagent (default: 10, max: 24)."},
                        "read_only": {"type": "boolean", "description": "If true, disables write_file/edit_file/run_command inside the subagent."}
                    },
                    "required": ["task"]
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "inspect_image",
                "description": "Loads a local image file (PNG, JPG, WEBP, BMP, GIF) into visual context so you can inspect renders, screenshots, or diagrams directly.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": {"type": "string", "description": "Path to the local image file to inspect."}
                    },
                    "required": ["path"]
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "run_skill",
                "description": skill_desc,
                "parameters": {
                    "type": "object",
                    "properties": {
                        "skill": {"type": "string", "description": "Target skill directory name from available skills list"},
                        "script": {"type": "string", "description": "Script path relative to skill root (e.g. 'scripts/run.py')"},
                        "args": {"type": "array", "items": {"type": "string"}, "description": "Optional CLI arguments"}
                    },
                    "required": ["skill", "script"]
                }
            }
        }),
    ]
}

/// Returns tool definitions filtered according to the active `SecurityLevel`.
/// In `ReadOnly` mode, mutating and code-execution tools are omitted from the schema
/// so the model does not waste tokens or steps attempting blocked calls.
pub fn build_tool_definitions_for_security(level: crate::session::SecurityLevel) -> Vec<Value> {
    let all = build_tool_definitions();
    if level != crate::session::SecurityLevel::ReadOnly {
        return all;
    }
    all.into_iter()
        .filter(|t| {
            let name = t
                .get("function")
                .and_then(|f| f.get("name"))
                .and_then(|n| n.as_str())
                .unwrap_or("");
            !matches!(
                name,
                "write_file" | "edit_file" | "run_command" | "execute_python" | "run_skill"
            )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::SecurityLevel;

    #[test]
    fn test_readonly_filters_mutating_tool_schemas() {
        let ro_tools = build_tool_definitions_for_security(SecurityLevel::ReadOnly);
        let names: Vec<&str> = ro_tools
            .iter()
            .filter_map(|t| t.get("function")?.get("name")?.as_str())
            .collect();
        assert!(names.contains(&"read_file"));
        assert!(names.contains(&"search_files"));
        assert!(!names.contains(&"write_file"));
        assert!(!names.contains(&"edit_file"));
        assert!(!names.contains(&"run_command"));
        assert!(!names.contains(&"execute_python"));
        assert!(!names.contains(&"run_skill"));
    }
}


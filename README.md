# Silo ◈

[![Rust](https://img.shields.io/badge/rust-2021-DEA584.svg)](https://www.rust-lang.org/)
[![License](https://img.shields.io/badge/license-MIT%20%2F%20Apache--2.0-blue.svg)](LICENSE)
[![GUI](https://img.shields.io/badge/gui-eframe%20%2F%20egui-blueviolet.svg)](https://github.com/emilk/egui)
[![Security](https://img.shields.io/badge/crypto-ChaCha20--Poly1305%20%7C%20shake--entropy-green.svg)](https://crates.io/crates/shake-entropy)

**Silo** is a native, ultra-lightweight, privacy-first local AI engineering workbench and autonomous research agent written in Rust.

Built with **`eframe` / `egui`** and **`tokio`**, Silo runs at a locked 60 FPS with sub-millisecond input response and consumes less than 25 MB of RAM.

---

## Key Pillars

### 1. Cryptographic Vault Storage (`.silo`)
Unlike conventional clients that store full prompt histories, confidential code, and reasoning chains in plaintext JSON files on disk, Silo treats every session as a sealed vault:
* **Binary Serialization:** Sessions are encoded using [Postcard](https://crates.io/crates/postcard) for minimal footprint and zero-overhead parsing.
* **AEAD Encryption:** Encrypted on-disk via **`ChaCha20-Poly1305`** authenticated encryption with associated data.
* **Hardware Entropy via [shake-entropy](https://crates.io/crates/shake-entropy):** Key generation, salts, and 96-bit nonces are directly fed from CPU hardware intrinsics (RDRAND/RDSEED) combined with OS entropy through a SHAKE-256 cryptographic sponge.
* **Hybrid Key Architecture:** 
 * *Machine Key Mode (Default):* High-security transparent local key stored with restricted user permissions (`~/.silo/silo.key`). Instant startup with zero password prompts, yet 100% encrypted on disk.
 * *Master Passphrase Mode:* Optional Argon2id key derivation. Silo locks down on startup with a minimalist master password prompt.

### 2. Autonomous Multi-Turn Deep Research & Build Phase
Silo features a native, iterative deep research loop backed by an encrypted in-RAM Research Board:
* **Resilient Web & Academic Search:** Supports DuckDuckGo, local/self-hosted **SearXNG** (`http://127.0.0.1:8888` or `SILO_SEARXNG_URL`), Wikipedia API, `arxiv_search`, and full-text `fetch_arxiv_paper` ingestion, with OpenAlex/CrossRef academic fallbacks isolated from polluting general research boards.
* **Document Distillation & BM25 RAG:** Clean HTML-to-Markdown extraction (with `reqwest` + `curl` fallback) and deterministic in-memory BM25 chunk ranking (`fetch_page`, `query_research_board`).
* **Phase-Gated Build & Synthesis:** When search budgets conclude in `--deep`, network search tools close while local tools (`write_file`, `edit_file`, `read_file`, `execute_python`, `query_research_board`) remain open so the model can save multi-file artifacts (HTML/CSS, scripts, reports) before finishing. Use `--strict-synthesis` for the legacy immediate `tools: false` synthesis step.
* **Adaptive Evidence Board:** Scales the synthesis dossier budget to the active context window (`24–120 KB`), compacting verbose details while preserving all finding claims, sources, and contradictions.

### 3. Isolated Subagents & Persistent Manager Mode
* **`spawn_subagent`:** Any agent can delegate focused coding, research, or read-only verification (`verifier` defaults to `read_only=true`) to subagents with isolated `task_local` scratchpads and Research Boards.
* **Sequential-First with Auto-Fallback:** Runs subagents sequentially (`--parallel-agents 1`) by default to avoid saturating single-GPU KV/prefix caches; `--parallel-agents N` enables concurrent execution with automatic fallback to sequential if the server rejects parallel slots.
* **Persistent Manager Loop (`--persistent` / GUI toggle):** Orchestrates a Manager -> Worker -> Verifier cycle against a persistent scratchpad checklist until all items are verified (`[x]`).

### 4. Deterministic Tool Execution
* **Python Sandbox:** Direct execution of mathematical proofs, data transformations, and algorithm checks (`execute_python`).
* **Shell Diagnostics:** Controlled shell command execution for host environment inspection and build diagnosis (`run_command`).
* **Filesystem & Code Workspace:** Precise tools (`read_file`, `write_file`, `edit_file`, `search_files`, `list_dir`) with exact line-range slicing and loop detection for repeated failing calls.

### 5. Agent Skills & In-RAM Memory Bridge
* **Dynamic Skill Discovery:** Drop any directory conforming to the Agent Skills specification (`SKILL.md`) into `skills/`. Silo discovers manifests dynamically and exposes tools to the model via isolated `uv run` subruntimes.
* **Zero-Leak In-RAM Bridge:** When external CLI tools (Python, OpenCV, Playwright) require filesystem paths for decrypted vault attachments, Silo allocates volatile buffers backed by Win32 `FILE_ATTRIBUTE_TEMPORARY` or Linux `/dev/shm`. Pages are kept in physical RAM and bypass persistent disk storage.
* **RAII Zeroization:** Temporary buffers are cryptographically overwritten with zeroes on `Drop` before file unlinking.
* **Automatic Artifact Ingestion:** Generated report files (e.g. `-> <artifact>.md`) are automatically detected, read, and appended directly to the tool response.

### 6. Context Governor, Effort & Live Telemetry
Prevent LLMs from hallucinating temporal markers or overflowing limited VRAM context:
* **Live Context Tracker & Effort Selector:** GUI top bar displays real-time context utilization (`Ctx: used/max (%)`), TPS/TTFT telemetry, `Effort` override (`Auto`, `Off`, `Low`, `High`, `XHigh`), and `Persistent` / `Deep` toggles.
* **Context-Adaptive Compaction:** Selective tool-output compaction at 70% watermark while keeping the `scratchpad` 100% immune to compaction.
* **System Prompt Control & Host Masking:** Disable/override system instructions, freeze date/time, or spoof OS/arch/cwd/home paths per session.

### 7. Multi-Host & Engine Agnostic
Silo is decoupled from any single runtime. Connect to any local or remote OpenAI-compatible host with a single click:
* **Local Engines:** Works with **PolyStrata** (`:8086`), **LM Studio** (`:1234`), **llama.cpp server** (`:8080`/`8085`), **Ollama** (`:11434`), and **vLLM** (`:8000`).
* **Cloud & Remote Endpoints:** Full support for custom hosts (e.g. OpenRouter, DeepSeek, Groq) with optional Bearer token authorization.
* **Dynamic Model Switching:** Automatically discovers loaded models and available checkpoints across hosts.

### 8. Native Performance
* **Pure Rust:** Zero JavaScript, zero WebKit, zero Electron.
* **Unicode-Safe Input:** Custom Unicode word-boundary handling (`Ctrl+Backspace`, navigation, double-click selection) for Cyrillic and non-ASCII scripts.
* **Async Concurrency:** Non-blocking streaming pipeline via `tokio` mpsc channels and cancellation tokens.
* **Visuals:** Dark, modern design inspired by Linear and Raycast, featuring custom typography (Inter font stack) and syntax-highlighted code blocks with one-click copy.

---

## Architecture Overview

```mermaid
flowchart TD
 subgraph UI ["Silo Desktop GUI (eframe / egui)"]
 ChatView["Chat & Reasoning Stream"]
 Sidebar["Vault Session Manager"]
 LockScreen["Master Password Gate"]
 end

 subgraph Core ["Silo Engine (Rust / Tokio)"]
 StreamParser["SSE Stream Parser & Normalizer"]
 ToolExecutor["Autonomous Tool Loop"]
 SkillsRuntime["Agent Skills Runtime (uv)"]
 EphemeralBridge["In-RAM Ephemeral Bridge"]
 ContextGov["Context Governor & Masking"]
 end

 subgraph Vault ["Cryptographic Storage"]
 Entropy["shake-entropy (RDRAND + SHAKE-256)"]
 AEAD["ChaCha20-Poly1305 + Postcard"]
 Files[".silo Vault Binary Files"]
 end

 subgraph Inference ["Local LLM Backend"]
 LMStudio["LM Studio / llama.cpp / Ollama / vLLM"]
 end

 UI <--> Core
 Core <--> Inference
 Core <--> Vault
 SkillsRuntime <--> EphemeralBridge
 Entropy --> AEAD
 AEAD --> Files
```

---

## Quickstart

### Prerequisites
* Rust 1.75+ (`rustup default stable`)
* Any OpenAI-compatible local LLM server running on `http://127.0.0.1:1234` (e.g., [LM Studio](https://lmstudio.ai/), `llama.cpp`, `vLLM`, or `Ollama`).

### Installation & Run

```bash
# Clone the repository
git clone https://github.com/herabel/silo.git
cd silo

# Run optimized release build
cargo run --release
```

### Interactive Quick Commands

Within the chat interface, trigger specialized agentic execution loops via prefix commands:
* `/skill <name> [args]` - Execute an installed agent skill in an isolated subruntime.
* `/deep [topic]` - Launch an iterative multi-turn research investigation.
* `/calc [code]` - Run deterministic Python calculations and proofs in the sandbox.
* `/run [command]` - Execute host shell diagnostics and compiler commands.

### Headless CLI & MCP Server

Silo can also be used as a headless automation runner, MCP stdio server, or tool tester:

```bash
# Run tool diagnostics and connectivity check
silo --test-tools --url http://127.0.0.1:8086

# Autonomous deep research with context, effort, and Markdown report export
silo --deep "Explain cache-line bouncing in x86_64 SMP" --ctx 32768 --effort high -o report.md -v

# Persistent Manager + Coder/Verifier subagents
silo --persistent -p "Build and test a zero-copy INI parser in /tmp/ini" --ctx 32768 --effort low -v

# Direct python evaluation via sandbox
silo --eval "import math; print(math.erf(1.0))"

# Start MCP stdio server
silo --mcp
```

Run `silo --help` for all options (`--max-tokens`, `--parallel-agents`, `--strict-synthesis`, `--no-tools`, `--steps`, etc.).

---

## Vault Storage Specification

A `.silo` session file on disk has the following binary layout:

| Offset | Length | Description |
|---|---|---|
| `0x00` | 5 bytes | Magic Header: `SILO\x01` |
| `0x05` | 12 bytes | Hardware Nonce (generated via `shake-entropy`) |
| `0x11` | Variable | Postcard-serialized `Session` ciphertext + Poly1305 MAC tag |

Plaintext data never touches disk. Even in automated mode without password prompts, moving the files to another machine without `~/.silo/silo.key` leaves them cryptographically opaque.

---

## License

Licensed under either of:
* Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE) or http://www.apache.org/licenses/LICENSE-2.0)
* MIT license ([LICENSE-MIT](LICENSE-MIT) or http://opensource.org/licenses/MIT)

at your option.
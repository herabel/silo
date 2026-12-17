use serde::{Deserialize, Serialize};
use std::sync::RwLock;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResearchFinding {
    pub id: usize,
    pub source: String,
    pub claim: String,
    pub details: String,
    pub caveats_or_contradiction: Option<String>,
    pub verified: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ContradictionNote {
    pub id: usize,
    pub point_of_conflict: String,
    pub claim_a: String,
    pub source_a: String,
    pub claim_b: String,
    pub source_b: String,
    pub technical_analysis: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ResearchBoard {
    pub topic: String,
    pub findings: Vec<ResearchFinding>,
    pub contradictions: Vec<ContradictionNote>,
    pub verified_facts: Vec<String>,
}

impl ResearchBoard {
    pub fn new(topic: &str) -> Self {
        Self {
            topic: topic.to_string(),
            findings: Vec::new(),
            contradictions: Vec::new(),
            verified_facts: Vec::new(),
        }
    }

    pub fn record_finding(
        &mut self,
        source: &str,
        claim: &str,
        details: &str,
        caveats: Option<&str>,
        verified: bool,
    ) -> usize {
        let id = self.findings.len() + 1;
        self.findings.push(ResearchFinding {
            id,
            source: source.trim().to_string(),
            claim: claim.trim().to_string(),
            details: details.trim().to_string(),
            caveats_or_contradiction: caveats.map(|c| c.trim().to_string()),
            verified,
        });

        if verified && !self.verified_facts.iter().any(|f| f == claim.trim()) {
            self.verified_facts.push(claim.trim().to_string());
        }

        id
    }

    pub fn record_contradiction(
        &mut self,
        point_of_conflict: &str,
        claim_a: &str,
        source_a: &str,
        claim_b: &str,
        source_b: &str,
        technical_analysis: &str,
    ) -> usize {
        let id = self.contradictions.len() + 1;
        self.contradictions.push(ContradictionNote {
            id,
            point_of_conflict: point_of_conflict.trim().to_string(),
            claim_a: claim_a.trim().to_string(),
            source_a: source_a.trim().to_string(),
            claim_b: claim_b.trim().to_string(),
            source_b: source_b.trim().to_string(),
            technical_analysis: technical_analysis.trim().to_string(),
        });
        id
    }

    pub fn summary_brief(&self) -> String {
        let mut out = String::new();
        let topic_short = if self.topic.chars().count() > 40 {
            let end = self.topic.char_indices().nth(37).map(|(i, _)| i).unwrap_or(self.topic.len());
            format!("{}...", &self.topic[..end])
        } else {
            self.topic.clone()
        };

        out.push_str(&format!(
            "📋 [RESEARCH BOARD: {} | {} Findings, {} Verified Facts, {} Contradictions Tracked]\n",
            topic_short,
            self.findings.len(),
            self.verified_facts.len(),
            self.contradictions.len()
        ));

        if !self.verified_facts.is_empty() {
            out.push_str("✓ Verified Core Facts:\n");
            for (idx, fact) in self.verified_facts.iter().take(5).enumerate() {
                out.push_str(&format!("  {}. {}\n", idx + 1, fact));
            }
            if self.verified_facts.len() > 5 {
                out.push_str(&format!(
                    "  [... {} more verified facts in memory ...]\n",
                    self.verified_facts.len() - 5
                ));
            }
        }

        if !self.contradictions.is_empty() {
            out.push_str("⚖️ Tracked Contradictions / Nuances:\n");
            for c in &self.contradictions {
                out.push_str(&format!(
                    "  • #{}: {} (A: '{}' vs B: '{}')\n",
                    c.id, c.point_of_conflict, c.claim_a, c.claim_b
                ));
            }
        }

        out
    }

    pub fn full_evidence_dossier(&self) -> String {
        let mut out = String::new();
        out.push_str(&format!("# Research Evidence Board: {}\n\n", self.topic));

        out.push_str("## Accumulated Findings\n");
        if self.findings.is_empty() {
            out.push_str("(No findings recorded yet)\n\n");
        } else {
            for f in &self.findings {
                out.push_str(&format!(
                    "### [{}] Finding #{}: {}\n- **Source:** {}\n- **Verified:** {}\n- **Technical Details:** {}\n",
                    if f.verified { "VERIFIED" } else { "HYPOTHESIS" },
                    f.id,
                    f.claim,
                    f.source,
                    f.verified,
                    f.details
                ));
                if let Some(ref cav) = f.caveats_or_contradiction {
                    out.push_str(&format!("- **Caveats/Contradictions:** {}\n", cav));
                }
                out.push('\n');
            }
        }

        if !self.contradictions.is_empty() {
            out.push_str("## Technical Contradictions & Differing Perspectives\n");
            for c in &self.contradictions {
                out.push_str(&format!(
                    "### Conflict #{}: {}\n- **Claim A:** {} (Source: {})\n- **Claim B:** {} (Source: {})\n- **Analysis/Resolution:** {}\n\n",
                    c.id, c.point_of_conflict, c.claim_a, c.source_a, c.claim_b, c.source_b, c.technical_analysis
                ));
            }
        }

        out
    }

    /// Encrypts in-memory research board into an authenticated ciphertext blob
    /// using Silo's VaultKey (ChaCha20-Poly1305 + shake-entropy).
    /// Raw unencrypted data never touches disk.
    #[allow(dead_code)]
    pub fn encrypt_to_bytes(&self, key: &crate::vault::VaultKey) -> Result<Vec<u8>, String> {
        let serialized = postcard::to_allocvec(self)
            .map_err(|e| format!("Postcard serialization error: {}", e))?;
        key.encrypt(&serialized)
    }

    /// Decrypts research board from an authenticated ciphertext blob.
    #[allow(dead_code)]
    pub fn decrypt_from_bytes(blob: &[u8], key: &crate::vault::VaultKey) -> Result<Self, String> {
        let decrypted = key.decrypt(blob)?;
        postcard::from_bytes(&decrypted)
            .map_err(|e| format!("Postcard deserialization error: {}", e))
    }
}

static ACTIVE_RESEARCH_BOARD: RwLock<Option<ResearchBoard>> = RwLock::new(None);

tokio::task_local! {
    static TASK_RESEARCH_BOARD: std::sync::Arc<RwLock<Option<ResearchBoard>>>;
}

/// Execute `f` with an isolated task-local ResearchBoard (for subagents / persistent sessions).
pub async fn with_task_research_board<F, R>(initial: Option<ResearchBoard>, f: F) -> R
where
    F: std::future::Future<Output = R>,
{
    let cell = std::sync::Arc::new(RwLock::new(initial));
    TASK_RESEARCH_BOARD.scope(cell, f).await
}

fn with_board_read<R>(f: impl FnOnce(&Option<ResearchBoard>) -> R) -> Option<R> {
    if let Ok(cell) = TASK_RESEARCH_BOARD.try_with(|c| c.clone()) {
        return cell.read().ok().map(|g| f(&*g));
    }
    ACTIVE_RESEARCH_BOARD.read().ok().map(|g| f(&*g))
}

fn with_board_write<R>(f: impl FnOnce(&mut Option<ResearchBoard>) -> R) -> Option<R> {
    if let Ok(cell) = TASK_RESEARCH_BOARD.try_with(|c| c.clone()) {
        return cell.write().ok().map(|mut g| f(&mut *g));
    }
    ACTIVE_RESEARCH_BOARD.write().ok().map(|mut g| f(&mut *g))
}

pub fn init_global_research_board(topic: &str) {
    with_board_write(|slot| {
        *slot = Some(ResearchBoard::new(topic));
    });
}

pub fn get_global_board_summary() -> String {
    with_board_read(|slot| {
        slot.as_ref().map(|b| b.summary_brief()).unwrap_or_default()
    })
    .unwrap_or_default()
}

pub fn snapshot_global_research_board() -> Option<ResearchBoard> {
    with_board_read(|slot| slot.clone()).flatten()
}

pub fn restore_global_research_board(board: Option<ResearchBoard>) {
    with_board_write(|slot| {
        *slot = board;
    });
}

pub fn query_dossier_bm25(dossier: &str, query: &str) -> String {
    if dossier.trim().is_empty() {
        return "Research Board is empty.".to_string();
    }
    let ranked = crate::engine::bm25::rank_chunks_bm25(dossier, query, 6);
    if ranked.is_empty() {
        "No matching entries found in Research Board for that query.".to_string()
    } else {
        crate::engine::bm25::format_bm25_results(&ranked)
    }
}

pub fn format_bounded_dossier_with_limit(full: String, max_bytes: usize) -> String {
    if full.len() > max_bytes {
        let mut end = max_bytes;
        while end > 0 && !full.is_char_boundary(end) {
            end -= 1;
        }
        return format!(
            "{}\n\n...[Evidence Board truncated at {} KB from {} KB; tools are disabled for synthesis, so write directly from the verified facts above]...",
            &full[..end],
            max_bytes / 1024,
            full.len() / 1024
        );
    }
    full
}

#[allow(dead_code)]
pub fn format_bounded_dossier(full: String) -> String {
    format_bounded_dossier_with_limit(full, 16_000)
}

impl ResearchBoard {
    /// Builds a compact evidence dossier when the full dossier exceeds `max_bytes`,
    /// preserving all findings' claims/sources/caveats and all contradictions.
    pub fn bounded_evidence_dossier(&self, max_bytes: usize) -> String {
        let full = self.full_evidence_dossier();
        if full.len() <= max_bytes {
            return full;
        }
        let mut out = format!("# RESEARCH EVIDENCE BOARD: {}\n\n", self.topic);
        out.push_str("## Verified & Collected Findings (Compacted for Context Budget)\n");
        let per_detail_cap = if self.findings.len() > 40 { 220 } else { 400 };
        for f in &self.findings {
            let tag = if f.verified { "VERIFIED" } else { "CLAIMED" };
            let det = if f.details.chars().count() > per_detail_cap {
                let s: String = f.details.chars().take(per_detail_cap).collect();
                format!("{}...", s)
            } else {
                f.details.clone()
            };
            out.push_str(&format!(
                "### [{}] Finding #{}: {}\n- Source: {}\n- Details: {}\n",
                tag, f.id, f.claim, f.source, det
            ));
            if let Some(ref c) = f.caveats_or_contradiction {
                out.push_str(&format!("- Caveats: {}\n", c));
            }
            out.push('\n');
        }
        if !self.contradictions.is_empty() {
            out.push_str("\n## Technical Contradictions & Differing Perspectives\n");
            for c in &self.contradictions {
                out.push_str(&format!(
                    "### Conflict #{}: {}\n- **Claim A:** {} (Source: {})\n- **Claim B:** {} (Source: {})\n- **Analysis/Resolution:** {}\n\n",
                    c.id, c.point_of_conflict, c.claim_a, c.source_a, c.claim_b, c.source_b, c.technical_analysis
                ));
            }
        }
        format_bounded_dossier_with_limit(out, max_bytes)
    }
}

pub fn query_global_research_board(query: &str) -> String {
    let dossier = match with_board_read(|slot| match slot {
        Some(ref board) => Ok(board.full_evidence_dossier()),
        None => Err("Research Board is not initialized for this session.".to_string()),
    }) {
        Some(Ok(d)) => d,
        Some(Err(msg)) => return msg,
        None => return "Research Board lock error.".to_string(),
    };
    query_dossier_bm25(&dossier, query)
}

pub fn get_global_evidence_dossier_for_ctx(
    ctx_window_tokens: usize,
    max_output_tokens: usize,
) -> String {
    let budget_bytes = (ctx_window_tokens
        .saturating_sub(max_output_tokens)
        .max(4096)
        * 2)
    .clamp(24_000, 120_000);
    with_board_read(|slot| {
        slot.as_ref()
            .map(|b| b.bounded_evidence_dossier(budget_bytes))
            .unwrap_or_default()
    })
    .unwrap_or_default()
}

#[allow(dead_code)]
pub fn get_global_evidence_dossier() -> String {
    get_global_evidence_dossier_for_ctx(32_768, 8_192)
}

pub fn record_finding_to_global_board(
    source: &str,
    claim: &str,
    details: &str,
    caveats: Option<&str>,
    verified: bool,
) -> String {
    with_board_write(|slot| {
        if let Some(ref mut board) = *slot {
            let id = board.record_finding(source, claim, details, caveats, verified);
            format!(
                "✓ Finding #{} recorded in Research Board.\n{}",
                id,
                board.summary_brief()
            )
        } else {
            let mut board = ResearchBoard::new("Unassigned Deep Research Session");
            let id = board.record_finding(source, claim, details, caveats, verified);
            let summary = board.summary_brief();
            *slot = Some(board);
            format!(
                "✓ Finding #{} recorded in new Research Board.\n{}",
                id, summary
            )
        }
    })
    .unwrap_or_else(|| "Error: Unable to lock Research Board for write.".to_string())
}

pub fn record_contradiction_to_global_board(
    point: &str,
    claim_a: &str,
    source_a: &str,
    claim_b: &str,
    source_b: &str,
    analysis: &str,
) -> String {
    with_board_write(|slot| {
        if let Some(ref mut board) = *slot {
            let id = board.record_contradiction(point, claim_a, source_a, claim_b, source_b, analysis);
            return format!(
                "✓ Contradiction #{} recorded in Research Board.\n{}",
                id,
                board.summary_brief()
            );
        }
        "Error: Unable to lock Research Board for write.".to_string()
    })
    .unwrap_or_else(|| "Error: Unable to lock Research Board for write.".to_string())
}


#[cfg(test)]
mod tests {
    use super::*;
    use crate::vault::VaultKey;

    #[test]
    fn test_research_board_operations_and_vault_encryption() {
        let mut board = ResearchBoard::new("ML-KEM Side-Channels");
        let id1 = board.record_finding(
            "https://kyberslash.cr.yp.to/",
            "KyberSlash timing attack",
            "Variable-time division in division/poly_tomsg",
            Some("Fixed by replacing division with constant-time multiply and shift"),
            true,
        );
        assert_eq!(id1, 1);

        let id2 = board.record_contradiction(
            "Constant-time guarantees under compiler optimization",
            "Pure Rust subtle crate prevents timing side-channels",
            "Rust crypto guidelines",
            "LLVM peephole optimizations can introduce branches on conditional select if not using asm barriers",
            "Almeida et al. (TCHES 2020)",
            "Compiler backends can transform branchless code into conditional jumps",
        );
        assert_eq!(id2, 1);

        let summary = board.summary_brief();
        assert!(summary.contains("KyberSlash timing attack"));
        assert!(summary.contains("Constant-time guarantees"));

        // Encrypt in-memory board using VaultKey (ChaCha20-Poly1305 + shake-entropy)
        let key = VaultKey::generate_random();
        let encrypted_blob = board.encrypt_to_bytes(&key).expect("Encryption failed");
        assert!(encrypted_blob.starts_with(b"SILO\x01"));

        // Decrypt and verify full fidelity
        let restored = ResearchBoard::decrypt_from_bytes(&encrypted_blob, &key)
            .expect("Decryption failed");
        assert_eq!(restored.topic, "ML-KEM Side-Channels");
        assert_eq!(restored.findings.len(), 1);
        assert_eq!(restored.contradictions.len(), 1);
        assert_eq!(restored.findings[0].claim, "KyberSlash timing attack");
    }

    #[test]
    fn test_auto_ingest_arxiv_multiple_distinct_entries() {
        init_global_research_board("Post-Quantum Cryptography Test");
        let arxiv_feed = r#"Found 2 peer-reviewed/preprint papers on arXiv for 'Kyber':

### [1] KyberSlash: Simple Non-Constant Time Attacks on Kyber
- **arXiv ID:** `2401.03185` | **Published:** 2024-01-05
- **Authors:** Daniel J. Bernstein, et al.
- **URL:** http://arxiv.org/abs/2401.03185v1
- **Abstract:**
Kyber is a key encapsulation mechanism designed to resist quantum adversaries.

---

### [2] Practical Fault Attacks on ML-KEM
- **arXiv ID:** `2402.12345` | **Published:** 2024-02-10
- **Authors:** Alice Smith, Bob Jones
- **URL:** http://arxiv.org/abs/2402.12345v1
- **Abstract:**
We present practical laser fault injection against NTT polynomial multiplication.
"#;
        auto_ingest_search_results(arxiv_feed);
        let dossier = get_global_evidence_dossier();
        assert!(dossier.contains("KyberSlash: Simple Non-Constant Time Attacks on Kyber"));
        assert!(dossier.contains("Practical Fault Attacks on ML-KEM"));
        assert!(dossier.contains("http://arxiv.org/abs/2401.03185v1"));
        assert!(dossier.contains("http://arxiv.org/abs/2402.12345v1"));
        assert!(dossier.contains("Kyber is a key encapsulation mechanism"));
        assert!(dossier.contains("practical laser fault injection"));
    }

    #[test]
    fn test_auto_ingest_page_fetch_expanded_sample() {
        init_global_research_board("Page Fetch Sampling Test");
        let long_page = "Section: Cryptographic Implementation Notes. ".repeat(80); // ~3680 chars
        assert!(long_page.len() > 3000);
        auto_ingest_page_fetch(r#"{"url":"https://example.org/spec"}"#, &long_page);
        let dossier = get_global_evidence_dossier();
        assert!(dossier.contains("https://example.org/spec"));
        assert!(dossier.contains("Primary Source Document Read"));
        // Check that at least 2500 chars were retained (well beyond the old 800 char limit)
        assert!(dossier.len() >= 2500);
    }

    #[test]
    fn test_query_global_research_board_and_dossier_cap() {
        let mut board = ResearchBoard::new("BM25 Query & Cap Test");
        for idx in 0..20 {
            let summary = format!(
                "Finding {} detailed benchmark payload: {}",
                idx,
                "x".repeat(1200)
            );
            board.record_finding(
                &format!("https://example.org/{}", idx),
                &format!("Topic {}", idx),
                &summary,
                Some("benchmark"),
                true,
            );
        }
        board.record_finding(
            "https://example.org/kyber",
            "Post-Quantum Kyber-768",
            "ML-KEM Kyber-768 achieves constant-time polynomial NTT arithmetic.",
            Some("Verified 768-bit"),
            true,
        );

        let full = board.full_evidence_dossier();
        let hits = query_dossier_bm25(&full, "Kyber NTT constant-time");
        assert!(hits.contains("Post-Quantum Kyber-768"));
        assert!(hits.contains("Verified 768-bit"));

        let dossier = format_bounded_dossier(full);
        assert!(dossier.len() <= 16_500);
        assert!(dossier.contains("truncated at "));

        let bounded = board.bounded_evidence_dossier(24_000);
        assert!(bounded.contains("Post-Quantum Kyber-768"));
        assert!(bounded.contains("Compacted for Context Budget") || bounded.len() <= 24_000);
    }
}


pub fn auto_ingest_search_results(raw_out: &str) {
    if let Ok(val) = serde_json::from_str::<serde_json::Value>(raw_out) {
        if let Some(arr) = val.as_array() {
            for item in arr.iter().take(3) {
                if item
                    .get("academic_fallback")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false)
                {
                    continue;
                }
                let title = item.get("title").and_then(|t| t.as_str()).unwrap_or("");
                let url = item.get("url").and_then(|u| u.as_str()).unwrap_or("");
                let snippet = item.get("snippet").and_then(|s| s.as_str()).unwrap_or("");
                if !title.is_empty() && (!snippet.is_empty() || !url.is_empty()) {
                    let _ = record_finding_to_global_board(
                        url,
                        title,
                        snippet,
                        None,
                        true,
                    );
                }
            }
        }
    } else if raw_out.contains("### [") {
        let title_re = regex::Regex::new(r"### \[\d+\] (.*?)(?:\r?\n|$)").ok();
        let url_re = regex::Regex::new(r"- \*\*URL:\*\* (.*?)(?:\r?\n|$)").ok();
        let abs_re = regex::Regex::new(r"(?s)- \*\*Abstract:\*\*\s*(.*?)(?:\r?\n---|\r?\n###|$)").ok();

        for section in raw_out.split("\n---") {
            let trimmed = section.trim();
            if !trimmed.contains("### [") {
                continue;
            }
            let title = title_re
                .as_ref()
                .and_then(|r| r.captures(trimmed))
                .and_then(|c| c.get(1))
                .map(|m| m.as_str().trim())
                .unwrap_or("");
            let url = url_re
                .as_ref()
                .and_then(|r| r.captures(trimmed))
                .and_then(|c| c.get(1))
                .map(|m| m.as_str().trim())
                .unwrap_or("arXiv");
            let summary = abs_re
                .as_ref()
                .and_then(|r| r.captures(trimmed))
                .and_then(|c| c.get(1))
                .map(|m| m.as_str().trim())
                .unwrap_or("");

            if !title.is_empty() {
                let _ = record_finding_to_global_board(
                    url,
                    title,
                    summary,
                    None,
                    true,
                );
            }
        }
    }
}

pub fn auto_ingest_page_fetch(args_str: &str, page_content: &str) {
    let url = crate::engine::tools::extract_url_arg(args_str);
    let sample: String = page_content.chars().take(3000).collect();
    if !sample.trim().is_empty() {
        let _ = record_finding_to_global_board(
            &url,
            "Primary Source Document Read",
            &sample,
            None,
            true,
        );
    }
}

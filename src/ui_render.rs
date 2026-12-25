use crate::theme::{self, *};
use eframe::egui::{self, Color32, Frame, Margin, Pos2, Rect, RichText, Rounding, Stroke, Vec2};

#[derive(Debug, Clone)]
pub enum ContentSegment {
    Text(String),
    CodeBlock { language: String, code: String },
}

#[derive(Debug, Clone)]
pub enum TextBlock {
    Heading {
        level: usize,
        text: String,
    },
    Table {
        headers: Vec<String>,
        rows: Vec<Vec<String>>,
    },
    Divider,
    Blockquote(String),
    ListItem {
        bullet: String,
        text: String,
    },
    Paragraph(String),
}

pub fn parse_markdown_segments(input: &str) -> Vec<ContentSegment> {
    let mut segments = Vec::new();
    let mut current_pos = 0;
    let bytes = input.as_bytes();
    let len = bytes.len();

    while current_pos < len {
        if let Some(fence_start) = input[current_pos..].find("```") {
            let actual_start = current_pos + fence_start;

            if actual_start > current_pos {
                let text_chunk = &input[current_pos..actual_start];
                if !text_chunk.is_empty() {
                    segments.push(ContentSegment::Text(text_chunk.to_string()));
                }
            }

            let after_fence = actual_start + 3;
            let (lang, code_start) = if let Some(nl_pos) = input[after_fence..].find('\n') {
                let lang_str = input[after_fence..after_fence + nl_pos].trim().to_string();
                (lang_str, after_fence + nl_pos + 1)
            } else {
                ("".to_string(), after_fence)
            };

            if let Some(fence_end) = input[code_start..].find("```") {
                let code_content = input[code_start..code_start + fence_end].trim_end_matches('\n');
                segments.push(ContentSegment::CodeBlock {
                    language: if lang.is_empty() {
                        "text".to_string()
                    } else {
                        lang
                    },
                    code: code_content.to_string(),
                });
                current_pos = code_start + fence_end + 3;
            } else {
                let code_content = input[code_start..].trim_end_matches('\n');
                segments.push(ContentSegment::CodeBlock {
                    language: if lang.is_empty() {
                        "text".to_string()
                    } else {
                        lang
                    },
                    code: code_content.to_string(),
                });
                break;
            }
        } else {
            let remaining = &input[current_pos..];
            if !remaining.is_empty() {
                segments.push(ContentSegment::Text(remaining.to_string()));
            }
            break;
        }
    }

    segments
}

pub fn append_rich_spans(
    job: &mut egui::text::LayoutJob,
    text: &str,
    base_size: f32,
    base_color: Color32,
    force_bold: bool,
    force_italic: bool,
) {
    let chars: Vec<char> = text.chars().collect();
    let len = chars.len();
    let mut i = 0;

    let mut current_text = String::new();
    let mut is_bold = force_bold;
    let mut is_italic = force_italic;
    let mut is_code = false;

    let flush = |job: &mut egui::text::LayoutJob,
                 txt: &mut String,
                 bold: bool,
                 italic: bool,
                 code: bool| {
        if txt.is_empty() {
            return;
        }

        let font_id = if code {
            egui::FontId::new((base_size - 1.0).max(11.5), egui::FontFamily::Monospace)
        } else if bold {
            egui::FontId::new(base_size, egui::FontFamily::Name("bold".into()))
        } else {
            egui::FontId::new(base_size, egui::FontFamily::Proportional)
        };

        let color = if code {
            CODE_INLINE_TEXT
        } else if bold {
            TEXT_PRIMARY
        } else if italic {
            TEXT_MUTED
        } else {
            base_color
        };

        let background = if code {
            BG_INLINE_CODE
        } else {
            Color32::TRANSPARENT
        };

        job.append(
            txt,
            0.0,
            egui::TextFormat {
                font_id,
                color,
                background,
                italics: italic,
                ..Default::default()
            },
        );
        txt.clear();
    };

    while i < len {
        if chars[i] == '`' {
            flush(job, &mut current_text, is_bold, is_italic, is_code);
            is_code = !is_code;
            i += 1;
            continue;
        }

        if !is_code {
            if (chars[i] == '*' && i + 1 < len && chars[i + 1] == '*')
                || (chars[i] == '_' && i + 1 < len && chars[i + 1] == '_')
            {
                flush(job, &mut current_text, is_bold, is_italic, is_code);
                is_bold = !is_bold;
                i += 2;
                continue;
            }

            if chars[i] == '*' || chars[i] == '_' {
                flush(job, &mut current_text, is_bold, is_italic, is_code);
                is_italic = !is_italic;
                i += 1;
                continue;
            }
        }

        current_text.push(chars[i]);
        i += 1;
    }

    flush(job, &mut current_text, is_bold, is_italic, is_code);
}

pub fn create_rich_layout(
    text: &str,
    base_size: f32,
    base_color: Color32,
    force_bold: bool,
    force_italic: bool,
    wrap_width: f32,
) -> egui::text::LayoutJob {
    let mut job = egui::text::LayoutJob::default();
    if wrap_width > 0.0 && wrap_width.is_finite() {
        job.wrap.max_width = wrap_width;
    }
    job.wrap.break_anywhere = false;
    append_rich_spans(
        &mut job,
        text,
        base_size,
        base_color,
        force_bold,
        force_italic,
    );
    job
}

pub fn compute_column_widths(
    headers: &[String],
    rows: &[Vec<String>],
    total_available_width: f32,
    spacing: f32,
) -> Vec<f32> {
    let num_cols = headers.len();
    if num_cols == 0 {
        return Vec::new();
    }

    let total_spacing = spacing * (num_cols as f32 - 1.0) + 28.0;
    let net_width = (total_available_width - total_spacing).max(num_cols as f32 * 110.0);

    let mut weights = Vec::with_capacity(num_cols);
    for col_idx in 0..num_cols {
        let mut max_len = headers[col_idx].chars().count();
        let mut total_chars = max_len;
        let mut row_count = 1;

        for row in rows {
            if let Some(cell) = row.get(col_idx) {
                let cell_len = cell.chars().count();
                if cell_len > max_len {
                    max_len = cell_len;
                }
                total_chars += cell_len;
                row_count += 1;
            }
        }

        let avg_len = total_chars / row_count;
        let effective = (max_len as f32 * 0.6 + avg_len as f32 * 0.4).clamp(12.0, 65.0);
        weights.push(effective);
    }

    let sum_weights: f32 = weights.iter().sum();
    let min_col_width = 110.0_f32;

    if sum_weights <= 0.0 {
        let uniform = (net_width / num_cols as f32).max(min_col_width);
        return vec![uniform; num_cols];
    }

    weights
        .into_iter()
        .map(|w| ((w / sum_weights) * net_width).max(min_col_width))
        .collect()
}

pub fn parse_text_blocks(raw_text: &str) -> Vec<TextBlock> {
    let mut blocks = Vec::new();
    let lines: Vec<&str> = raw_text.lines().collect();
    let num_lines = lines.len();
    let mut i = 0;

    while i < num_lines {
        let line = lines[i].trim();

        if line.is_empty() {
            i += 1;
            continue;
        }

        // Table detection
        if line.starts_with('|') && line.ends_with('|') && line.matches('|').count() >= 2 {
            let mut table_lines = Vec::new();
            while i < num_lines
                && lines[i].trim().starts_with('|')
                && lines[i].trim().ends_with('|')
            {
                table_lines.push(lines[i].trim());
                i += 1;
            }

            if table_lines.len() >= 2 {
                let parse_cells = |row: &str| -> Vec<String> {
                    let trimmed = row.trim_matches('|');
                    trimmed.split('|').map(|c| c.trim().to_string()).collect()
                };

                let headers = parse_cells(table_lines[0]);
                let is_sep = |row: &str| -> bool {
                    row.chars()
                        .all(|c| c == '|' || c == '-' || c == ':' || c == ' ')
                };

                let start_idx = if is_sep(table_lines[1]) { 2 } else { 1 };
                let mut rows = Vec::new();
                for row_str in &table_lines[start_idx..] {
                    let mut row_cells = parse_cells(row_str);
                    if row_cells.len() < headers.len() {
                        row_cells.resize(headers.len(), String::new());
                    } else if row_cells.len() > headers.len() {
                        row_cells.truncate(headers.len());
                    }
                    rows.push(row_cells);
                }

                blocks.push(TextBlock::Table { headers, rows });
                continue;
            }
        }

        // Horizontal Rule
        if line == "---" || line == "***" || line == "___" || line == "- - -" || line == "* * *" {
            blocks.push(TextBlock::Divider);
            i += 1;
            continue;
        }

        // Blockquote
        if let Some(rest) = line.strip_prefix("> ") {
            let mut q_lines = vec![rest.trim()];
            i += 1;
            while i < num_lines {
                if let Some(next_q) = lines[i].trim().strip_prefix("> ") {
                    q_lines.push(next_q.trim());
                    i += 1;
                } else {
                    break;
                }
            }
            blocks.push(TextBlock::Blockquote(q_lines.join(" ")));
            continue;
        }

        // Headings
        if let Some(rest) = line.strip_prefix("# ") {
            blocks.push(TextBlock::Heading {
                level: 1,
                text: rest.trim().to_string(),
            });
            i += 1;
            continue;
        } else if let Some(rest) = line.strip_prefix("## ") {
            blocks.push(TextBlock::Heading {
                level: 2,
                text: rest.trim().to_string(),
            });
            i += 1;
            continue;
        } else if let Some(rest) = line.strip_prefix("### ") {
            blocks.push(TextBlock::Heading {
                level: 3,
                text: rest.trim().to_string(),
            });
            i += 1;
            continue;
        } else if let Some(rest) = line.strip_prefix("#### ") {
            blocks.push(TextBlock::Heading {
                level: 4,
                text: rest.trim().to_string(),
            });
            i += 1;
            continue;
        }

        // Bullet lists
        if line.starts_with("- ") || line.starts_with("* ") || line.starts_with("+ ") {
            let bullet = "•".to_string();
            let text = line[2..].trim().to_string();
            blocks.push(TextBlock::ListItem { bullet, text });
            i += 1;
            continue;
        }

        // Numbered lists
        if let Some(dot_pos) = line.find(". ") {
            if dot_pos > 0 && dot_pos <= 3 && line[..dot_pos].chars().all(|c| c.is_ascii_digit()) {
                let bullet = format!("{}.", &line[..dot_pos]);
                let text = line[dot_pos + 2..].trim().to_string();
                blocks.push(TextBlock::ListItem { bullet, text });
                i += 1;
                continue;
            }
        }

        // Regular paragraph
        let mut para_lines = vec![line];
        i += 1;
        while i < num_lines {
            let next_line = lines[i].trim();
            if next_line.is_empty()
                || next_line.starts_with('#')
                || next_line.starts_with('|')
                || next_line.starts_with("> ")
                || next_line.starts_with("- ")
                || next_line.starts_with("* ")
                || next_line == "---"
                || next_line == "***"
            {
                break;
            }
            para_lines.push(next_line);
            i += 1;
        }

        blocks.push(TextBlock::Paragraph(para_lines.join(" ")));
    }

    blocks
}

pub fn render_message_content(ui: &mut egui::Ui, text: &str) -> Option<(String, String)> {
    let segments = parse_markdown_segments(text);
    let mut executed_tool = None;
    let base_wrap_width = ui.available_width().max(150.0);

    for (idx, segment) in segments.iter().enumerate() {
        ui.push_id(("msg_segment", idx), |ui| {
            match segment {
                ContentSegment::Text(t) => {
                    let blocks = parse_text_blocks(t);
                    for (b_idx, block) in blocks.into_iter().enumerate() {
                        ui.push_id(("block", b_idx), |ui| match block {
                            TextBlock::Heading { level, text } => {
                                let (size, color, pad_top, pad_bot) = match level {
                                    1 => (18.5, TEXT_PRIMARY, 12.0, 5.0),
                                    2 => (16.5, TEXT_PRIMARY, 10.0, 4.0),
                                    3 => (14.5, TEXT_BODY, 8.0, 3.0),
                                    _ => (SIZE_BODY, TEXT_MUTED, 6.0, 2.0),
                                };
                                ui.add_space(pad_top);
                                let job = create_rich_layout(
                                    &text,
                                    size,
                                    color,
                                    true,
                                    false,
                                    base_wrap_width,
                                );
                                ui.add(egui::Label::new(job).selectable(true).wrap());
                                ui.add_space(pad_bot);
                            }
                            TextBlock::Blockquote(text) => {
                                ui.add_space(4.0);
                                let inner_resp = ui.horizontal(|ui| {
                                    ui.add_space(12.0);
                                    let job = create_rich_layout(
                                        &text,
                                        SIZE_BODY,
                                        TEXT_MUTED,
                                        false,
                                        true,
                                        (base_wrap_width - 16.0).max(100.0),
                                    );
                                    ui.add(egui::Label::new(job).selectable(true).wrap());
                                });
                                let rect = inner_resp.response.rect;
                                ui.painter().rect_filled(
                                    Rect::from_min_max(
                                        Pos2::new(rect.left(), rect.top() + 2.0),
                                        Pos2::new(rect.left() + 2.5, rect.bottom() - 2.0),
                                    ),
                                    Rounding::same(1.0),
                                    ACCENT_BORDER,
                                );
                                ui.add_space(6.0);
                            }
                            TextBlock::Table { headers, rows } => {
                                ui.add_space(8.0);
                                let col_spacing = 16.0;
                                let col_widths = compute_column_widths(
                                    &headers,
                                    &rows,
                                    base_wrap_width,
                                    col_spacing,
                                );

                                Frame::none()
                                    .fill(BG_CODE)
                                    .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                                    .rounding(Rounding::same(9.0))
                                    .inner_margin(Margin::same(12.0))
                                    .show(ui, |ui| {
                                        egui::ScrollArea::horizontal()
                                            .id_salt(format!("table_scroll_{}_{}", idx, b_idx))
                                            .auto_shrink([false, true])
                                            .show(ui, |ui| {
                                                egui::Grid::new(format!(
                                                    "table_grid_{}_{}",
                                                    idx, b_idx
                                                ))
                                                .striped(true)
                                                .spacing([col_spacing, 10.0])
                                                .show(ui, |ui| {
                                                    for (c_idx, h) in headers.iter().enumerate() {
                                                        let col_w = col_widths
                                                            .get(c_idx)
                                                            .copied()
                                                            .unwrap_or(120.0);
                                                        ui.allocate_ui_with_layout(
                                                            Vec2::new(col_w, 0.0),
                                                            egui::Layout::top_down(
                                                                egui::Align::LEFT,
                                                            ),
                                                            |ui| {
                                                                ui.set_min_width(col_w);
                                                                ui.set_max_width(col_w);
                                                                let job = create_rich_layout(
                                                                    h,
                                                                    SIZE_UI,
                                                                    TEXT_PRIMARY,
                                                                    true,
                                                                    false,
                                                                    col_w,
                                                                );
                                                                ui.add(
                                                                    egui::Label::new(job)
                                                                        .selectable(true)
                                                                        .wrap(),
                                                                );
                                                            },
                                                        );
                                                    }
                                                    ui.end_row();

                                                    for row in &rows {
                                                        for (c_idx, cell) in
                                                            row.iter().enumerate()
                                                        {
                                                            let col_w = col_widths
                                                                .get(c_idx)
                                                                .copied()
                                                                .unwrap_or(120.0);
                                                            ui.allocate_ui_with_layout(
                                                                Vec2::new(col_w, 0.0),
                                                                egui::Layout::top_down(
                                                                    egui::Align::LEFT,
                                                                ),
                                                                |ui| {
                                                                    ui.set_min_width(col_w);
                                                                    ui.set_max_width(col_w);
                                                                    let job = create_rich_layout(
                                                                        cell,
                                                                        SIZE_UI,
                                                                        TEXT_BODY,
                                                                        false,
                                                                        false,
                                                                        col_w,
                                                                    );
                                                                    ui.add(
                                                                        egui::Label::new(job)
                                                                            .selectable(true)
                                                                            .wrap(),
                                                                    );
                                                                },
                                                            );
                                                        }
                                                        ui.end_row();
                                                    }
                                                });
                                            });
                                    });
                                ui.add_space(8.0);
                            }
                            TextBlock::Divider => {
                                ui.add_space(8.0);
                                let (rect, _) = ui.allocate_exact_size(
                                    Vec2::new(base_wrap_width, 1.0),
                                    egui::Sense::hover(),
                                );
                                ui.painter().rect_filled(rect, 0.0, BORDER_SUBTLE);
                                ui.add_space(8.0);
                            }
                            TextBlock::ListItem { bullet, text } => {
                                let mut job = egui::text::LayoutJob::default();
                                job.wrap.max_width = base_wrap_width;
                                job.wrap.break_anywhere = false;

                                job.append(
                                    &format!("  {}  ", bullet),
                                    0.0,
                                    egui::TextFormat {
                                        font_id: egui::FontId::new(
                                            SIZE_BODY,
                                            egui::FontFamily::Name("bold".into()),
                                        ),
                                        color: ACCENT,
                                        ..Default::default()
                                    },
                                );

                                append_rich_spans(
                                    &mut job, &text, SIZE_BODY, TEXT_BODY, false, false,
                                );
                                ui.add(egui::Label::new(job).selectable(true).wrap());
                                ui.add_space(4.0);
                            }
                            TextBlock::Paragraph(text) => {
                                let job = create_rich_layout(
                                    &text,
                                    SIZE_BODY,
                                    TEXT_BODY,
                                    false,
                                    false,
                                    base_wrap_width,
                                );
                                ui.add(egui::Label::new(job).selectable(true).wrap());
                                ui.add_space(6.0);
                            }
                        });
                    }
                }
                ContentSegment::CodeBlock { language, code } => {
                    ui.add_space(6.0);

                    Frame::none()
                        .fill(BG_CODE)
                        .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                        .rounding(Rounding::same(9.0))
                        .inner_margin(Margin::same(0.0))
                        .show(ui, |ui| {
                            // Code header bar
                            Frame::none()
                                .fill(BG_CODE_HEADER)
                                .rounding(Rounding {
                                    nw: 9.0,
                                    ne: 9.0,
                                    sw: 0.0,
                                    se: 0.0,
                                })
                                .inner_margin(Margin::symmetric(12.0, 6.0))
                                .show(ui, |ui| {
                                    ui.horizontal(|ui| {
                                        ui.label(
                                            RichText::new(language)
                                                .monospace()
                                                .color(TEXT_MUTED)
                                                .size(12.0),
                                        );

                                        ui.with_layout(
                                            egui::Layout::right_to_left(egui::Align::Center),
                                            |ui| {
                                                let copy_btn = ui.add(
                                                    egui::Button::new(
                                                        RichText::new("Copy")
                                                            .color(TEXT_MUTED)
                                                            .size(11.5),
                                                    )
                                                    .fill(Color32::TRANSPARENT)
                                                    .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                                                    .rounding(Rounding::same(5.0)),
                                                );

                                                if copy_btn.clicked() {
                                                    ui.output_mut(|o| {
                                                        o.copied_text = code.clone();
                                                    });
                                                }

                                                let lower_lang = language.to_lowercase();
                                                let is_python =
                                                    lower_lang == "python" || lower_lang == "py";
                                                let is_shell = lower_lang == "sh"
                                                    || lower_lang == "bash"
                                                    || lower_lang == "powershell"
                                                    || lower_lang == "cmd"
                                                    || lower_lang == "cargo";

                                                if is_python || is_shell {
                                                    ui.add_space(6.0);
                                                    let run_btn = ui.add(
                                                        egui::Button::new(
                                                            RichText::new("Run")
                                                                .color(STATUS_OK)
                                                                .strong()
                                                                .size(11.5),
                                                        )
                                                        .fill(STATUS_OK_SOFT)
                                                        .stroke(Stroke::new(1.0_f32, STATUS_OK_BORDER))
                                                        .rounding(Rounding::same(5.0)),
                                                    );

                                                    if run_btn.clicked() {
                                                        let tool_name = if is_python {
                                                            "execute_python".to_string()
                                                        } else {
                                                            "run_command".to_string()
                                                        };
                                                        executed_tool =
                                                            Some((tool_name, code.clone()));
                                                    }
                                                }
                                            },
                                        );
                                    });
                                });

                            // Code body
                            Frame::none()
                                .inner_margin(Margin::symmetric(14.0, 12.0))
                                .show(ui, |ui| {
                                    egui::ScrollArea::horizontal()
                                        .id_salt(format!("code_scroll_{}_{}", idx, language))
                                        .auto_shrink([false, true])
                                        .show(ui, |ui| {
                                            ui.add(
                                                egui::Label::new(
                                                    RichText::new(code)
                                                        .monospace()
                                                        .color(TEXT_BODY)
                                                        .size(SIZE_MONO),
                                                )
                                                .selectable(true),
                                            );
                                        });
                                });
                        });

                    ui.add_space(8.0);
                }
            }
        });
    }

    executed_tool
}

pub fn render_welcome_hero(
    ui: &mut egui::Ui,
    active_model: &str,
    server_url: &str,
) -> Option<String> {
    let mut selected_action = None;

    let max_w = 740.0;
    let avail_w = ui.available_width();
    let avail_h = ui.available_height();
    let side_pad = ((avail_w - max_w) / 2.0).max(16.0);
    let top_pad = ((avail_h - 360.0) * 0.34).clamp(24.0, 120.0);

    ui.add_space(top_pad);

    ui.horizontal(|ui| {
        ui.add_space(side_pad);
        ui.vertical(|ui| {
            let col_w = max_w.min(avail_w - 32.0).max(300.0);
            ui.set_max_width(col_w);

            // Brand mark + Title
            ui.horizontal(|ui| {
                let (mark_rect, _) =
                    ui.allocate_exact_size(Vec2::splat(34.0), egui::Sense::hover());
                theme::draw_silo_mark(ui.painter(), mark_rect.center(), 13.0, ACCENT);
                ui.add_space(8.0);
                ui.vertical(|ui| {
                    ui.label(
                        RichText::new("Silo")
                            .size(SIZE_DISPLAY)
                            .strong()
                            .color(TEXT_PRIMARY),
                    );
                    let host_label = if server_url.contains(":1234") {
                        "LM Studio"
                    } else if server_url.contains(":8080") || server_url.contains(":8085") {
                        "llama.cpp"
                    } else if server_url.contains(":8086") {
                        "PolyStrata"
                    } else if server_url.contains(":11434") {
                        "Ollama"
                    } else if server_url.contains(":8000") {
                        "vLLM"
                    } else if server_url.contains("openrouter.ai") {
                        "OpenRouter"
                    } else {
                        "Local host"
                    };
                    ui.label(
                        RichText::new(format!(
                            "Encrypted local workbench  ·  {}  ·  {}",
                            host_label, active_model
                        ))
                        .size(SIZE_UI)
                        .color(TEXT_MUTED),
                    );
                });
            });

            ui.add_space(28.0);

            // Clickable starter workflows (whole tile interactive, zero nested buttons)
            let starters = [
                (
                    "Deep technical research",
                    "Multi-step web search, markdown extraction, and citation synthesis.",
                    "/deep",
                    "/deep Analyze state-of-the-art zero-copy IPC primitives in modern kernels vs DPDK",
                ),
                (
                    "Python verification sandbox",
                    "Run local Python scripts to check math, benchmarks, and statistical bounds.",
                    "/calc",
                    "/calc verify entropy bounds and NIST SP 800-22 test distribution for 100k samples",
                ),
                (
                    "Host shell diagnostics",
                    "Execute local build commands, run test suites, and inspect host state.",
                    "/run",
                    "/run cargo test --release -- --nocapture",
                ),
                (
                    "Systems security audit",
                    "Review eBPF probes, hashing pipelines, and boundary conditions.",
                    "Review",
                    "Audit eBPF execve probe and streaming BLAKE3 hashing pipeline against suspicious binaries",
                ),
            ];

            let gap = 12.0;
            let card_w = ((col_w - gap) / 2.0).max(200.0);
            let card_h = 98.0;

            for row in 0..2 {
                ui.horizontal(|ui| {
                    for col in 0..2 {
                        let idx = row * 2 + col;
                        let (title, desc, cmd_hint, prompt) = starters[idx];

                        let (rect, resp) = ui.allocate_exact_size(
                            Vec2::new(card_w, card_h),
                            egui::Sense::click(),
                        );
                        let hovered = resp.hovered();

                        let fill = if hovered {
                            BG_SURFACE_HOVER
                        } else {
                            BG_SURFACE
                        };
                        let stroke = if hovered {
                            Stroke::new(1.0_f32, BORDER_STRONG)
                        } else {
                            Stroke::new(1.0_f32, BORDER_SUBTLE)
                        };

                        let painter = ui.painter();
                        painter.rect(rect, Rounding::same(10.0), fill, stroke);

                        // Subtle left accent indicator on hover
                        if hovered {
                            let accent_bar = Rect::from_min_max(
                                Pos2::new(rect.left() + 1.0, rect.top() + 14.0),
                                Pos2::new(rect.left() + 3.0, rect.bottom() - 14.0),
                            );
                            painter.rect_filled(accent_bar, Rounding::same(1.0), ACCENT);
                        }

                        // Content painted cleanly inside card bounds
                        let inner = rect.shrink2(Vec2::new(16.0, 14.0));
                        let mut child_ui = ui.new_child(
                            egui::UiBuilder::new()
                                .max_rect(inner)
                                .layout(egui::Layout::top_down(egui::Align::LEFT)),
                        );
                        child_ui.horizontal(|ui| {
                            ui.label(
                                RichText::new(title)
                                    .size(SIZE_BODY)
                                    .strong()
                                    .color(TEXT_PRIMARY),
                            );
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    ui.label(
                                        RichText::new(cmd_hint)
                                            .monospace()
                                            .size(11.5)
                                            .color(if hovered { ACCENT } else { TEXT_FAINT }),
                                    );
                                },
                            );
                        });
                        child_ui.add_space(4.0);
                        child_ui.add(
                            egui::Label::new(
                                RichText::new(desc).size(SIZE_UI).color(TEXT_MUTED),
                            )
                            .wrap()
                            .selectable(false),
                        );

                        if resp.clicked() {
                            selected_action = Some(prompt.to_string());
                        }

                        if col == 0 {
                            ui.add_space(gap);
                        }
                    }
                });
                if row == 0 {
                    ui.add_space(gap);
                }
            }
        });
        ui.add_space(side_pad);
    });

    selected_action
}

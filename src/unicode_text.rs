use eframe::egui;
use eframe::egui::text::{CCursor, CCursorRange};

/// Unicode-aware word character check (covers Cyrillic, Latin, CJK, digits, and `_`).
#[inline]
pub fn is_unicode_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

fn next_word_boundary_char_index(it: impl Iterator<Item = char>, mut index: usize) -> usize {
    let mut it = it.skip(index);
    if let Some(_first) = it.next() {
        index += 1;

        if let Some(second) = it.next() {
            index += 1;
            let second_is_word = is_unicode_word_char(second);
            for next in it {
                if is_unicode_word_char(next) != second_is_word {
                    break;
                }
                index += 1;
            }
        }
    }
    index
}

/// Find the start of the previous word (in char indices) from `ccursor_idx`.
pub fn find_unicode_word_start(text: &str, ccursor_idx: usize) -> usize {
    let num_chars = text.chars().count();
    let clamped = ccursor_idx.min(num_chars);
    num_chars - next_word_boundary_char_index(text.chars().rev(), num_chars - clamped)
}

/// Find the end of the next word (in char indices) from `ccursor_idx`.
pub fn find_unicode_word_end(text: &str, ccursor_idx: usize) -> usize {
    let num_chars = text.chars().count();
    let clamped = ccursor_idx.min(num_chars);
    next_word_boundary_char_index(text.chars(), clamped)
}

/// Word/token range `[start, end)` around `char_idx` for double-click selection.
pub fn unicode_word_bounds_at(text: &str, char_idx: usize) -> (usize, usize) {
    let chars: Vec<char> = text.chars().collect();
    if chars.is_empty() {
        return (0, 0);
    }
    let idx = char_idx.min(chars.len().saturating_sub(1));
    let target = chars[idx];

    let same_class = |c: char| -> bool {
        if is_unicode_word_char(target) {
            is_unicode_word_char(c)
        } else if target.is_whitespace() && target != '\n' && target != '\r' {
            c.is_whitespace() && c != '\n' && c != '\r'
        } else {
            !is_unicode_word_char(c) && !c.is_whitespace()
        }
    };

    let mut start = idx;
    while start > 0 && same_class(chars[start - 1]) {
        start -= 1;
    }
    let mut end = idx + 1;
    while end < chars.len() && same_class(chars[end]) {
        end += 1;
    }
    (start, end)
}

fn char_to_byte_idx(text: &str, char_idx: usize) -> usize {
    text.char_indices()
        .nth(char_idx)
        .map(|(b, _)| b)
        .unwrap_or(text.len())
}

/// Delete `[start_char, end_char)` from `text` and return the new cursor char index.
pub fn delete_char_range(text: &mut String, start_char: usize, end_char: usize) -> usize {
    let (lo, hi) = if start_char <= end_char {
        (start_char, end_char)
    } else {
        (end_char, start_char)
    };
    if lo == hi {
        return lo;
    }
    let b_lo = char_to_byte_idx(text, lo);
    let b_hi = char_to_byte_idx(text, hi);
    text.replace_range(b_lo..b_hi, "");
    lo
}

/// Render an `egui::TextEdit` with Unicode-aware `Ctrl+Backspace`, `Ctrl+Delete`,
/// `Ctrl+Left/Right` (including `Shift` selection), and double-click word selection.
pub fn show_unicode_text_edit(
    ui: &mut egui::Ui,
    id_salt: impl std::hash::Hash,
    text: &mut String,
    multiline: bool,
    configure: impl for<'a> FnOnce(egui::TextEdit<'a>) -> egui::TextEdit<'a>,
) -> egui::Response {
    let id = ui.make_persistent_id(id_salt);
    let mut text_modified = false;

    if ui.memory(|m| m.has_focus(id)) {
        if let Some(mut state) = egui::TextEdit::load_state(ui.ctx(), id) {
            if let Some(mut range) = state.cursor.char_range() {
                let mut state_dirty = false;

                ui.ctx().input_mut(|i| {
                    i.events.retain(|ev| {
                        let egui::Event::Key {
                            key,
                            pressed: true,
                            modifiers,
                            ..
                        } = ev
                        else {
                            return true;
                        };

                        let ctrl = (modifiers.ctrl || modifiers.command) && !modifiers.alt;
                        if !ctrl {
                            return true;
                        }

                        match key {
                            egui::Key::Backspace if !modifiers.shift => {
                                let p = range.primary.index;
                                let s = range.secondary.index;
                                let new_idx = if p != s {
                                    delete_char_range(text, p, s)
                                } else {
                                    let word_start = find_unicode_word_start(text, p);
                                    delete_char_range(text, word_start, p)
                                };
                                range = CCursorRange::one(CCursor::new(new_idx));
                                text_modified = true;
                                state_dirty = true;
                                false
                            }
                            egui::Key::Delete if !modifiers.shift => {
                                let p = range.primary.index;
                                let s = range.secondary.index;
                                let new_idx = if p != s {
                                    delete_char_range(text, p, s)
                                } else {
                                    let word_end = find_unicode_word_end(text, p);
                                    delete_char_range(text, p, word_end)
                                };
                                range = CCursorRange::one(CCursor::new(new_idx));
                                text_modified = true;
                                state_dirty = true;
                                false
                            }
                            egui::Key::ArrowLeft => {
                                let new_primary = find_unicode_word_start(text, range.primary.index);
                                range = if modifiers.shift {
                                    CCursorRange::two(range.secondary, CCursor::new(new_primary))
                                } else {
                                    CCursorRange::one(CCursor::new(new_primary))
                                };
                                state_dirty = true;
                                false
                            }
                            egui::Key::ArrowRight => {
                                let new_primary = find_unicode_word_end(text, range.primary.index);
                                range = if modifiers.shift {
                                    CCursorRange::two(range.secondary, CCursor::new(new_primary))
                                } else {
                                    CCursorRange::one(CCursor::new(new_primary))
                                };
                                state_dirty = true;
                                false
                            }
                            _ => true,
                        }
                    });
                });

                if state_dirty {
                    state.cursor.set_char_range(Some(range));
                    state.store(ui.ctx(), id);
                }
            }
        }
    }

    let base_edit = if multiline {
        egui::TextEdit::multiline(text)
    } else {
        egui::TextEdit::singleline(text)
    };
    let mut output = configure(base_edit).id(id).show(ui);
    if text_modified {
        output.response.mark_changed();
    }

    if output.response.double_clicked() {
        if let Some(pos) = ui.input(|i| i.pointer.interact_pos()) {
            let cursor = output.galley.cursor_from_pos(pos - output.galley_pos);
            let (start, end) = unicode_word_bounds_at(text, cursor.ccursor.index);
            output.state.cursor.set_char_range(Some(CCursorRange::two(
                CCursor::new(start),
                CCursor::new(end),
            )));
            output.state.store(ui.ctx(), id);
        }
    }

    output.response
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_cyrillic_word_navigation_and_deletion() {
        let mut s = "Привет мир тест".to_string();
        let len = s.chars().count();
        assert_eq!(find_unicode_word_start(&s, len), 11); // start of "тест"
        let new_idx = delete_char_range(&mut s, 11, len);
        assert_eq!(s, "Привет мир ");
        assert_eq!(new_idx, 11);

        let next_start = find_unicode_word_start(&s, new_idx);
        assert_eq!(next_start, 7); // start of "мир "
        delete_char_range(&mut s, next_start, new_idx);
        assert_eq!(s, "Привет ");
    }

    #[test]
    fn test_cyrillic_double_click_bounds() {
        let s = "Привет, мир! Hello_world";
        // 'и' in "Привет" (index 2)
        assert_eq!(unicode_word_bounds_at(s, 2), (0, 6));
        // 'и' in "мир" (index 9)
        assert_eq!(unicode_word_bounds_at(s, 9), (8, 11));
        // 'w' in "Hello_world" (index 20)
        assert_eq!(unicode_word_bounds_at(s, 20), (13, 24));
    }

    #[test]
    fn test_unicode_word_end() {
        let s = "раз два три";
        assert_eq!(find_unicode_word_end(s, 0), 3);
        assert_eq!(find_unicode_word_end(s, 3), 7);
    }
}

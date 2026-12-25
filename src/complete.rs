use std::collections::HashMap;
use std::path::Path;

use crate::buffer::{char_len, char_to_byte_idx, TextBuffer};
use crate::format::{self, FormatConfig};

const MAX_SUGGESTIONS: usize = 6;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompletionItem {
    pub text: String,
    pub from_buffer: bool,
}

#[derive(Debug, Clone)]
pub struct CompletionMenu {
    pub prefix_start_col: usize,
    pub items: Vec<CompletionItem>,
    pub selected: usize,
}

fn is_ident_char(ch: char, allow_hyphen: bool) -> bool {
    ch.is_alphanumeric() || ch == '_' || ch == '$' || (allow_hyphen && (ch == '-' || ch == '@'))
}

fn buffer_ext(buf: &TextBuffer) -> String {
    buf.path.as_deref().and_then(Path::extension).and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase()
}

pub(crate) fn compute_completions(buf: &TextBuffer, force: bool) -> Option<CompletionMenu> {
    let ext = buffer_ext(buf);
    let allow_hyphen = matches!(ext.as_str(), "css" | "scss" | "html" | "htm");
    let row = buf.cursor.row;
    let line = buf.lines.get(row)?;
    let before: Vec<char> = line.chars().take(buf.cursor.col).collect();
    let mut start = before.len();
    while start > 0 && is_ident_char(before[start - 1], allow_hyphen) {
        start -= 1;
    }
    let prefix: String = before[start..].iter().collect();
    if prefix.chars().next().map(|c| c.is_ascii_digit()).unwrap_or(false) {
        return None;
    }
    let plen = char_len(&prefix);
    if (!force && plen < 2) || (force && plen == 0 && buf.lines.iter().all(String::is_empty)) {
        return None;
    }

    let all_cur: Vec<char> = line.chars().collect();
    let mut cur_end = buf.cursor.col.min(all_cur.len());
    while cur_end < all_cur.len() && is_ident_char(all_cur[cur_end], allow_hyphen) {
        cur_end += 1;
    }

    let mut seen: HashMap<String, (i32, bool)> = HashMap::new();
    let pref_low = prefix.to_lowercase();
    let pref_chars: Vec<char> = pref_low.chars().collect();

    for (r_idx, l) in buf.lines.iter().enumerate() {
        let dist = r_idx.abs_diff(row).min(250) as i32;
        let l_chars: Vec<char> = l.chars().collect();
        let mut i = 0;
        while i < l_chars.len() {
            if !is_ident_char(l_chars[i], allow_hyphen) || l_chars[i].is_ascii_digit() {
                i += 1;
                continue;
            }
            let w_start = i;
            while i < l_chars.len() && is_ident_char(l_chars[i], allow_hyphen) {
                i += 1;
            }
            if (r_idx == row && w_start == start && i == cur_end) || i - w_start < 3 {
                continue;
            }
            let word: String = l_chars[w_start..i].iter().collect();
            if word == prefix || word.chars().all(|c| c == '-') {
                continue;
            }
            if let Some(base) = score_candidate(&word, &prefix, &pref_low, &pref_chars) {
                let score = base + 40 - dist / 4;
                let entry = seen.entry(word).or_insert((score, true));
                if score > entry.0 { *entry = (score, true); }
            }
        }
    }

    for &kw in language_keywords(&ext) {
        if kw != prefix {
            if let Some(score) = score_candidate(kw, &prefix, &pref_low, &pref_chars) {
                seen.entry(kw.to_string()).or_insert((score, false));
            }
        }
    }

    let mut ranked: Vec<(i32, CompletionItem)> = seen
        .into_iter()
        .map(|(text, (score, from_buffer))| (score, CompletionItem { text, from_buffer }))
        .collect();
    ranked.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.text.len().cmp(&b.1.text.len())).then_with(|| a.1.text.cmp(&b.1.text)));

    let items: Vec<CompletionItem> = ranked.into_iter().take(MAX_SUGGESTIONS).map(|(_, item)| item).collect();
    if items.is_empty() { return None; }

    Some(CompletionMenu { prefix_start_col: start, items, selected: 0 })
}

fn score_candidate(cand: &str, prefix: &str, pref_low: &str, pref_chars: &[char]) -> Option<i32> {
    if prefix.is_empty() { return Some(100); }
    if cand.starts_with(prefix) { return Some(1000); }
    let c_low = cand.to_lowercase();
    if c_low.starts_with(pref_low) { return Some(750); }
    if pref_chars.len() >= 3 {
        let mut qi = 0;
        for ch in c_low.chars() {
            if qi < pref_chars.len() && ch == pref_chars[qi] { qi += 1; }
        }
        if qi == pref_chars.len() { return Some(420); }
    }
    None
}

pub(crate) fn accept_completion(buf: &mut TextBuffer, menu: &CompletionMenu) -> bool {
    let Some(item) = menu.items.get(menu.selected) else { return false };
    let row = buf.cursor.row;
    let Some(line) = buf.lines.get_mut(row) else { return false };
    let start_b = char_to_byte_idx(line, menu.prefix_start_col);
    let end_b = char_to_byte_idx(line, buf.cursor.col);
    if start_b > end_b || end_b > line.len() { return false; }
    line.replace_range(start_b..end_b, &item.text);
    buf.cursor.col = menu.prefix_start_col + char_len(&item.text);
    buf.dirty = true;
    buf.version = buf.version.wrapping_add(1);
    true
}

pub(crate) fn is_html_void_tag(tag: &str) -> bool {
    matches!(
        tag.to_ascii_lowercase().as_str(),
        "area" | "base" | "br" | "col" | "embed" | "hr" | "img" | "input"
            | "link" | "meta" | "param" | "source" | "track" | "wbr"
    )
}

pub(crate) fn handle_autopair_char(buf: &mut TextBuffer, ch: char, ext: &str) -> bool {
    let Some(line) = buf.lines.get(buf.cursor.row).cloned() else { return false };
    let col = buf.cursor.col;
    let prev = if col > 0 { line.chars().nth(col - 1) } else { None };
    let next = line.chars().nth(col);
    let is_rust = ext == "rs";

    if prev == Some('\\') { return false; }

    if ch == '>' && matches!(ext, "html" | "htm") && prev != Some('/') {
        let before: String = line.chars().take(col).collect();
        let after: String = line.chars().skip(col).collect();
        if !after.trim_start().starts_with("</") {
            if let Some(tag) = open_html_tag_before_gt(&before) {
                if !is_html_void_tag(&tag) {
                    buf.insert_char('>');
                    let closing = format!("</{tag}>");
                    let back = -(char_len(&closing) as isize);
                    closing.chars().for_each(|c| buf.insert_char(c));
                    buf.move_cursor(0, back);
                    return true;
                }
            }
        }
    }

    if matches!(ch, ')' | ']' | '}' | '"' | '\'' | '`') && next == Some(ch) {
        buf.move_cursor(0, 1);
        return true;
    }

    let can_open = next.map(|c| c.is_whitespace() || matches!(c, ')' | ']' | '}' | '>' | ',' | ';' | ':')).unwrap_or(true);
    if !can_open { return false; }

    let close = match ch {
        '(' => Some(')'),
        '[' => Some(']'),
        '{' => Some('}'),
        '"' | '`' if !prev.map(char::is_alphanumeric).unwrap_or(false) => Some(ch),
        '\'' if !prev.map(|c| c.is_alphanumeric() || (is_rust && matches!(c, '&' | '<'))).unwrap_or(false) => Some('\''),
        _ => None,
    };

    if let Some(closing) = close {
        buf.insert_char(ch);
        buf.insert_char(closing);
        buf.move_cursor(0, -1);
        true
    } else {
        false
    }
}

fn open_html_tag_before_gt(before: &str) -> Option<String> {
    let lt = before.rfind('<')?;
    let inside = &before[lt + 1..];
    if inside.is_empty() || inside.starts_with(['/', '!', '?']) || inside.contains('>') {
        return None;
    }
    let name: String = inside.chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '-').collect();
    if name.chars().next().map(|c| c.is_ascii_alphabetic()).unwrap_or(false) { Some(name) } else { None }
}

pub(crate) fn handle_autopair_backspace(buf: &mut TextBuffer) -> bool {
    let Some(line) = buf.lines.get(buf.cursor.row) else { return false };
    let col = buf.cursor.col;
    if col == 0 { return false; }
    let (prev, next) = (line.chars().nth(col - 1), line.chars().nth(col));
    let is_pair = matches!(
        (prev, next),
        (Some('('), Some(')')) | (Some('['), Some(']')) | (Some('{'), Some('}'))
            | (Some('"'), Some('"')) | (Some('\''), Some('\'')) | (Some('`'), Some('`'))
    );
    if is_pair { buf.delete_forward(); buf.delete_back(); true } else { false }
}

pub(crate) fn type_char_assisted(buf: &mut TextBuffer, ch: char, ext: &str) -> Option<CompletionMenu> {
    if !handle_autopair_char(buf, ch, ext) { buf.insert_char(ch); }
    compute_completions(buf, false)
}

pub(crate) fn backspace_assisted(buf: &mut TextBuffer, cfg: FormatConfig) -> Option<CompletionMenu> {
    if !handle_autopair_backspace(buf) && !format::smart_backspace_indent(buf, cfg) { buf.delete_back(); }
    compute_completions(buf, false)
}

fn language_keywords(ext: &str) -> &'static [&'static str] {
    match ext {
        "js" | "mjs" | "cjs" | "jsx" | "ts" | "mts" | "cts" | "tsx" => &[
            "interface", "export", "import", "from", "const", "let", "function", "return",
            "async", "await", "type", "enum", "class", "extends", "implements", "readonly",
            "satisfies", "typeof", "keyof", "Promise", "Record", "Partial", "Pick", "Omit",
            "ReturnType", "string", "number", "boolean", "unknown", "undefined", "null",
            "true", "false", "console.log", "useState", "useEffect", "useMemo", "useCallback",
            "useRef", "try", "catch", "finally", "throw", "switch", "default",
        ],
        "html" | "htm" => &[
            "DOCTYPE", "html", "head", "body", "meta", "title", "link", "script", "style",
            "header", "nav", "main", "section", "article", "aside", "footer", "div", "span",
            "button", "input", "label", "form", "select", "option", "textarea", "img", "svg",
            "canvas", "video", "audio", "table", "thead", "tbody", "ul", "ol", "li", "class",
            "href", "src", "type", "placeholder", "value", "name", "disabled", "required",
            "charset", "viewport", "stylesheet", "defer", "module",
        ],
        "css" | "scss" => &[
            "display", "flex", "grid", "none", "block", "inline-flex", "flex-direction",
            "justify-content", "align-items", "align-content", "flex-wrap", "gap",
            "grid-template-columns", "grid-template-rows", "position", "relative", "absolute",
            "fixed", "sticky", "inset", "width", "height", "max-width", "min-height", "margin",
            "padding", "border", "border-radius", "background", "background-color", "color",
            "font-family", "font-size", "font-weight", "line-height", "text-align",
            "text-decoration", "box-shadow", "opacity", "overflow", "hidden", "cursor",
            "pointer", "transition", "transform", "z-index", "box-sizing", "border-box",
            "linear-gradient", "clamp", "@media", "@keyframes",
        ],
        "rs" => &[
            "fn", "pub", "struct", "enum", "impl", "trait", "match", "let", "mut", "const",
            "use", "mod", "crate", "super", "Self", "Option", "Some", "None", "Result", "Ok",
            "Err", "String", "Vec", "Path", "PathBuf", "println!", "eprintln!", "format!",
            "vec!", "anyhow", "bail!", "return", "async", "await", "where", "derive", "Clone",
            "Debug", "Default", "PartialEq", "Eq", "true", "false",
        ],
        "py" => &[
            "def", "class", "import", "from", "return", "async", "await", "None", "True",
            "False", "self", "elif", "except", "finally", "raise", "with", "yield", "print",
        ],
        "json" => &["true", "false", "null"],
        _ => &[],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn autocomplete_and_autopairs_work_for_ts_rust_html_and_css() {
        let mut buf = TextBuffer::empty(Some("app.tsx".into()));
        "const userProfile = 1;\n".chars().for_each(|c| buf.insert_char(c));
        "us".chars().for_each(|c| buf.insert_char(c));
        let menu = compute_completions(&buf, false).expect("debe sugerir");
        assert_eq!(menu.items[0].text, "userProfile");
        assert!(accept_completion(&mut buf, &menu));

        let mut html = TextBuffer::empty(Some("index.html".into()));
        "<section class=\"box\"".chars().for_each(|c| html.insert_char(c));
        assert!(handle_autopair_char(&mut html, '>', "html"));
        assert_eq!(html.lines[0], "<section class=\"box\"></section>");

        let mut css = TextBuffer::empty(Some("styles.css".into()));
        "justify-c".chars().for_each(|c| css.insert_char(c));
        let c_menu = compute_completions(&css, false).expect("debe sugerir propiedad CSS");
        assert_eq!(c_menu.items[0].text, "justify-content");

        let mut rs_buf = TextBuffer::empty(Some("lib.rs".into()));
        rs_buf.insert_char('&');
        assert!(!handle_autopair_char(&mut rs_buf, '\'', "rs"));
    }
}

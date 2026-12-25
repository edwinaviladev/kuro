use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

use crate::buffer::{char_len, Cursor, TextBuffer};
use crate::complete::is_html_void_tag;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FormatConfig {
    pub use_tabs: bool,
    pub indent_size: usize,
    pub trim_trailing_ws: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum LintKind { Hint, Warn, Error }

#[derive(Debug, Clone)]
pub struct LineIssue { pub kind: LintKind, pub message: String }

#[derive(Debug, Clone, Default)]
pub struct LintReport {
    pub per_line: Vec<Option<LineIssue>>,
    pub errors: usize,
    pub warnings: usize,
}

impl FormatConfig {
    pub fn resolve(root: &Path, file_path: Option<&Path>) -> Self {
        let ext = file_path.and_then(Path::extension).and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
        let file_name = file_path.and_then(Path::file_name).and_then(|n| n.to_str()).unwrap_or("");

        let mut cfg = if file_name.eq_ignore_ascii_case("Makefile") || ext == "go" {
            Self { use_tabs: true, indent_size: 4, trim_trailing_ws: true }
        } else if matches!(ext.as_str(), "js" | "mjs" | "cjs" | "jsx" | "ts" | "mts" | "cts" | "tsx" | "json" | "html" | "htm" | "css" | "scss" | "yaml" | "yml" | "md") {
            Self { use_tabs: false, indent_size: 2, trim_trailing_ws: ext != "md" }
        } else {
            Self { use_tabs: false, indent_size: 4, trim_trailing_ws: true }
        };

        if let Ok(raw) = fs::read_to_string(root.join(".editorconfig")) {
            let target = if !file_name.is_empty() { file_name } else { "file.txt" };
            apply_editorconfig(&raw, target, &ext, &mut cfg);
        }
        cfg
    }

    pub fn badge(self) -> String {
        if self.use_tabs { "tabs".into() } else { format!("{} esp", self.indent_size) }
    }
}

fn apply_editorconfig(raw: &str, file_name: &str, ext: &str, cfg: &mut FormatConfig) {
    let mut active = false;
    for raw_line in raw.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') { continue; }
        if let Some(sec) = line.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            active = editorconfig_matches(sec.trim(), file_name, ext);
            continue;
        }
        if !active { continue; }
        let Some((k, v)) = line.split_once('=') else { continue };
        let (key, val) = (k.trim().to_ascii_lowercase(), v.trim().to_ascii_lowercase());
        match key.as_str() {
            "indent_style" => cfg.use_tabs = val == "tab",
            "indent_size" | "tab_width" => {
                if let Ok(n) = val.parse::<usize>() { if (1..=8).contains(&n) { cfg.indent_size = n; } }
            }
            "trim_trailing_whitespace" => cfg.trim_trailing_ws = val == "true",
            _ => {}
        }
    }
}

fn editorconfig_matches(pat: &str, file_name: &str, ext: &str) -> bool {
    let base = pat.rsplit('/').next().unwrap_or(pat);
    if base == "*" { return true; }
    if let Some(brace) = base.strip_prefix("*.{").and_then(|s| s.strip_suffix('}')) {
        return brace.split(',').any(|item| item.trim().eq_ignore_ascii_case(ext));
    }
    if let Some(e) = base.strip_prefix("*.") { return e.eq_ignore_ascii_case(ext); }
    base.eq_ignore_ascii_case(file_name)
}

pub(crate) fn insert_smart_tab(buf: &mut TextBuffer, cfg: FormatConfig) {
    if cfg.use_tabs {
        buf.insert_char('\t');
    } else {
        let step = cfg.indent_size.max(1);
        (0..(step - (buf.cursor.col % step))).for_each(|_| buf.insert_char(' '));
    }
}

pub(crate) fn outdent_line(buf: &mut TextBuffer, cfg: FormatConfig) -> bool {
    let Some(line) = buf.lines.get_mut(buf.cursor.row) else { return false };
    let remove_bytes = if line.starts_with('\t') { 1 } else {
        line.chars().take(cfg.indent_size.max(1)).take_while(|&c| c == ' ').count()
    };
    if remove_bytes == 0 { return false; }
    line.replace_range(0..remove_bytes, "");
    buf.cursor.col = buf.cursor.col.saturating_sub(remove_bytes);
    buf.dirty = true;
    buf.version = buf.version.wrapping_add(1);
    true
}

pub(crate) fn smart_backspace_indent(buf: &mut TextBuffer, cfg: FormatConfig) -> bool {
    if cfg.use_tabs || buf.cursor.col == 0 { return false; }
    let Some(line) = buf.lines.get(buf.cursor.row) else { return false };
    if !line.chars().take(buf.cursor.col).all(|c| c == ' ') { return false; }
    let count = ((buf.cursor.col - 1) % cfg.indent_size.max(1)) + 1;
    (0..count).for_each(|_| buf.delete_back());
    true
}

pub(crate) fn insert_smart_newline(buf: &mut TextBuffer, cfg: FormatConfig) {
    let row = buf.cursor.row.min(buf.lines.len().saturating_sub(1));
    let col = buf.cursor.col;
    let line = buf.lines.get(row).cloned().unwrap_or_default();
    let leading: String = line.chars().take(col).take_while(|&c| c == ' ' || c == '\t').collect();
    let prev = line.chars().take(col).filter(|c| !c.is_whitespace()).last();
    let next = line.chars().nth(col);
    let after: String = line.chars().skip(col).collect();
    let rest_ws = after.chars().all(char::is_whitespace);
    let unit = if cfg.use_tabs { "\t".to_string() } else { " ".repeat(cfg.indent_size.max(1)) };

    let between_pair = matches!((prev, next), (Some('{'), Some('}')) | (Some('('), Some(')')) | (Some('['), Some(']')))
        || (prev == Some('>') && after.trim_start().starts_with("</"));
    if between_pair {
        buf.insert_newline();
        format!("{leading}{unit}").chars().for_each(|c| buf.insert_char(c));
        let target = buf.cursor;
        buf.insert_newline();
        leading.chars().for_each(|c| buf.insert_char(c));
        buf.cursor = target;
    } else if rest_ws && matches!(prev, Some('{' | '(' | '[' | ':')) {
        buf.insert_newline();
        format!("{leading}{unit}").chars().for_each(|c| buf.insert_char(c));
    } else {
        buf.insert_newline();
        leading.chars().for_each(|c| buf.insert_char(c));
    }
}

pub(crate) fn normalize_buffer(buf: &mut TextBuffer, cfg: FormatConfig) -> usize {
    let step = cfg.indent_size.max(1);
    let mut changed = 0usize;
    for line in &mut buf.lines {
        let ws_bytes: usize = line.chars().take_while(|&c| c == ' ' || c == '\t').map(char::len_utf8).sum();
        let (ws, rest) = line.split_at(ws_bytes);
        let new_ws = if cfg.use_tabs {
            let cols: usize = ws.chars().map(|c| if c == '\t' { step } else { 1 }).sum();
            format!("{}{}", "\t".repeat(cols / step), " ".repeat(cols % step))
        } else {
            ws.replace('\t', &" ".repeat(step))
        };
        let body = if cfg.trim_trailing_ws { rest.trim_end_matches([' ', '\t']) } else { rest };
        let rebuilt = if body.is_empty() && cfg.trim_trailing_ws { String::new() } else { format!("{new_ws}{body}") };
        if *line != rebuilt { *line = rebuilt; changed += 1; }
    }
    if changed > 0 {
        let r = buf.cursor.row.min(buf.lines.len().saturating_sub(1));
        buf.cursor = Cursor { row: r, col: buf.cursor.col.min(char_len(&buf.lines[r])) };
        buf.dirty = true;
        buf.version = buf.version.wrapping_add(1);
    }
    changed
}

pub(crate) fn format_buffer(buf: &mut TextBuffer, cfg: FormatConfig) -> String {
    let ext = buf.path.as_deref().and_then(Path::extension).and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    let name = buf.path.as_deref().and_then(Path::file_name).and_then(|n| n.to_str()).unwrap_or("file.ts").to_string();
    let input = format!("{}\n", buf.lines.join("\n"));

    let candidates: Vec<(&str, Vec<String>)> = if ext == "rs" {
        vec![("rustfmt", vec!["--edition".into(), "2021".into()])]
    } else if matches!(ext.as_str(), "js" | "mjs" | "cjs" | "jsx" | "ts" | "mts" | "cts" | "tsx" | "json" | "css" | "scss") {
        vec![("biome", vec!["format".into(), format!("--stdin-file-path={name}")]), ("prettier", vec!["--stdin-filepath".into(), name])]
    } else if matches!(ext.as_str(), "html" | "htm") {
        vec![("prettier", vec!["--stdin-filepath".into(), name])]
    } else {
        Vec::new()
    };

    for (bin, args) in candidates {
        if let Some(formatted) = run_stdin_formatter(bin, &args, &input) {
            let trimmed = formatted.strip_suffix("\r\n").or_else(|| formatted.strip_suffix('\n')).unwrap_or(&formatted);
            let new_lines: Vec<String> = if trimmed.is_empty() { vec![String::new()] } else {
                trimmed.split('\n').map(|l| l.strip_suffix('\r').unwrap_or(l).to_string()).collect()
            };
            if buf.lines != new_lines {
                buf.lines = new_lines;
                let r = buf.cursor.row.min(buf.lines.len() - 1);
                buf.cursor = Cursor { row: r, col: buf.cursor.col.min(char_len(&buf.lines[r])) };
                buf.dirty = true;
                buf.version = buf.version.wrapping_add(1);
            }
            return format!("Formateado con {bin}");
        }
    }
    let n = normalize_buffer(buf, cfg);
    format!("Convención aplicada ({}, {n} líneas ajustadas)", cfg.badge())
}

fn run_stdin_formatter(bin: &str, args: &[String], input: &str) -> Option<String> {
    let mut child = Command::new(bin).args(args).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().ok()?;
    if let Some(mut stdin) = child.stdin.take() { stdin.write_all(input.as_bytes()).ok()?; }
    let out = child.wait_with_output().ok()?;
    if out.status.success() { String::from_utf8(out.stdout).ok() } else { None }
}

pub(crate) fn lint_buffer(lines: &[String], cfg: FormatConfig, ext: &str, active_insert_row: Option<usize>) -> LintReport {
    let mut per_line: Vec<Option<LineIssue>> = vec![None; lines.len()];
    let step = cfg.indent_size.max(1);

    for (row, line) in lines.iter().enumerate() {
        if line.is_empty() { continue; }
        if cfg.trim_trailing_ws && Some(row) != active_insert_row && line.ends_with([' ', '\t']) {
            set_issue(&mut per_line[row], LintKind::Hint, "Espacios al final de línea (Ctrl+S limpia)");
        }
        let trimmed = line.trim_start_matches([' ', '\t']);
        if trimmed.is_empty() || trimmed.starts_with('*') { continue; }
        let ws = &line[..line.len() - trimmed.len()];
        if !cfg.use_tabs && ws.contains('\t') {
            set_issue(&mut per_line[row], LintKind::Warn, "Tabulador en archivo de espacios");
        } else if !cfg.use_tabs && step > 1 && (ws.len() % step != 0) {
            set_issue(&mut per_line[row], LintKind::Warn, &format!("Sangría no múltiplo de {step}"));
        } else if cfg.use_tabs && ws.starts_with(' ') {
            set_issue(&mut per_line[row], LintKind::Warn, "Espacios en archivo con tabs");
        }
    }

    if matches!(ext, "html" | "htm") {
        scan_html_tags(lines, &mut per_line);
    } else {
        scan_brackets(lines, ext == "rs", &mut per_line);
    }

    let (mut errors, mut warnings) = (0, 0);
    for issue in per_line.iter().flatten() {
        match issue.kind { LintKind::Error => errors += 1, LintKind::Warn => warnings += 1, LintKind::Hint => {} }
    }
    LintReport { per_line, errors, warnings }
}

fn scan_html_tags(lines: &[String], per_line: &mut [Option<LineIssue>]) {
    let mut in_comment = false;
    let mut raw_tag: Option<String> = None; // script o style
    let mut stack: Vec<(String, usize)> = Vec::new();

    for (row, line) in lines.iter().enumerate() {
        let mut s = line.as_str();
        while !s.is_empty() {
            if in_comment {
                if let Some(end) = s.find("-->") { in_comment = false; s = &s[end + 3..]; } else { break; }
                continue;
            }
            if let Some(ref rt) = raw_tag {
                let needle = format!("</{rt}");
                if let Some(pos) = s.to_ascii_lowercase().find(&needle) {
                    raw_tag = None;
                    s = &s[pos..];
                } else { break; }
            }
            let Some(lt) = s.find('<') else { break };
            s = &s[lt..];
            if s.starts_with("<!--") { in_comment = true; s = &s[4..]; continue; }
            let Some(gt) = s.find('>') else {
                set_issue(&mut per_line[row], LintKind::Error, "Etiqueta '<' sin cerrar '>'");
                break;
            };
            let body = s[1..gt].trim();
            s = &s[gt + 1..];
            if body.is_empty() || body.starts_with(['!', '?']) || body.ends_with('/') { continue; }
            let closing = body.starts_with('/');
            let name_part = if closing { body[1..].trim() } else { body };
            let tag: String = name_part.chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '-').collect::<String>().to_ascii_lowercase();
            if tag.is_empty() || (!closing && is_html_void_tag(&tag)) { continue; }
            if closing {
                match stack.pop() {
                    Some((open, _)) if open == tag => {}
                    Some((open, _)) => set_issue(&mut per_line[row], LintKind::Error, &format!("Cierre '</{tag}>' esperaba '</{open}>'")),
                    None => set_issue(&mut per_line[row], LintKind::Error, &format!("Cierre '</{tag}>' sin apertura")),
                }
            } else {
                if matches!(tag.as_str(), "script" | "style") { raw_tag = Some(tag.clone()); }
                stack.push((tag, row));
            }
        }
    }
    for (tag, row) in stack {
        set_issue(&mut per_line[row], LintKind::Error, &format!("Etiqueta '<{tag}>' sin cerrar"));
    }
}

fn scan_brackets(lines: &[String], is_rust: bool, per_line: &mut [Option<LineIssue>]) {
    #[derive(Clone, Copy, PartialEq)]
    enum State { Code, BlockComment, Template }
    let mut state = State::Code;
    let mut stack: Vec<(char, usize)> = Vec::new();

    for (row, line) in lines.iter().enumerate() {
        let chars: Vec<char> = line.chars().collect();
        let mut i = 0;
        while i < chars.len() {
            let (c, next) = (chars[i], chars.get(i + 1).copied());
            match state {
                State::BlockComment => { if c == '*' && next == Some('/') { state = State::Code; i += 2; continue; } i += 1; }
                State::Template => { if c == '\\' { i += 2; continue; } else if c == '`' { state = State::Code; } i += 1; }
                State::Code => {
                    if c == '/' && next == Some('/') { break; }
                    if c == '/' && next == Some('*') { state = State::BlockComment; i += 2; continue; }
                    if c == '"' {
                        i += 1;
                        while i < chars.len() {
                            if chars[i] == '\\' { i += 2; continue; }
                            if chars[i] == '"' { i += 1; break; }
                            i += 1;
                        }
                        continue;
                    }
                    if c == '\'' {
                        if is_rust {
                            if chars.get(i + 2) == Some(&'\'') && next != Some('\\') { i += 3; continue; }
                            if next == Some('\\') {
                                if let Some(end) = chars[i + 2..].iter().position(|&x| x == '\'') {
                                    if end <= 10 { i += end + 3; continue; }
                                }
                            }
                            i += 1;
                            continue;
                        }
                        i += 1;
                        while i < chars.len() {
                            if chars[i] == '\\' { i += 2; continue; }
                            if chars[i] == '\'' { i += 1; break; }
                            i += 1;
                        }
                        continue;
                    }
                    if c == '`' && !is_rust { state = State::Template; i += 1; continue; }
                    if matches!(c, '{' | '(' | '[') {
                        stack.push((c, row));
                    } else if matches!(c, '}' | ')' | ']') {
                        let exp = match c { '}' => '{', ')' => '(', _ => '[' };
                        if !matches!(stack.pop(), Some((open, _)) if open == exp) {
                            set_issue(&mut per_line[row], LintKind::Error, &format!("Cierre '{c}' sin apertura correspondiente"));
                        }
                    }
                    i += 1;
                }
            }
        }
    }
    for (open, row) in stack { set_issue(&mut per_line[row], LintKind::Error, &format!("'{open}' sin cerrar")); }
}

fn set_issue(slot: &mut Option<LineIssue>, kind: LintKind, msg: &str) {
    if slot.as_ref().map(|cur| cur.kind < kind).unwrap_or(true) {
        *slot = Some(LineIssue { kind, message: msg.to_string() });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conventions_smart_newline_and_micro_linter_work() {
        let root = std::env::temp_dir();
        let html_cfg = FormatConfig::resolve(&root, Some(Path::new("index.html")));
        assert_eq!((html_cfg.use_tabs, html_cfg.indent_size), (false, 2));

        let mut hbuf = TextBuffer::empty(Some("index.html".into()));
        "<div></div>".chars().for_each(|c| hbuf.insert_char(c));
        hbuf.move_cursor(0, -6); // entre <div> y </div>
        insert_smart_newline(&mut hbuf, html_cfg);
        assert_eq!(hbuf.lines, vec!["<div>", "  ", "</div>"]);

        let bad_html = vec!["<div><img src=\"a.png\"><p>It's ok</div>".into()];
        let hrep = lint_buffer(&bad_html, html_cfg, "html", None);
        assert_eq!(hrep.errors, 1);

        let bad_rs = vec!["\tconst x = 1;  ".into(), "fn f<'a>(s: &'a str) {".into()];
        let rrep = lint_buffer(&bad_rs, html_cfg, "rs", None);
        assert_eq!((rrep.errors, rrep.warnings), (1, 1));
    }
}

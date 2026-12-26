use std::path::Path;

use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, List, ListItem, Paragraph};
use ratatui::Frame;

use crate::app::{App, Mode};
use crate::buffer::char_len;
use crate::format::LintKind;
use crate::highlight::{Highlighter, StyledToken};

const BG_MAIN: Color = Color::Rgb(26, 27, 38);       // #1a1b26
const BG_CUR_LINE: Color = Color::Rgb(41, 46, 66);   // #292e42
const BG_BAR: Color = Color::Rgb(22, 22, 30);        // #16161e
const BG_POPUP: Color = Color::Rgb(22, 22, 30);      // #16161e
const FG_DARK: Color = Color::Rgb(21, 22, 30);       // #15161e
const FG_TEXT: Color = Color::Rgb(192, 202, 245);    // #c0caf5
const FG_GUTTER: Color = Color::Rgb(59, 66, 97);     // #3b4261
const FG_DIM: Color = Color::Rgb(86, 95, 137);       // #565f89
const TN_BLUE: Color = Color::Rgb(122, 162, 247);    // #7aa2f7
const TN_CYAN: Color = Color::Rgb(125, 207, 255);    // #7dcfff
const TN_GREEN: Color = Color::Rgb(158, 206, 106);   // #9ece6a
const TN_PURPLE: Color = Color::Rgb(187, 154, 247);  // #bb9af7
const TN_YELLOW: Color = Color::Rgb(224, 175, 104);  // #e0af68
const TN_RED: Color = Color::Rgb(247, 118, 142);     // #f7768e
const TN_MATCH_BG: Color = Color::Rgb(61, 89, 161);  // #3d59a1

fn sty(fg: Color, bg: Color) -> Style { Style::default().fg(fg).bg(bg) }
fn bold_sty(fg: Color, bg: Color) -> Style { Style::default().fg(fg).bg(bg).add_modifier(Modifier::BOLD) }

fn nerd_icon(path_str: &str) -> &'static str {
    match Path::new(path_str).extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase().as_str() {
        "rs" => "\u{e7a8}", "ts" | "mts" | "cts" => "\u{e628}", "js" | "mjs" | "cjs" => "\u{e781}",
        "tsx" | "jsx" => "\u{e7ba}", "json" => "\u{e60b}", "md" => "\u{e73e}",
        "toml" | "yaml" | "yml" => "\u{e615}", "html" | "htm" => "\u{e736}",
        "css" => "\u{e749}", "scss" => "\u{e758}", "py" => "\u{e73c}", _ => "\u{f15c}",
    }
}

pub fn draw(frame: &mut ratatui::Frame, app: &mut App, highlighter: &mut Highlighter) {
    let area = frame.area();
    if area.width == 0 || area.height == 0 { return; }

    let (main_area, bar_area) = if area.height == 1 {
        (Rect::new(area.x, area.y, area.width, 0), area)
    } else {
        let chunks = Layout::default()
            .direction(Direction::Vertical)
            .constraints([Constraint::Min(1), Constraint::Length(1)])
            .split(area);
        (chunks[0], chunks[1])
    };

    let (editor_area, term_area) = if app.term.visible && main_area.height >= 7 {
        let split = Layout::default()
            .direction(Direction::Vertical)
            .constraints([Constraint::Percentage(62), Constraint::Percentage(38)])
            .split(main_area);
        (split[0], Some(split[1]))
    } else if app.term.visible && main_area.height >= 3 {
        (Rect::new(main_area.x, main_area.y, main_area.width, 0), Some(main_area))
    } else {
        (main_area, None)
    };

    let viewport_h = editor_area.height as usize;
    app.ensure_cursor_visible(viewport_h);
    app.ensure_lint_fresh();

    let digits = (app.buffer.line_count().max(1).ilog10() as usize + 1).max(2);
    let gutter_w = if (editor_area.width as usize) > digits + 6 { digits + 3 } else { 0 };
    let code_w = (editor_area.width as usize).saturating_sub(gutter_w);

    let cur_row = app.buffer.cursor.row.min(app.buffer.lines.len().saturating_sub(1));
    let cur_vcol = app.buffer.lines.get(cur_row)
        .map(|l| visual_col_for_char_idx(l, app.buffer.cursor.col))
        .unwrap_or(0);

    if code_w > 0 {
        if cur_vcol < app.scroll_col { app.scroll_col = cur_vcol; }
        else if cur_vcol >= app.scroll_col + code_w { app.scroll_col = cur_vcol + 1 - code_w; }
    } else {
        app.scroll_col = 0;
    }

    if viewport_h > 0 {
        draw_editor(frame, app, highlighter, editor_area, digits, gutter_w, code_w);
    }
    let term_cursor = term_area.and_then(|ta| crate::term::draw_panel(frame, &app.term, &app.root, ta));
    let bar_cx = draw_bottom_bar(frame, app, bar_area);

    if app.mode == Mode::Picker { draw_picker_overlay(frame, app, area); return; }
    if app.show_help { draw_help_overlay(frame, area); return; }

    if let Some((tx, ty)) = term_cursor {
        frame.set_cursor_position((tx, ty));
    } else if let Some(cx) = bar_cx {
        frame.set_cursor_position((cx.min(bar_area.right().saturating_sub(1)), bar_area.y));
    } else if viewport_h > 0 && code_w > 0 {
        let rel_y = cur_row.saturating_sub(app.scroll_row) as u16;
        let rel_x = gutter_w.saturating_add(cur_vcol.saturating_sub(app.scroll_col)) as u16;
        let cx = (editor_area.x + rel_x).min(editor_area.right().saturating_sub(1));
        let cy = (editor_area.y + rel_y).min(editor_area.bottom().saturating_sub(1));
        if app.mode == Mode::Insert {
            draw_completion_popup(frame, app, editor_area, gutter_w, cx, cy);
        }
        frame.set_cursor_position((cx, cy));
    }
}

fn draw_editor(frame: &mut Frame, app: &App, hl: &mut Highlighter, area: Rect, digits: usize, gutter_w: usize, code_w: usize) {
    let highlighted = hl.highlight_lines(app.buffer.path.as_deref(), app.buffer.version, &app.buffer.lines);
    let q_len = app.search.as_ref().map(|s| char_len(&s.query)).unwrap_or(0);
    let mut lines = Vec::with_capacity(area.height as usize);

    for vy in 0..(area.height as usize) {
        let row_idx = app.scroll_row + vy;
        if row_idx >= app.buffer.lines.len() {
            lines.push(Line::from(Span::styled("~", sty(FG_GUTTER, BG_MAIN))));
            continue;
        }
        let is_cur = row_idx == app.buffer.cursor.row;
        let line_bg = if is_cur && app.mode == Mode::Normal { BG_CUR_LINE } else { BG_MAIN };
        let mut spans = Vec::new();
        if gutter_w > 0 {
            let ns = if is_cur { bold_sty(TN_YELLOW, line_bg) } else { sty(FG_GUTTER, BG_MAIN) };
            spans.push(Span::styled(format!("{:>w$}", row_idx + 1, w = digits), ns));
            let (mark, mstyle) = match app.lint.per_line.get(row_idx).and_then(Option::as_ref) {
                Some(i) if i.kind == LintKind::Error => (" ✖ ", bold_sty(TN_RED, line_bg)),
                Some(i) if i.kind == LintKind::Warn => (" ▲ ", bold_sty(TN_YELLOW, line_bg)),
                Some(_) => (" · ", sty(TN_CYAN, line_bg)),
                None => (" │ ", sty(FG_GUTTER, line_bg)),
            };
            spans.push(Span::styled(mark, mstyle));
        }
        let tokens = highlighted.get(row_idx).map(Vec::as_slice).unwrap_or(&[]);
        build_code_spans(&mut spans, &app.buffer.lines[row_idx], tokens, app, row_idx, q_len, code_w, line_bg);
        lines.push(Line::styled("", Style::default().bg(line_bg)).spans(spans));
    }

    frame.render_widget(Paragraph::new(lines).style(sty(FG_TEXT, BG_MAIN)), area);
}

#[allow(clippy::too_many_arguments)]
fn build_code_spans(spans: &mut Vec<Span<'static>>, raw_line: &str, tokens: &[StyledToken], app: &App, row_idx: usize, q_len: usize, code_w: usize, line_bg: Color) {
    if code_w == 0 || raw_line.is_empty() { return; }
    let mut fg_chars = Vec::with_capacity(raw_line.len());
    for tok in tokens { tok.text.chars().for_each(|_| fg_chars.push(tok.fg)); }

    let (start_v, end_v) = (app.scroll_col, app.scroll_col + code_w);
    let (mut cur_v, mut run_text, mut run_style) = (0usize, String::new(), None);

    for (c_idx, ch) in raw_line.chars().enumerate() {
        let fg = fg_chars.get(c_idx).copied().flatten().map(|(r, g, b)| Color::Rgb(r, g, b)).unwrap_or(FG_TEXT);
        let style = match search_hit_kind(app, row_idx, c_idx, q_len) {
            Some(true) => bold_sty(FG_DARK, TN_YELLOW),
            Some(false) => sty(FG_TEXT, TN_MATCH_BG),
            None => sty(fg, line_bg),
        };
        if ch == '\t' {
            for _ in 0..4 {
                if cur_v >= start_v && cur_v < end_v { push_run(spans, &mut run_text, &mut run_style, ' ', style); }
                cur_v += 1;
            }
        } else {
            let w = char_display_width(ch);
            if cur_v + w > start_v && cur_v < end_v { push_run(spans, &mut run_text, &mut run_style, ch, style); }
            cur_v += w;
        }
        if cur_v >= end_v { break; }
    }
    if !run_text.is_empty() {
        spans.push(Span::styled(run_text, run_style.unwrap_or_default()));
    }
}

fn push_run(spans: &mut Vec<Span<'static>>, run_text: &mut String, run_style: &mut Option<Style>, ch: char, style: Style) {
    if run_style.is_some() && *run_style != Some(style) && !run_text.is_empty() {
        spans.push(Span::styled(std::mem::take(run_text), run_style.unwrap_or_default()));
    }
    *run_style = Some(style);
    run_text.push(ch);
}

fn search_hit_kind(app: &App, row: usize, col: usize, q_len: usize) -> Option<bool> {
    if q_len == 0 { return None; }
    let s = app.search.as_ref()?;
    s.matches.iter().enumerate()
        .find(|(_, m)| m.row == row && col >= m.col && col < m.col + q_len)
        .map(|(i, _)| i == s.current)
}

fn draw_completion_popup(frame: &mut Frame, app: &App, area: Rect, gutter_w: usize, cx: u16, cy: u16) {
    let Some(menu) = &app.completion else { return };
    if menu.items.is_empty() || area.height < 3 || area.width < 14 { return; }

    let max_w = menu.items.iter().map(|i| char_len(&i.text)).max().unwrap_or(8);
    let w = ((max_w + 9) as u16).min(area.width.saturating_sub(2)).max(12);
    let h = (menu.items.len() as u16).min(area.height.saturating_sub(1)).max(1);

    let start_vcol = app.buffer.lines.get(app.buffer.cursor.row)
        .map(|l| visual_col_for_char_idx(l, menu.prefix_start_col))
        .unwrap_or(0);
    let anchor_x = area.x.saturating_add(gutter_w.saturating_add(start_vcol.saturating_sub(app.scroll_col)) as u16);
    let x = anchor_x.min(area.right().saturating_sub(w)).min(cx);
    let y = if cy + 1 + h <= area.bottom() { cy + 1 } else { cy.saturating_sub(h) };
    let rect = Rect::new(x, y, w, h);

    frame.render_widget(Clear, rect);
    let label_w = (w as usize).saturating_sub(7);
    let items: Vec<ListItem> = menu.items.iter().take(h as usize).enumerate().map(|(idx, item)| {
        let tag = if item.from_buffer { "buf" } else { "kw " };
        let txt: String = item.text.chars().take(label_w).collect();
        let line = format!(" {:<lw$} {tag} ", txt, lw = label_w);
        if idx == menu.selected {
            ListItem::new(Span::styled(line, bold_sty(FG_DARK, TN_BLUE)))
        } else {
            ListItem::new(Span::styled(line, sty(FG_TEXT, BG_POPUP)))
        }
    }).collect();
    frame.render_widget(List::new(items).style(sty(FG_TEXT, BG_POPUP)), rect);
}

fn draw_bottom_bar(frame: &mut Frame, app: &App, area: Rect) -> Option<u16> {
    if let Some(name) = &app.save_as {
        let (prefix, prompt) = (" GUARDAR COMO ", format!(" {name}"));
        let line = Line::from(vec![
            Span::styled(prefix, bold_sty(FG_DARK, TN_GREEN)),
            Span::styled(prompt.clone(), sty(FG_TEXT, BG_BAR)),
            Span::styled("  (Enter confirmar • Esc cancelar)", sty(FG_DIM, BG_BAR)),
        ]);
        frame.render_widget(Paragraph::new(line).style(Style::default().bg(BG_BAR)), area);
        return Some(area.x + Span::raw(prefix).width() as u16 + Span::raw(prompt).width() as u16);
    }

    if app.mode == Mode::Search {
        let q = app.search.as_ref().map(|s| s.query.as_str()).unwrap_or("");
        let count = app.search.as_ref().map(|s| {
            if s.matches.is_empty() { " [0/0]".into() } else { format!(" [{}/{}]", s.current + 1, s.matches.len()) }
        }).unwrap_or_default();
        let (prefix, prompt) = (" BUSCAR ", format!(" /{q}"));
        let line = Line::from(vec![
            Span::styled(prefix, bold_sty(FG_DARK, TN_YELLOW)),
            Span::styled(prompt.clone(), sty(FG_TEXT, BG_BAR)),
            Span::styled(count, sty(TN_YELLOW, BG_BAR)),
            Span::styled("  (Enter fijar • Esc cancelar)", sty(FG_DIM, BG_BAR)),
        ]);
        frame.render_widget(Paragraph::new(line).style(Style::default().bg(BG_BAR)), area);
        return Some(area.x + Span::raw(prefix).width() as u16 + Span::raw(prompt).width() as u16);
    }

    let (badge, bg) = match app.mode {
        Mode::Normal => (" NORMAL ", TN_BLUE),
        Mode::Insert => (" INSERT ", TN_GREEN),
        Mode::Picker => (" ARCHIVOS ", TN_PURPLE),
        Mode::Search => (" BUSCAR ", TN_YELLOW),
    };
    let file = app.buffer.path.as_deref()
        .map(|p| p.strip_prefix(&app.root).unwrap_or(p).to_string_lossy().replace('\\', "/"))
        .unwrap_or_else(|| "[sin nombre]".into());
    let icon = nerd_icon(&file);
    let dirty = if app.buffer.dirty { " [+]" } else { "" };
    let (lint_txt, lint_col) = if app.lint.errors > 0 {
        (format!(" ✖ {} ▲ {}", app.lint.errors, app.lint.warnings), TN_RED)
    } else if app.lint.warnings > 0 {
        (format!(" ▲ {}", app.lint.warnings), TN_YELLOW)
    } else {
        (" ✓".to_string(), TN_GREEN)
    };
    let msg = app.lint.per_line.get(app.buffer.cursor.row).and_then(Option::as_ref)
        .filter(|i| i.kind >= LintKind::Warn)
        .map(|i| i.message.as_str())
        .unwrap_or(&app.status);
    let pos = format!(" │ Ln {}, Col {} │ {msg}", app.buffer.cursor.row + 1, app.buffer.cursor.col + 1);

    let term_bg = if app.term.is_running() && !app.term.visible { " │ ● term (Ctrl+T)" } else { "" };
    let line = Line::from(vec![
        Span::styled(badge, bold_sty(FG_DARK, bg)),
        Span::styled(format!(" {icon} {file}"), bold_sty(FG_TEXT, BG_BAR)),
        Span::styled(dirty, bold_sty(TN_YELLOW, BG_BAR)),
        Span::styled(format!(" │ {}", app.fmt_cfg.badge()), sty(TN_CYAN, BG_BAR)),
        Span::styled(lint_txt, bold_sty(lint_col, BG_BAR)),
        Span::styled(term_bg, bold_sty(TN_YELLOW, BG_BAR)),
        Span::styled(pos, sty(FG_DIM, BG_BAR)),
    ]);
    frame.render_widget(Paragraph::new(line).style(Style::default().bg(BG_BAR)), area);
    None
}

fn draw_picker_overlay(frame: &mut Frame, app: &App, area: Rect) {
    let Some(picker) = &app.picker else { return };
    if area.width < 12 || area.height < 5 { return; }
    let popup = centered_rect(area, 72, 70);
    frame.render_widget(Clear, popup);
    let block = Block::default()
        .title(" \u{f002} Archivos (Ctrl+P) — ↑/↓ elegir • Enter abrir • Esc cerrar ")
        .borders(Borders::ALL)
        .border_style(Style::default().fg(TN_PURPLE))
        .style(sty(FG_TEXT, BG_POPUP));
    let inner = block.inner(popup);
    frame.render_widget(block, popup);
    if inner.height < 2 || inner.width < 4 { return; }
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(1), Constraint::Min(1)])
        .split(inner);

    let prompt = format!(" > {}", picker.query);
    frame.render_widget(Paragraph::new(Span::styled(prompt.clone(), bold_sty(TN_CYAN, BG_POPUP))), chunks[0]);

    let list_h = chunks[1].height as usize;
    let start = if picker.selected >= list_h && list_h > 0 { picker.selected + 1 - list_h } else { 0 };
    let items: Vec<ListItem> = if picker.matches.is_empty() {
        vec![ListItem::new(Span::styled("   (sin coincidencias)", sty(FG_DIM, BG_POPUP)))]
    } else {
        picker.matches.iter().enumerate().skip(start).take(list_h).map(|(i, p)| {
            let ic = nerd_icon(p);
            if i == picker.selected {
                ListItem::new(Span::styled(format!(" ▸ {ic} {p}"), bold_sty(FG_DARK, TN_PURPLE)))
            } else {
                ListItem::new(Span::styled(format!("   {ic} {p}"), sty(FG_TEXT, BG_POPUP)))
            }
        }).collect()
    };
    frame.render_widget(List::new(items), chunks[1]);
    let cx = (chunks[0].x + Span::raw(prompt).width() as u16).min(chunks[0].right().saturating_sub(1));
    frame.set_cursor_position((cx, chunks[0].y));
}

fn draw_help_overlay(frame: &mut Frame, area: Rect) {
    if area.width < 20 || area.height < 8 { return; }
    let popup = centered_rect(area, 76, 80);
    frame.render_widget(Clear, popup);
    let lines = vec![
        Line::from(Span::styled(" Pasar de revisar a escribir", bold_sty(TN_GREEN, BG_POPUP))),
        Line::from("  i / a / I / A  Escribir en cursor / después / inicio / final"),
        Line::from("  o / O          Abrir línea abajo / arriba con sangría automática"),
        Line::from("  Tab / S-Tab    Aceptar autocompletado o sangría / Des-indentar"),
        Line::from("  Ctrl+Espacio   Abrir / rotar sugerencias de autocompletado"),
        Line::from(""),
        Line::from(Span::styled(" Formato, convención y guardado", bold_sty(TN_YELLOW, BG_POPUP))),
        Line::from("  Ctrl+S         Guardar al instante limpiando sangría y espacios"),
        Line::from("  Alt+F          Formatear archivo (rustfmt / biome / prettier / interno)"),
        Line::from("  Ctrl+T / !     Abrir / ocultar terminal integrada (comandos y servidores)"),
        Line::from("  q              Salir (confirma con q / y / ! si hay cambios)"),
        Line::from(""),
        Line::from(Span::styled(" Navegación, edición rápida y búsqueda", bold_sty(TN_CYAN, BG_POPUP))),
        Line::from("  h j k l / ←↓↑→  Mover   │  w / b       Saltar palabra"),
        Line::from("  0 / $ / Home/End Línea  │  g / G       Inicio / Fin archivo"),
        Line::from("  x / dd     Borrar char / línea  │  u / Ctrl+R  Undo / Redo"),
        Line::from("  Ctrl+P     Buscar archivos      │  / n N       Buscar texto"),
    ];
    let help = Paragraph::new(lines).block(
        Block::default()
            .title(" kuro (Tokyo Night) — Ayuda rápida (? o Esc para cerrar) ")
            .borders(Borders::ALL)
            .border_style(Style::default().fg(TN_BLUE))
            .style(sty(FG_TEXT, BG_POPUP)),
    );
    frame.render_widget(help, popup);
}

fn centered_rect(area: Rect, pct_w: u16, pct_h: u16) -> Rect {
    let w = (area.width.saturating_mul(pct_w) / 100).max(16).min(area.width);
    let h = (area.height.saturating_mul(pct_h) / 100).max(6).min(area.height);
    Rect::new(area.x + (area.width - w) / 2, area.y + (area.height - h) / 2, w, h)
}

fn visual_col_for_char_idx(line: &str, char_idx: usize) -> usize {
    line.chars().take(char_idx).map(char_display_width).sum()
}

fn char_display_width(ch: char) -> usize {
    if ch == '\t' { 4 } else if ch.is_ascii() { usize::from(!ch.is_ascii_control()) } else {
        let mut buf = [0u8; 4];
        Span::raw(ch.encode_utf8(&mut buf) as &str).width()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;

    #[test]
    fn live_resize_tabs_emojis_and_350_lines_never_panic() {
        let mut app = App::new(std::env::temp_dir(), None).unwrap();
        app.buffer.lines = (0..360).map(|i| format!("\tfn línea_{i}() {{ let s = \"🚀 ñ\"; }}")).collect();
        app.buffer.cursor = crate::buffer::Cursor { row: 345, col: 12 };
        let mut hl = Highlighter::new();
        for (w, h) in [(80, 24), (12, 3), (1, 1), (0, 0), (120, 40)] {
            let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
            term.draw(|f| draw(f, &mut app, &mut hl)).unwrap();
        }
        assert_eq!(visual_col_for_char_idx("\t🚀a", 3), 7);
    }
}

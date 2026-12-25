use std::path::PathBuf;
use anyhow::Result;
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};

use crate::buffer::{BufferSnapshot, Cursor, TextBuffer};
use crate::complete::{self, CompletionMenu};
use crate::format::{self, FormatConfig, LintReport};
use crate::fs_index::{rel_display, FileIndex};
use crate::highlight::Highlighter;
use crate::term::TermPanel;

const MAX_HISTORY: usize = 200;
const PICKER_LIMIT: usize = 50;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode { Normal, Insert, Picker, Search }
#[derive(Debug, Clone)]
pub struct PickerState { pub query: String, pub matches: Vec<String>, pub selected: usize }
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SearchMatch { pub row: usize, pub col: usize }
#[derive(Debug, Clone)]
pub struct SearchState { pub query: String, pub matches: Vec<SearchMatch>, pub current: usize }

#[derive(Default)]
struct Flags { pending_quit: bool, pending_open: Option<String>, pending_d: bool, rescan_needed: bool, lint_cache: Option<(u64, Option<usize>)> }

pub struct App {
    pub mode: Mode, pub buffer: TextBuffer, pub scroll_row: usize,
    pub picker: Option<PickerState>, pub search: Option<SearchState>,
    pub undo_stack: Vec<BufferSnapshot>, pub redo_stack: Vec<BufferSnapshot>,
    pub status: String, pub should_quit: bool,
    pub(crate) root: PathBuf, pub(crate) scroll_col: usize, pub(crate) show_help: bool,
    pub(crate) save_as: Option<String>, pub(crate) fmt_cfg: FormatConfig,
    pub(crate) lint: LintReport, pub(crate) completion: Option<CompletionMenu>,
    pub(crate) term: TermPanel, needs_snapshot: bool, flags: Flags,
}

impl App {
    pub fn new(root: PathBuf, initial_file: Option<PathBuf>) -> Result<Self> {
        let (buffer, status) = match initial_file {
            Some(p) => {
                let res = if p.is_absolute() || p.exists() { p } else { root.join(&p) };
                let lbl = rel_display(&root, &res);
                if res.exists() { (TextBuffer::from_file(&res)?, format!("{lbl} — i escribir • Ctrl+S guardar • Ctrl+T terminal")) }
                else { (TextBuffer::empty(Some(res)), format!("[Nuevo] {lbl} — i escribir • Ctrl+S guardar • Ctrl+T terminal")) }
            }
            None => (TextBuffer::empty(None), "Listo — i escribir • Ctrl+P archivos • Ctrl+T terminal • ? ayuda".into()),
        };
        let fmt_cfg = FormatConfig::resolve(&root, buffer.path.as_deref());
        let term = TermPanel::new(root.clone());
        Ok(Self {
            mode: Mode::Normal, buffer, scroll_row: 0, picker: None, search: None,
            undo_stack: Vec::new(), redo_stack: Vec::new(), status, should_quit: false, root, scroll_col: 0,
            show_help: false, save_as: None, fmt_cfg, lint: LintReport::default(), completion: None, term, needs_snapshot: true, flags: Flags::default(),
        })
    }

    pub fn handle_key(&mut self, key: KeyEvent, index: &FileIndex, hl: &mut Highlighter) -> Result<()> {
        if key.kind != KeyEventKind::Press { return Ok(()); }
        if self.term.visible { self.term.handle_key(key); return Ok(()); }
        if self.save_as.is_some() { return self.on_save_as(key, hl); }
        match self.mode {
            Mode::Normal => self.on_normal(key, index, hl),
            Mode::Insert => self.on_insert(key, index, hl),
            Mode::Picker => self.on_picker(key, index, hl),
            Mode::Search => self.on_search(key),
        }
    }

    pub fn ensure_cursor_visible(&mut self, viewport_height: usize) {
        if viewport_height == 0 { return; }
        let row = self.buffer.cursor.row;
        if row < self.scroll_row { self.scroll_row = row; }
        else if row >= self.scroll_row + viewport_height { self.scroll_row = row + 1 - viewport_height; }
    }

    pub fn undo(&mut self) { self.step_history(true); }
    pub fn redo(&mut self) { self.step_history(false); }
    pub fn find_next(&mut self) { self.jump_search(Some(true)); }
    pub fn find_prev(&mut self) { self.jump_search(Some(false)); }
    pub(crate) fn is_typing_mode(&self) -> bool { self.term.visible || self.save_as.is_some() || matches!(self.mode, Mode::Insert | Mode::Picker | Mode::Search) }
    pub(crate) fn take_rescan_needed(&mut self) -> bool { std::mem::take(&mut self.flags.rescan_needed) || std::mem::take(&mut self.term.rescan_needed) }
    fn file_ext(&self) -> String { self.buffer.path.as_deref().and_then(|p| p.extension()).and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase() }
    fn refresh_format_config(&mut self) { self.fmt_cfg = FormatConfig::resolve(&self.root, self.buffer.path.as_deref()); self.flags.lint_cache = None; }

    pub(crate) fn ensure_lint_fresh(&mut self) {
        let key = (self.buffer.version, (self.mode == Mode::Insert).then_some(self.buffer.cursor.row));
        if self.flags.lint_cache != Some(key) {
            let ext = self.file_ext();
            self.lint = format::lint_buffer(&self.buffer.lines, self.fmt_cfg, &ext, key.1);
            self.flags.lint_cache = Some(key);
        }
    }

    fn step_history(&mut self, is_undo: bool) {
        self.completion = None;
        let cur = self.buffer.snapshot();
        let (snap, rem, label) = if is_undo {
            let Some(s) = self.undo_stack.pop() else { self.status = "Nada que deshacer".into(); return; };
            push_capped(&mut self.redo_stack, cur); (s, self.undo_stack.len(), "Deshacer")
        } else {
            let Some(s) = self.redo_stack.pop() else { self.status = "Nada que rehacer".into(); return; };
            push_capped(&mut self.undo_stack, cur); (s, self.redo_stack.len(), "Rehacer")
        };
        self.buffer.restore(snap);
        self.needs_snapshot = true;
        self.status = format!("{label} ({rem} restantes)");
    }

    fn apply_nav_key(&mut self, code: KeyCode) -> Option<bool> {
        match code {
            KeyCode::Left => { self.buffer.move_cursor(0, -1); Some(false) }
            KeyCode::Right => { self.buffer.move_cursor(0, 1); Some(false) }
            KeyCode::Up => { self.buffer.move_cursor(-1, 0); Some(true) }
            KeyCode::Down => { self.buffer.move_cursor(1, 0); Some(true) }
            KeyCode::PageUp => { self.buffer.move_cursor(-20, 0); Some(true) }
            KeyCode::PageDown => { self.buffer.move_cursor(20, 0); Some(true) }
            KeyCode::Home => { self.buffer.cursor.col = 0; Some(false) }
            KeyCode::End => { self.buffer.cursor.col = self.buffer.current_line_len(); Some(false) }
            _ => None,
        }
    }

    fn on_normal(&mut self, key: KeyEvent, index: &FileIndex, hl: &mut Highlighter) -> Result<()> {
        let ctrl = is_pure_ctrl(key.modifiers);
        if self.show_help {
            if matches!(key.code, KeyCode::Esc | KeyCode::Char('?' | 'q')) { self.show_help = false; }
            return Ok(());
        }
        if self.flags.pending_quit {
            match key.code {
                KeyCode::Char('q' | 'Q' | 'y' | 'Y' | '!') => { self.should_quit = true; return Ok(()); }
                KeyCode::Esc => { self.flags.pending_quit = false; self.status = "Salida cancelada".into(); return Ok(()); }
                _ => self.flags.pending_quit = false,
            }
        }
        if std::mem::take(&mut self.flags.pending_d) && !ctrl && key.code == KeyCode::Char('d') {
            self.force_checkpoint(); self.buffer.delete_line();
            self.status = "Línea borrada (u para deshacer)".into(); return Ok(());
        }
        if is_pure_alt(key.modifiers) && matches!(key.code, KeyCode::Char('f' | 'F')) {
            self.force_checkpoint(); self.status = format::format_buffer(&mut self.buffer, self.fmt_cfg); return Ok(());
        }
        if ctrl {
            match key.code {
                KeyCode::Char('s' | 'S') => self.trigger_save(hl),
                KeyCode::Char('p' | 'P') => self.open_picker(index),
                KeyCode::Char('t' | 'T') => self.term.toggle(),
                KeyCode::Char('r' | 'R') => self.redo(),
                KeyCode::Char('u' | 'U') => self.buffer.move_cursor(-15, 0),
                KeyCode::Char('d' | 'D') => self.buffer.move_cursor(15, 0),
                KeyCode::Char('q' | 'Q') => self.request_quit(),
                _ => {}
            }
            return Ok(());
        }
        if self.apply_nav_key(key.code).is_some() { return Ok(()); }
        match key.code {
            KeyCode::BackTab => { self.force_checkpoint(); format::outdent_line(&mut self.buffer, self.fmt_cfg); }
            KeyCode::Char('!') => self.term.toggle(),
            KeyCode::Char('h') => self.buffer.move_cursor(0, -1),
            KeyCode::Char('j') => self.buffer.move_cursor(1, 0),
            KeyCode::Char('k') => self.buffer.move_cursor(-1, 0),
            KeyCode::Char('l') => self.buffer.move_cursor(0, 1),
            KeyCode::Char('w') => self.buffer.move_word_forward(),
            KeyCode::Char('b') => self.buffer.move_word_backward(),
            KeyCode::Char('0') => self.buffer.cursor.col = 0,
            KeyCode::Char('^') => self.buffer.cursor.col = self.buffer.first_non_ws_col(),
            KeyCode::Char('$') => self.buffer.cursor.col = self.buffer.current_line_len(),
            KeyCode::Char('g') => self.buffer.cursor = Cursor { row: 0, col: 0 },
            KeyCode::Char('G') => {
                self.buffer.cursor.row = self.buffer.line_count() - 1;
                self.buffer.cursor.col = self.buffer.cursor.col.min(self.buffer.current_line_len());
            }
            KeyCode::Char('i') => self.enter_insert(),
            KeyCode::Char('a') => { self.buffer.move_cursor(0, 1); self.enter_insert(); }
            KeyCode::Char('I') => { self.buffer.cursor.col = self.buffer.first_non_ws_col(); self.enter_insert(); }
            KeyCode::Char('A') => { self.buffer.cursor.col = self.buffer.current_line_len(); self.enter_insert(); }
            KeyCode::Char('o') => self.open_new_line(true),
            KeyCode::Char('O') => self.open_new_line(false),
            KeyCode::Char('x') | KeyCode::Delete => { self.force_checkpoint(); self.buffer.delete_forward(); }
            KeyCode::Char('d') => self.flags.pending_d = true,
            KeyCode::Char('u') => self.undo(),
            KeyCode::Char('/') => { self.mode = Mode::Search; self.search = Some(SearchState { query: String::new(), matches: Vec::new(), current: 0 }); }
            KeyCode::Char('n') => self.find_next(),
            KeyCode::Char('N') => self.find_prev(),
            KeyCode::Char('?') => self.show_help = !self.show_help,
            KeyCode::Char('q') => self.request_quit(),
            _ => {}
        }
        Ok(())
    }

    fn on_insert(&mut self, key: KeyEvent, index: &FileIndex, hl: &mut Highlighter) -> Result<()> {
        if is_pure_alt(key.modifiers) && matches!(key.code, KeyCode::Char('f' | 'F')) {
            self.force_checkpoint(); self.completion = None;
            self.status = format::format_buffer(&mut self.buffer, self.fmt_cfg); return Ok(());
        }
        if is_pure_ctrl(key.modifiers) {
            match key.code {
                KeyCode::Char('s' | 'S') => { self.completion = None; self.trigger_save(hl); }
                KeyCode::Char('p' | 'P') => { self.completion = None; self.open_picker(index); }
                KeyCode::Char('t' | 'T') => { self.completion = None; self.term.toggle(); }
                KeyCode::Char(' ' | 'n' | 'N') => {
                    if let Some(m) = &mut self.completion { m.selected = (m.selected + 1) % m.items.len(); }
                    else { self.completion = complete::compute_completions(&self.buffer, true); }
                }
                _ => {}
            }
            return Ok(());
        }
        if self.completion.is_some() && matches!(key.code, KeyCode::Tab | KeyCode::Down | KeyCode::Up) {
            if key.code == KeyCode::Tab {
                if let Some(chosen) = self.completion.take() { self.checkpoint(); complete::accept_completion(&mut self.buffer, &chosen); }
            } else if let Some(m) = &mut self.completion {
                let n = m.items.len();
                m.selected = if key.code == KeyCode::Down { (m.selected + 1) % n } else { (m.selected + n - 1) % n };
            }
            return Ok(());
        }
        if let Some(row_changed) = self.apply_nav_key(key.code) {
            self.completion = None;
            if row_changed { self.needs_snapshot = true; }
            return Ok(());
        }
        match key.code {
            KeyCode::Esc => { (self.mode, self.completion) = (Mode::Normal, None); self.status = "Modo Normal — Ctrl+S guardar • Ctrl+T terminal • i escribir".into(); }
            KeyCode::Enter => { self.checkpoint(); self.completion = None; format::insert_smart_newline(&mut self.buffer, self.fmt_cfg); self.needs_snapshot = true; }
            KeyCode::Backspace => {
                let join = self.buffer.cursor.col == 0 && self.buffer.cursor.row > 0;
                self.checkpoint();
                self.completion = complete::backspace_assisted(&mut self.buffer, self.fmt_cfg);
                if join { self.needs_snapshot = true; }
            }
            KeyCode::Delete => { self.checkpoint(); self.buffer.delete_forward(); self.completion = complete::compute_completions(&self.buffer, false); }
            KeyCode::Tab => { self.checkpoint(); format::insert_smart_tab(&mut self.buffer, self.fmt_cfg); }
            KeyCode::BackTab => { self.checkpoint(); self.completion = None; format::outdent_line(&mut self.buffer, self.fmt_cfg); }
            KeyCode::Char(ch) if is_printable(key.modifiers, ch) => {
                self.checkpoint();
                let ext = self.file_ext();
                self.completion = complete::type_char_assisted(&mut self.buffer, ch, &ext);
            }
            _ => {}
        }
        Ok(())
    }

    fn on_picker(&mut self, key: KeyEvent, index: &FileIndex, hl: &mut Highlighter) -> Result<()> {
        match key.code {
            KeyCode::Esc => (self.mode, self.picker, self.flags.pending_open) = (Mode::Normal, None, None),
            KeyCode::Up | KeyCode::Down => {
                self.flags.pending_open = None;
                if let Some(p) = &mut self.picker {
                    if key.code == KeyCode::Up { p.selected = p.selected.saturating_sub(1); }
                    else if !p.matches.is_empty() { p.selected = (p.selected + 1).min(p.matches.len() - 1); }
                }
            }
            KeyCode::Enter => {
                let Some(rel) = self.picker.as_ref().and_then(|p| p.matches.get(p.selected)).cloned() else {
                    self.status = "Sin archivos coincidentes".into(); return Ok(());
                };
                if self.buffer.dirty && self.flags.pending_open.as_deref() != Some(rel.as_str()) {
                    self.flags.pending_open = Some(rel);
                    self.status = "Cambios sin guardar: Enter otra vez para descartar o Esc para cancelar".into(); return Ok(());
                }
                match TextBuffer::from_file(&index.root.join(&rel)) {
                    Ok(buf) => {
                        self.buffer = buf; self.buffer.cursor = Cursor { row: 0, col: 0 };
                        (self.scroll_row, self.scroll_col) = (0, 0);
                        self.undo_stack.clear(); self.redo_stack.clear();
                        (self.picker, self.completion, self.flags.pending_open, self.mode) = (None, None, None, Mode::Normal);
                        self.refresh_format_config();
                        let _ = hl.highlight_lines(self.buffer.path.as_deref(), self.buffer.version, &self.buffer.lines);
                        self.status = format!("Abierto: {rel} ({})", self.fmt_cfg.badge());
                    }
                    Err(e) => self.status = format!("Error al abrir {rel}: {e}"),
                }
            }
            _ => if let Some(p) = &mut self.picker {
                if edit_input(&mut p.query, key) { (self.flags.pending_open, p.matches, p.selected) = (None, index.filter(&p.query, PICKER_LIMIT), 0); }
            },
        }
        Ok(())
    }

    fn on_search(&mut self, key: KeyEvent) -> Result<()> {
        match key.code {
            KeyCode::Esc => { (self.mode, self.search) = (Mode::Normal, None); self.status = "Búsqueda cancelada".into(); }
            KeyCode::Enter => {
                self.mode = Mode::Normal;
                if let Some(s) = &self.search {
                    if let Some(m) = s.matches.get(s.current) {
                        self.buffer.cursor = Cursor { row: m.row, col: m.col };
                        self.status = format!("[{}/{}] \"{}\" (n/N navegar)", s.current + 1, s.matches.len(), s.query);
                    } else { self.status = format!("Sin coincidencias para \"{}\"", s.query); }
                }
            }
            _ => if self.search.as_mut().map(|s| edit_input(&mut s.query, key)) == Some(true) { self.jump_search(None); },
        }
        Ok(())
    }

    fn on_save_as(&mut self, key: KeyEvent, hl: &mut Highlighter) -> Result<()> {
        match key.code {
            KeyCode::Esc => { self.save_as = None; self.status = "Guardado cancelado".into(); }
            KeyCode::Enter => {
                let raw = self.save_as.take().unwrap_or_default();
                let name = raw.trim();
                if name.is_empty() { self.status = "Nombre vacío".into(); return Ok(()); }
                self.buffer.path = Some(self.root.join(name));
                self.refresh_format_config();
                self.trigger_save(hl);
                if !self.buffer.dirty { self.flags.rescan_needed = true; }
            }
            _ => { if let Some(s) = &mut self.save_as { edit_input(s, key); } }
        }
        Ok(())
    }

    fn open_new_line(&mut self, below: bool) {
        self.force_checkpoint();
        if below {
            self.buffer.cursor.col = self.buffer.current_line_len();
            format::insert_smart_newline(&mut self.buffer, self.fmt_cfg);
        } else {
            let lead: String = self.buffer.lines[self.buffer.cursor.row].chars().take_while(|&c| c == ' ' || c == '\t').collect();
            self.buffer.cursor.col = 0; self.buffer.insert_newline(); self.buffer.move_cursor(-1, 0);
            lead.chars().for_each(|c| self.buffer.insert_char(c));
        }
        self.enter_insert();
    }

    fn enter_insert(&mut self) {
        (self.mode, self.needs_snapshot, self.completion) = (Mode::Insert, true, None);
        self.status = "-- INSERT -- (Tab autocompletar/sangría • Ctrl+S guardar • Ctrl+T terminal)".into();
    }

    fn force_checkpoint(&mut self) { self.needs_snapshot = true; self.checkpoint(); }
    fn checkpoint(&mut self) {
        if self.needs_snapshot { push_capped(&mut self.undo_stack, self.buffer.snapshot()); self.redo_stack.clear(); self.needs_snapshot = false; }
    }

    fn open_picker(&mut self, index: &FileIndex) {
        (self.mode, self.flags.pending_open, self.completion) = (Mode::Picker, None, None);
        self.picker = Some(PickerState { query: String::new(), matches: index.filter("", PICKER_LIMIT), selected: 0 });
    }

    fn trigger_save(&mut self, hl: &mut Highlighter) {
        if self.buffer.path.is_none() { self.save_as = Some(String::new()); return; }
        format::normalize_buffer(&mut self.buffer, self.fmt_cfg);
        match self.buffer.save() {
            Ok(()) => {
                self.flags.pending_quit = false;
                let lbl = self.buffer.path.as_deref().map(|p| rel_display(&self.root, p)).unwrap_or_default();
                let _ = hl.highlight_lines(self.buffer.path.as_deref(), self.buffer.version, &self.buffer.lines);
                self.status = format!("Guardado: {lbl} ({} líneas, {})", self.buffer.line_count(), self.fmt_cfg.badge());
            }
            Err(e) => self.status = format!("Error al guardar: {e}"),
        }
    }

    fn request_quit(&mut self) {
        if self.buffer.dirty {
            self.flags.pending_quit = true;
            self.status = "Cambios sin guardar: Ctrl+S guardar, o q / y / ! para salir sin guardar".into();
        } else { self.should_quit = true; }
    }

    fn jump_search(&mut self, step_dir: Option<bool>) {
        let Some(s) = &mut self.search else { self.status = "Pulsa / para buscar".into(); return; };
        s.matches = self.buffer.search_utf8(&s.query).into_iter().map(|(row, col)| SearchMatch { row, col }).collect();
        if s.matches.is_empty() {
            s.current = 0;
            if step_dir.is_some() && !s.query.is_empty() { self.status = format!("Sin coincidencias: \"{}\"", s.query); }
            return;
        }
        let cur = (self.buffer.cursor.row, self.buffer.cursor.col);
        s.current = match step_dir {
            None => s.matches.iter().position(|m| (m.row, m.col) >= cur).unwrap_or(0),
            Some(true) => s.matches.iter().position(|m| (m.row, m.col) > cur).unwrap_or(0),
            Some(false) => s.matches.iter().rposition(|m| (m.row, m.col) < cur).unwrap_or(s.matches.len() - 1),
        };
        let m = s.matches[s.current];
        self.buffer.cursor = Cursor { row: m.row, col: m.col };
        if step_dir.is_some() { self.status = format!("[{}/{}] \"{}\"", s.current + 1, s.matches.len(), s.query); }
    }
}

fn edit_input(buf: &mut String, key: KeyEvent) -> bool {
    match key.code { KeyCode::Backspace => { buf.pop(); true } KeyCode::Char(ch) if is_printable(key.modifiers, ch) => { buf.push(ch); true } _ => false }
}
fn push_capped(stack: &mut Vec<BufferSnapshot>, snap: BufferSnapshot) { if stack.len() >= MAX_HISTORY { stack.remove(0); } stack.push(snap); }
fn is_pure_ctrl(m: KeyModifiers) -> bool { m.contains(KeyModifiers::CONTROL) && !m.contains(KeyModifiers::ALT) }
fn is_pure_alt(m: KeyModifiers) -> bool { m.contains(KeyModifiers::ALT) && !m.contains(KeyModifiers::CONTROL) }
fn is_printable(m: KeyModifiers, ch: char) -> bool { !ch.is_control() && (m.contains(KeyModifiers::CONTROL) == m.contains(KeyModifiers::ALT)) }

use std::fs;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::thread;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Paragraph};
use ratatui::Frame;

use crate::buffer::{char_len, char_to_byte_idx};
use crate::fs_index::rel_display;

const MAX_OUTPUT: usize = 1000;

enum TermEvent { Line(String), Exit(Option<i32>) }
struct RunningCmd { pid: u32, child: Arc<Mutex<Child>>, rx: Receiver<TermEvent> }

pub struct InteractiveRequest {
    pub command: Option<String>,
    pub cwd: PathBuf,
    pub pause_after: bool,
}

pub struct TermPanel {
    pub visible: bool,
    pub cwd: PathBuf,
    pub input: String,
    pub cursor: usize,
    pub output: Vec<String>,
    pub scroll_bottom: usize,
    pub history: Vec<String>,
    hist_idx: Option<usize>,
    running: Option<RunningCmd>,
    pending_interactive: Option<InteractiveRequest>,
    pub rescan_needed: bool,
}

impl Drop for TermPanel {
    fn drop(&mut self) { self.stop_running(); }
}

impl TermPanel {
    pub fn new(root: PathBuf) -> Self {
        let msg = "Terminal lista — Enter ejecuta aquí • '!comando' o 'shell' abre terminal interactiva.".into();
        Self {
            visible: false, cwd: root, input: String::new(), cursor: 0, output: vec![msg],
            scroll_bottom: 0, history: Vec::new(), hist_idx: None, running: None,
            pending_interactive: None, rescan_needed: false,
        }
    }

    pub fn toggle(&mut self) { self.visible = !self.visible; }
    pub fn is_running(&self) -> bool { self.running.is_some() }
    pub fn take_interactive(&mut self) -> Option<InteractiveRequest> { self.pending_interactive.take() }

    pub fn poll(&mut self) -> bool {
        let (mut changed, mut finished) = (false, None);
        if let Some(run) = &self.running {
            while let Ok(ev) = run.rx.try_recv() {
                changed = true;
                match ev {
                    TermEvent::Line(l) => push_line(&mut self.output, strip_ansi(&l)),
                    TermEvent::Exit(code) => finished = Some(code),
                }
            }
        }
        if let Some(code) = finished {
            self.running = None;
            self.rescan_needed = true;
            let msg = match code {
                Some(0) => "✓ Finalizado (código 0)".into(),
                Some(c) => format!("✖ Finalizado (código {c})"),
                None => "✖ Proceso terminado".into(),
            };
            push_line(&mut self.output, msg);
        }
        changed
    }

    pub fn stop_running(&mut self) {
        let Some(run) = self.running.take() else { return };
        #[cfg(windows)]
        {
            let _ = Command::new("taskkill")
                .args(["/F", "/T", "/PID", &run.pid.to_string()])
                .stdout(Stdio::null()).stderr(Stdio::null()).status();
        }
        if let Ok(mut child) = run.child.lock() { let _ = child.kill(); let _ = child.wait(); }
        self.rescan_needed = true;
        push_line(&mut self.output, "[Proceso detenido con Ctrl+C]".into());
    }

    pub fn handle_key(&mut self, key: KeyEvent) {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL) && !key.modifiers.contains(KeyModifiers::ALT);
        let alt = key.modifiers.contains(KeyModifiers::ALT) && !key.modifiers.contains(KeyModifiers::CONTROL);
        if ctrl {
            match key.code {
                KeyCode::Char('t' | 'T') => self.visible = false,
                KeyCode::Char('l' | 'L') => { self.output.clear(); self.scroll_bottom = 0; }
                KeyCode::Char('c' | 'C') => {
                    if self.is_running() { self.stop_running(); } else { self.input.clear(); self.cursor = 0; }
                }
                _ => {}
            }
            return;
        }
        if alt {
            match key.code {
                KeyCode::Up => self.scroll_up(5),
                KeyCode::Down => self.scroll_bottom = self.scroll_bottom.saturating_sub(5),
                _ => {}
            }
            return;
        }
        match key.code {
            KeyCode::Esc => self.visible = false,
            KeyCode::PageUp => self.scroll_up(8),
            KeyCode::PageDown => self.scroll_bottom = self.scroll_bottom.saturating_sub(8),
            KeyCode::Up => self.step_history(true),
            KeyCode::Down => self.step_history(false),
            KeyCode::Left => self.cursor = self.cursor.saturating_sub(1),
            KeyCode::Right => self.cursor = (self.cursor + 1).min(char_len(&self.input)),
            KeyCode::Home => self.cursor = 0,
            KeyCode::End => self.cursor = char_len(&self.input),
            KeyCode::Backspace if self.cursor > 0 => {
                let (s, e) = (char_to_byte_idx(&self.input, self.cursor - 1), char_to_byte_idx(&self.input, self.cursor));
                self.input.replace_range(s..e, "");
                self.cursor -= 1;
            }
            KeyCode::Delete if self.cursor < char_len(&self.input) => {
                let (s, e) = (char_to_byte_idx(&self.input, self.cursor), char_to_byte_idx(&self.input, self.cursor + 1));
                self.input.replace_range(s..e, "");
            }
            KeyCode::Enter => self.submit(),
            KeyCode::Char(ch) if !ch.is_control() => {
                let b = char_to_byte_idx(&self.input, self.cursor);
                self.input.insert(b, ch);
                self.cursor += 1;
            }
            _ => {}
        }
    }

    fn scroll_up(&mut self, n: usize) {
        self.scroll_bottom = (self.scroll_bottom + n).min(self.output.len().saturating_sub(1));
    }

    fn step_history(&mut self, older: bool) {
        if self.history.is_empty() { return; }
        self.hist_idx = match (self.hist_idx, older) {
            (None, true) => Some(self.history.len() - 1),
            (Some(i), true) => Some(i.saturating_sub(1)),
            (Some(i), false) if i + 1 < self.history.len() => Some(i + 1),
            _ => None,
        };
        self.input = self.hist_idx.map(|i| self.history[i].clone()).unwrap_or_default();
        self.cursor = char_len(&self.input);
    }

    fn submit(&mut self) {
        let cmd = self.input.trim().to_string();
        self.input.clear();
        (self.cursor, self.hist_idx, self.scroll_bottom) = (0, None, 0);
        if cmd.is_empty() { return; }
        if self.history.last() != Some(&cmd) { self.history.push(cmd.clone()); }

        if matches!(cmd.as_str(), "clear" | "cls") { self.output.clear(); return; }
        if cmd == "exit" { self.visible = false; return; }
        if cmd == "cd" || cmd.starts_with("cd ") {
            self.change_dir(cmd.strip_prefix("cd").unwrap_or("").trim().trim_matches('"'));
            return;
        }
        if cmd == "shell" || is_bare_repl(&cmd) {
            self.pending_interactive = Some(InteractiveRequest {
                command: (cmd != "shell").then_some(cmd), cwd: self.cwd.clone(), pause_after: false,
            });
            return;
        }
        if let Some(rest) = cmd.strip_prefix('!') {
            let sub = rest.trim();
            self.pending_interactive = Some(InteractiveRequest {
                command: (!sub.is_empty()).then(|| sub.to_string()), cwd: self.cwd.clone(), pause_after: !sub.is_empty(),
            });
            return;
        }
        if self.is_running() {
            push_line(&mut self.output, "[Comando en curso: pulsa Ctrl+C para detenerlo]".into());
            return;
        }
        push_line(&mut self.output, format!("❯ {cmd}"));
        self.spawn_captured(&cmd);
    }

    fn change_dir(&mut self, arg: &str) {
        let target = if arg.is_empty() || arg == "~" {
            std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME"))
                .map(PathBuf::from).unwrap_or_else(|| self.cwd.clone())
        } else {
            self.cwd.join(arg)
        };
        match fs::canonicalize(&target) {
            Ok(canon) if canon.is_dir() => {
                self.cwd = canon.to_string_lossy().strip_prefix(r"\\?\").map(PathBuf::from).unwrap_or(canon);
                push_line(&mut self.output, format!("❯ cd {}", self.cwd.display()));
            }
            _ => push_line(&mut self.output, format!("✖ Directorio no encontrado: {arg}")),
        }
    }

    fn spawn_captured(&mut self, cmd: &str) {
        let mut proc = shell_command(Some(cmd), &self.cwd, true);
        proc.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
        let mut child = match proc.spawn() {
            Ok(c) => c,
            Err(e) => { push_line(&mut self.output, format!("✖ Error al lanzar shell: {e}")); return; }
        };
        let (pid, stdout, stderr) = (child.id(), child.stdout.take(), child.stderr.take());
        let shared = Arc::new(Mutex::new(child));
        let (tx, rx) = mpsc::channel();

        if let Some(out) = stdout {
            let tx_out = tx.clone();
            thread::spawn(move || {
                for l in BufReader::new(out).lines().map_while(Result::ok) { let _ = tx_out.send(TermEvent::Line(l)); }
            });
        }
        if let Some(err) = stderr {
            let tx_err = tx.clone();
            thread::spawn(move || {
                for l in BufReader::new(err).lines().map_while(Result::ok) { let _ = tx_err.send(TermEvent::Line(l)); }
            });
        }
        let waiter = Arc::clone(&shared);
        thread::spawn(move || {
            let code = waiter.lock().ok().and_then(|mut c| c.wait().ok()).and_then(|s| s.code());
            let _ = tx.send(TermEvent::Exit(code));
        });
        self.running = Some(RunningCmd { pid, child: shared, rx });
    }
}

pub fn build_interactive_shell(req: &InteractiveRequest) -> Command {
    shell_command(req.command.as_deref(), &req.cwd, false)
}

fn shell_command(cmd: Option<&str>, cwd: &Path, force_utf8: bool) -> Command {
    #[cfg(windows)]
    {
        let mut c = Command::new("powershell");
        c.arg("-NoLogo").current_dir(cwd);
        if let Some(raw) = cmd {
            let script = if force_utf8 {
                format!("[Console]::OutputEncoding = [System.Text.Encoding]::UTF8; $OutputEncoding = [System.Text.Encoding]::UTF8; {raw}")
            } else {
                raw.to_string()
            };
            c.args(["-NoProfile", "-Command", &script]);
        }
        c
    }
    #[cfg(not(windows))]
    {
        let _ = force_utf8;
        let sh = std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".into());
        let mut c = Command::new(sh);
        c.current_dir(cwd);
        if let Some(raw) = cmd { c.args(["-c", raw]); }
        c
    }
}

fn is_bare_repl(cmd: &str) -> bool {
    matches!(cmd, "pwsh" | "powershell" | "cmd" | "bash" | "zsh" | "sh" | "python" | "python3" | "node")
}

fn push_line(out: &mut Vec<String>, line: String) {
    if out.len() >= MAX_OUTPUT { out.remove(0); }
    out.push(line);
}

pub(crate) fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' && chars.peek() == Some(&'[') {
            chars.next();
            for ch in chars.by_ref() { if ('@'..='~').contains(&ch) { break; } }
        } else if c == '\t' {
            out.push_str("    ");
        } else if !c.is_control() {
            out.push(c);
        }
    }
    out
}

pub(crate) fn draw_panel(frame: &mut Frame, panel: &TermPanel, root: &Path, area: Rect) -> Option<(u16, u16)> {
    if area.height < 3 || area.width < 10 { return None; }
    let (bg, fg, dim) = (Color::Rgb(22, 22, 30), Color::Rgb(192, 202, 245), Color::Rgb(86, 95, 137));
    let border_col = if panel.is_running() { Color::Rgb(224, 175, 104) } else { Color::Rgb(122, 162, 247) };
    let r = rel_display(root, &panel.cwd);
    let cwd_lbl = if r.is_empty() { "." } else { r.as_str() };
    let state_lbl = if panel.is_running() { " [ejecutando… Ctrl+C detener]" } else { "" };
    let title = format!(" \u{f489} Terminal ({cwd_lbl}){state_lbl} — !cmd/shell interactivo • Ctrl+T/Esc ocultar ");

    let block = Block::default().title(title).borders(Borders::TOP)
        .border_style(Style::default().fg(border_col).bg(bg)).style(Style::default().fg(fg).bg(bg));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if inner.height < 2 { return None; }

    let chunks = Layout::default().direction(Direction::Vertical)
        .constraints([Constraint::Min(1), Constraint::Length(1)]).split(inner);

    let end = panel.output.len().saturating_sub(panel.scroll_bottom);
    let start = end.saturating_sub(chunks[0].height as usize);
    let lines: Vec<Line> = panel.output[start..end].iter().map(|l| {
        let col = if l.starts_with('❯') { Color::Rgb(125, 207, 255) }
            else if l.starts_with('✓') { Color::Rgb(158, 206, 106) }
            else if l.starts_with('✖') || l.starts_with('[') { Color::Rgb(247, 118, 142) }
            else { fg };
        Line::from(Span::styled(format!(" {l}"), Style::default().fg(col).bg(bg)))
    }).collect();
    frame.render_widget(Paragraph::new(lines).style(Style::default().bg(bg)), chunks[0]);

    let prefix = " ❯ ";
    let hint = if panel.input.is_empty() { "  (ej. git status, cargo test, !npm run dev, shell)" } else { "" };
    let prompt_line = Line::from(vec![
        Span::styled(prefix, Style::default().fg(Color::Rgb(158, 206, 106)).bg(bg).add_modifier(Modifier::BOLD)),
        Span::styled(panel.input.clone(), Style::default().fg(fg).bg(bg)),
        Span::styled(hint, Style::default().fg(dim).bg(bg)),
    ]);
    frame.render_widget(Paragraph::new(prompt_line).style(Style::default().bg(bg)), chunks[1]);

    let before_cur: String = panel.input.chars().take(panel.cursor).collect();
    let cx = (chunks[1].x + Span::raw(prefix).width() as u16 + Span::raw(before_cur).width() as u16)
        .min(chunks[1].right().saturating_sub(1));
    Some((cx, chunks[1].y))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::{KeyEventKind, KeyEventState};

    #[test]
    fn strip_ansi_interactive_routing_and_captured_echo_work() {
        assert_eq!(strip_ansi("\x1b[32m✓ ok\x1b[0m\tfin"), "✓ ok    fin");
        let mut panel = TermPanel::new(std::env::temp_dir());
        panel.toggle();
        panel.input = "!npm run dev".into();
        panel.cursor = char_len(&panel.input);
        panel.handle_key(KeyEvent { code: KeyCode::Enter, modifiers: KeyModifiers::NONE, kind: KeyEventKind::Press, state: KeyEventState::NONE });
        let req = panel.take_interactive().expect("interactivo");
        assert_eq!(req.command.as_deref(), Some("npm run dev"));
        assert!(req.pause_after);
    }
}

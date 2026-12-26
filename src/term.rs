use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver, Sender};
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

struct RunningCmd { pid: u32, stdin: Option<ChildStdin>, #[cfg(windows)] job: Option<WinJob>, rx: Receiver<TermEvent> }

#[cfg(windows)]
struct WinJob(*mut std::ffi::c_void);
#[cfg(windows)]
impl WinJob {
    fn attach(child: &std::process::Child) -> Option<Self> {
        use std::os::windows::io::AsRawHandle;
        #[repr(C)]
        struct Basic { u: i64, j: i64, flags: u32, min_ws: usize, max_ws: usize, act: u32, aff: usize, prio: u32, sch: u32 }
        #[repr(C)]
        struct Ext { basic: Basic, io: [u64; 6], pm: usize, jm: usize, ppm: usize, pjm: usize }
        extern "system" {
            fn CreateJobObjectW(a: *mut std::ffi::c_void, n: *const u16) -> *mut std::ffi::c_void;
            fn SetInformationJobObject(j: *mut std::ffi::c_void, c: u32, i: *const std::ffi::c_void, l: u32) -> i32;
            fn AssignProcessToJobObject(j: *mut std::ffi::c_void, p: *mut std::ffi::c_void) -> i32;
            fn CloseHandle(h: *mut std::ffi::c_void) -> i32;
        }
        unsafe {
            let job = CreateJobObjectW(std::ptr::null_mut(), std::ptr::null());
            if job.is_null() { return None; }
            let mut info: Ext = std::mem::zeroed();
            info.basic.flags = 0x2000; // JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
            let ok = SetInformationJobObject(job, 9, (&info as *const Ext).cast(), std::mem::size_of::<Ext>() as u32) != 0
                && AssignProcessToJobObject(job, child.as_raw_handle().cast()) != 0;
            if !ok { CloseHandle(job); return None; }
            Some(Self(job))
        }
    }
    fn terminate(&self) { extern "system" { fn TerminateJobObject(j: *mut std::ffi::c_void, code: u32) -> i32; } unsafe { TerminateJobObject(self.0, 1); } }
}
#[cfg(windows)]
impl Drop for WinJob { fn drop(&mut self) { extern "system" { fn CloseHandle(h: *mut std::ffi::c_void) -> i32; } unsafe { CloseHandle(self.0); } } }

#[cfg(not(windows))]
extern "C" { fn kill(pid: i32, sig: i32) -> i32; }

pub struct TermPanel {
    pub visible: bool, pub cwd: PathBuf, pub input: String, pub cursor: usize,
    pub output: Vec<String>, pub scroll_bottom: usize, pub history: Vec<String>,
    hist_idx: Option<usize>, running: Option<RunningCmd>, pub rescan_needed: bool,
}

impl Drop for TermPanel { fn drop(&mut self) { self.stop_running(); } }

impl TermPanel {
    pub fn new(root: PathBuf) -> Self {
        let msg = "Terminal integrada lista — todo se ejecuta aquí (Enter ejecutar • Ctrl+C detener • Ctrl+T/Esc ocultar).".into();
        Self { visible: false, cwd: root, input: String::new(), cursor: 0, output: vec![msg], scroll_bottom: 0, history: Vec::new(), hist_idx: None, running: None, rescan_needed: false }
    }
    pub fn toggle(&mut self) { self.visible = !self.visible; }
    pub fn is_running(&self) -> bool { self.running.is_some() }

    pub fn poll(&mut self) -> bool {
        let (mut changed, mut finished) = (false, None);
        if let Some(run) = &self.running {
            while let Ok(ev) = run.rx.try_recv() {
                changed = true;
                match ev { TermEvent::Line(l) => push_line(&mut self.output, strip_ansi(&l)), TermEvent::Exit(c) => finished = Some(c) }
            }
        }
        if let Some(code) = finished {
            (self.running, self.rescan_needed) = (None, true);
            let msg = match code { Some(0) => "✓ Finalizado (código 0)".into(), Some(c) => format!("✖ Finalizado (código {c})"), None => "✖ Proceso terminado".into() };
            push_line(&mut self.output, msg);
        }
        changed
    }

    pub fn stop_running(&mut self) {
        let Some(run) = self.running.take() else { return };
        drop(run.stdin);
        #[cfg(windows)]
        if let Some(job) = run.job { job.terminate(); drop(job); } else {
            let pid = run.pid.to_string();
            thread::spawn(move || { let _ = Command::new("taskkill").args(["/F", "/T", "/PID", &pid]).stdout(Stdio::null()).stderr(Stdio::null()).status(); });
        }
        #[cfg(not(windows))]
        unsafe { kill(-(run.pid as i32), 15); kill(-(run.pid as i32), 9); }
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
                KeyCode::Char('c' | 'C') => if self.is_running() { self.stop_running(); } else { self.input.clear(); self.cursor = 0; },
                _ => {}
            }
            return;
        }
        if alt { match key.code { KeyCode::Up => self.scroll_up(5), KeyCode::Down => self.scroll_bottom = self.scroll_bottom.saturating_sub(5), _ => {} } return; }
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
            KeyCode::Char(ch) if !ch.is_control() => { let b = char_to_byte_idx(&self.input, self.cursor); self.input.insert(b, ch); self.cursor += 1; }
            _ => {}
        }
    }

    fn scroll_up(&mut self, n: usize) { self.scroll_bottom = (self.scroll_bottom + n).min(self.output.len().saturating_sub(1)); }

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
        let raw = std::mem::take(&mut self.input);
        (self.cursor, self.hist_idx, self.scroll_bottom) = (0, None, 0);
        let trimmed = raw.trim();
        if matches!(trimmed, "clear" | "cls") { self.output.clear(); return; }
        if self.is_running() {
            if let Some(stdin) = self.running.as_mut().and_then(|r| r.stdin.as_mut()) {
                if writeln!(stdin, "{raw}").and_then(|()| stdin.flush()).is_ok() {
                    if !raw.is_empty() { push_line(&mut self.output, format!("› {raw}")); }
                    return;
                }
            }
            push_line(&mut self.output, "[Comando en curso: pulsa Ctrl+C para detenerlo]".into());
            return;
        }
        let cmd = trimmed.strip_prefix('!').map(str::trim).unwrap_or(trimmed).to_string();
        if cmd.is_empty() { return; }
        if self.history.last() != Some(&cmd) { self.history.push(cmd.clone()); }
        if cmd == "exit" { self.visible = false; return; }
        if cmd == "shell" {
            push_line(&mut self.output, "Ya estás en la terminal integrada — escribe cualquier comando aquí.".into());
            return;
        }
        if let Some(arg) = pure_cd_arg(&cmd) { self.change_dir(arg); return; }
        let run_cmd = match cmd.as_str() {
            "node" => "node -i".to_string(),
            "python" | "python3" => format!("{cmd} -i"),
            _ => cmd.clone(),
        };
        push_line(&mut self.output, format!("❯ {cmd}"));
        self.spawn_captured(&run_cmd);
    }

    fn change_dir(&mut self, arg: &str) {
        let target = if arg.is_empty() || arg == "~" {
            std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")).map(PathBuf::from).unwrap_or_else(|| self.cwd.clone())
        } else { self.cwd.join(arg) };
        match fs::canonicalize(&target) {
            Ok(canon) if canon.is_dir() => {
                self.cwd = canon.to_string_lossy().strip_prefix(r"\\?\").map(PathBuf::from).unwrap_or(canon);
                push_line(&mut self.output, format!("❯ cd {}", self.cwd.display()));
            }
            _ => push_line(&mut self.output, format!("✖ Directorio no encontrado: {arg}")),
        }
    }

    fn spawn_captured(&mut self, cmd: &str) {
        let mut proc = shell_command(cmd, &self.cwd);
        proc.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        #[cfg(not(windows))] { use std::os::unix::process::CommandExt; proc.process_group(0); }
        let mut child = match proc.spawn() { Ok(c) => c, Err(e) => { push_line(&mut self.output, format!("✖ Error al lanzar shell: {e}")); return; } };
        #[cfg(windows)] let job = WinJob::attach(&child);
        let (pid, stdin, stdout, stderr) = (child.id(), child.stdin.take(), child.stdout.take(), child.stderr.take());
        let (tx, rx) = mpsc::channel();
        let out_t = stdout.map(|o| { let t = tx.clone(); thread::spawn(move || read_stream(o, t)) });
        let err_t = stderr.map(|e| { let t = tx.clone(); thread::spawn(move || read_stream(e, t)) });
        thread::spawn(move || {
            let code = child.wait().ok().and_then(|s| s.code());
            if let Some(t) = out_t { let _ = t.join(); }
            if let Some(t) = err_t { let _ = t.join(); }
            let _ = tx.send(TermEvent::Exit(code));
        });
        self.running = Some(RunningCmd { pid, stdin, #[cfg(windows)] job, rx });
    }
}

fn read_stream<R: Read>(reader: R, tx: Sender<TermEvent>) {
    let (mut br, mut buf) = (BufReader::new(reader), Vec::new());
    while { buf.clear(); matches!(br.read_until(b'\n', &mut buf), Ok(n) if n > 0) } {
        let _ = tx.send(TermEvent::Line(String::from_utf8_lossy(&buf).into_owned()));
    }
}

fn shell_command(raw: &str, cwd: &Path) -> Command {
    #[cfg(windows)]
    {
        let mut c = Command::new("powershell");
        c.args(["-NoLogo", "-NoProfile", "-ExecutionPolicy", "Bypass", "-Command", &build_ps_script(raw)])
            .current_dir(cwd).env("PYTHONUNBUFFERED", "1").env("PYTHONIOENCODING", "utf-8");
        c
    }
    #[cfg(not(windows))]
    {
        let mut c = Command::new(std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".into()));
        c.args(["-c", raw]).current_dir(cwd).env("PYTHONUNBUFFERED", "1").env("PYTHONIOENCODING", "utf-8");
        c
    }
}

#[cfg(windows)]
fn build_ps_script(raw: &str) -> String {
    let chk = "if (($null -ne $LASTEXITCODE -and $LASTEXITCODE -ne 0) -or ($null -eq $LASTEXITCODE -and -not $?)) { exit $(if ($LASTEXITCODE) { $LASTEXITCODE } else { 1 }) }";
    let mut s = String::from("try { [Console]::OutputEncoding = [System.Text.Encoding]::UTF8; [Console]::InputEncoding = [System.Text.Encoding]::UTF8 } catch {}\n$OutputEncoding = [System.Text.Encoding]::UTF8\n");
    for part in split_unquoted_and(raw).into_iter().filter(|p| !p.is_empty()) { s.push_str(&format!("$global:LASTEXITCODE = $null\n{part}\n{chk}\n")); }
    s
}

#[cfg(windows)]
fn split_unquoted_and(raw: &str) -> Vec<&str> {
    let (b, mut parts, mut start, mut i, mut in_s, mut in_d) = (raw.as_bytes(), Vec::new(), 0, 0, false, false);
    while i < b.len() {
        match b[i] {
            b'\'' if !in_d => in_s = !in_s,
            b'"' if !in_s => in_d = !in_d,
            b'`' | b'\\' if in_d => i += 1,
            b'&' if !in_s && !in_d && b.get(i + 1) == Some(&b'&') => { parts.push(raw[start..i].trim()); i += 2; start = i; continue; }
            _ => {}
        }
        i += 1;
    }
    parts.push(raw[start..].trim());
    parts
}

fn pure_cd_arg(cmd: &str) -> Option<&str> {
    if cmd == "cd" { return Some(""); }
    let rest = cmd.strip_prefix("cd ")?.trim();
    (!rest.contains([';', '&', '|'])).then(|| rest.trim_matches(['"', '\'']))
}

fn push_line(out: &mut Vec<String>, line: String) { if out.len() >= MAX_OUTPUT { out.remove(0); } out.push(line); }

pub(crate) fn strip_ansi(s: &str) -> String {
    let (mut clean, mut chars) = (String::with_capacity(s.len()), s.chars().peekable());
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            match chars.peek().copied() {
                Some('[') => { chars.next(); for ch in chars.by_ref() { if ('@'..='~').contains(&ch) { break; } } }
                Some(']') => {
                    chars.next();
                    while let Some(ch) = chars.next() {
                        if ch == '\x07' { break; }
                        if ch == '\x1b' && chars.peek() == Some(&'\\') { chars.next(); break; }
                    }
                }
                Some(_) => { chars.next(); }
                None => {}
            }
        } else if c == '\t' { clean.push_str("    "); }
        else if c == '\r' || !c.is_control() { clean.push(c); }
    }
    clean.rsplit('\r').find(|seg| !seg.is_empty()).unwrap_or("").to_string()
}

pub(crate) fn draw_panel(frame: &mut Frame, panel: &TermPanel, root: &Path, area: Rect) -> Option<(u16, u16)> {
    if area.height < 3 || area.width < 10 { return None; }
    let (bg, fg, dim) = (Color::Rgb(22, 22, 30), Color::Rgb(192, 202, 245), Color::Rgb(86, 95, 137));
    let border_col = if panel.is_running() { Color::Rgb(224, 175, 104) } else { Color::Rgb(122, 162, 247) };
    let r = rel_display(root, &panel.cwd);
    let cwd_lbl = if r.is_empty() { "." } else { r.as_str() };
    let state_lbl = if panel.is_running() { " [ejecutando… Ctrl+C detener]" } else { "" };
    let title = format!(" \u{f489} Terminal ({cwd_lbl}){state_lbl} — Ctrl+L limpiar • Ctrl+T/Esc ocultar ");
    let block = Block::default().title(title).borders(Borders::TOP).border_style(Style::default().fg(border_col).bg(bg)).style(Style::default().fg(fg).bg(bg));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if inner.height < 2 { return None; }
    let chunks = Layout::default().direction(Direction::Vertical).constraints([Constraint::Min(1), Constraint::Length(1)]).split(inner);
    let end = panel.output.len().saturating_sub(panel.scroll_bottom);
    let start = end.saturating_sub(chunks[0].height as usize);
    let lines: Vec<Line> = panel.output[start..end].iter().map(|l| {
        let col = if l.starts_with('❯') || l.starts_with('›') { Color::Rgb(125, 207, 255) } else if l.starts_with('✓') { Color::Rgb(158, 206, 106) } else if l.starts_with('✖') || l.starts_with('[') { Color::Rgb(247, 118, 142) } else { fg };
        Line::from(Span::styled(format!(" {l}"), Style::default().fg(col).bg(bg)))
    }).collect();
    frame.render_widget(Paragraph::new(lines).style(Style::default().bg(bg)), chunks[0]);
    let prefix = if panel.is_running() { " › " } else { " ❯ " };
    let hint = if !panel.input.is_empty() { "" } else if panel.is_running() { "  (escribe entrada para el proceso • Ctrl+C detener)" } else { "  (ej. node app.ts, npm run dev, python -m http.server, cargo test)" };
    let prompt_line = Line::from(vec![
        Span::styled(prefix, Style::default().fg(Color::Rgb(158, 206, 106)).bg(bg).add_modifier(Modifier::BOLD)),
        Span::styled(panel.input.clone(), Style::default().fg(fg).bg(bg)),
        Span::styled(hint, Style::default().fg(dim).bg(bg)),
    ]);
    frame.render_widget(Paragraph::new(prompt_line).style(Style::default().bg(bg)), chunks[1]);
    let before_cur: String = panel.input.chars().take(panel.cursor).collect();
    Some(((chunks[1].x + Span::raw(prefix).width() as u16 + Span::raw(before_cur).width() as u16).min(chunks[1].right().saturating_sub(1)), chunks[1].y))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::{KeyEventKind, KeyEventState};
    use std::time::{Duration, Instant};

    fn submit_cmd(p: &mut TermPanel, cmd: &str) {
        p.input = cmd.into();
        p.cursor = char_len(&p.input);
        p.handle_key(KeyEvent { code: KeyCode::Enter, modifiers: KeyModifiers::NONE, kind: KeyEventKind::Press, state: KeyEventState::NONE });
    }
    fn wait_done(p: &mut TermPanel) {
        let dl = Instant::now() + Duration::from_secs(6);
        while p.is_running() && Instant::now() < dl { let _ = p.poll(); thread::sleep(Duration::from_millis(20)); }
        let _ = p.poll();
    }

    #[test]
    fn strip_ansi_cd_bang_inline_chains_and_server_lifecycle_work() {
        assert_eq!(strip_ansi("\x1b[32m✓ ok\x1b[0m\tfin"), "✓ ok    fin");
        assert_eq!(strip_ansi("spin\r\x1b]8;;http://localhost:5173\x07http://localhost:5173\x1b]8;;\x07\r\x1b[K\n"), "http://localhost:5173");
        assert_eq!((pure_cd_arg("cd src"), pure_cd_arg("cd 'mi dir'"), pure_cd_arg("cd web && npm run dev")), (Some("src"), Some("mi dir"), None));
        #[cfg(windows)]
        assert_eq!(split_unquoted_and("cd web && node -e \"1 && 2\" && npm run dev"), vec!["cd web", "node -e \"1 && 2\"", "npm run dev"]);

        let mut p = TermPanel::new(std::env::temp_dir());
        p.toggle();
        p.output.clear();
        submit_cmd(&mut p, "!echo uno && echo dos");
        wait_done(&mut p);
        assert!(p.output.iter().skip(1).any(|l| l.trim() == "uno") && p.output.iter().skip(1).any(|l| l.trim() == "dos") && p.output.last().unwrap().contains("código 0"));

        p.output.clear();
        #[cfg(windows)]
        let (fail_cmd, srv_cmd) = ("echo fallo_msg && cmd /c exit 7 && echo nunca", "Write-Output SRV_READY; Start-Sleep -Seconds 30");
        #[cfg(not(windows))]
        let (fail_cmd, srv_cmd) = ("echo fallo_msg && sh -c 'exit 7' && echo nunca", "echo SRV_READY; sleep 30");
        submit_cmd(&mut p, fail_cmd);
        wait_done(&mut p);
        assert!(p.output.iter().skip(1).any(|l| l.trim() == "fallo_msg") && !p.output.iter().skip(1).any(|l| l.trim() == "nunca") && p.output.last().unwrap().contains("código 7"));

        p.output.clear();
        submit_cmd(&mut p, srv_cmd);
        let dl = Instant::now() + Duration::from_secs(5);
        while !p.output.iter().skip(1).any(|l| l.trim() == "SRV_READY") && Instant::now() < dl { let _ = p.poll(); thread::sleep(Duration::from_millis(20)); }
        assert!(p.is_running() && p.output.iter().skip(1).any(|l| l.trim() == "SRV_READY"));
        let t0 = Instant::now();
        p.stop_running();
        assert!(!p.is_running() && t0.elapsed() < Duration::from_secs(2));
    }
}

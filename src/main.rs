mod app;
mod buffer;
mod complete;
mod format;
mod fs_index;
mod highlight;
mod term;
mod ui;

use std::io::{self, Stdout};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use anyhow::Result;
use crossterm::cursor::{SetCursorStyle, Show};
use crossterm::event::{self, Event, KeyEventKind};
use crossterm::execute;
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};
use ratatui::backend::CrosstermBackend;
use ratatui::Terminal;

#[cfg(windows)]
extern "system" {
    fn SetConsoleCtrlHandler(
        handler: Option<unsafe extern "system" fn(u32) -> i32>,
        add: i32,
    ) -> i32;
}

#[cfg(windows)]
unsafe extern "system" fn ignore_ctrl_c(_ctrl_type: u32) -> i32 {
    1
}

fn restore_terminal() {
    let _ = disable_raw_mode();
    let _ = execute!(
        io::stdout(),
        LeaveAlternateScreen,
        SetCursorStyle::DefaultUserShape,
        Show
    );
}

fn install_panic_hook() {
    let previous_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |panic_info| {
        restore_terminal();
        previous_hook(panic_info);
    }));
}

fn main() -> Result<()> {
    let first_arg = std::env::args().nth(1);
    if matches!(first_arg.as_deref(), Some("-V" | "--version")) {
        println!("kuro {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    if matches!(first_arg.as_deref(), Some("-h" | "--help")) {
        println!(
            "kuro {} — Editor minimalista en terminal (Tokyo Night)\nUso: kuro [ruta_del_archivo]",
            env!("CARGO_PKG_VERSION")
        );
        return Ok(());
    }

    install_panic_hook();

    let root = std::env::current_dir()?;
    let initial_file = std::env::args_os().nth(1).map(PathBuf::from);

    let file_index = fs_index::FileIndex::scan(&root)?;
    let mut highlighter = highlight::Highlighter::new();
    let mut app = app::App::new(root.clone(), initial_file)?;

    enable_raw_mode()?;
    let mut stdout = io::stdout();
    if let Err(err) = execute!(stdout, EnterAlternateScreen) {
        restore_terminal();
        return Err(err.into());
    }

    let backend = CrosstermBackend::new(stdout);
    let mut terminal = match Terminal::new(backend) {
        Ok(term) => term,
        Err(err) => {
            restore_terminal();
            return Err(err.into());
        }
    };

    let run_result = run_loop(&mut terminal, &mut app, file_index, &mut highlighter, &root);
    restore_terminal();
    run_result
}

fn run_loop(
    terminal: &mut Terminal<CrosstermBackend<Stdout>>,
    app: &mut app::App,
    mut file_index: fs_index::FileIndex,
    highlighter: &mut highlight::Highlighter,
    root: &Path,
) -> Result<()> {
    let mut last_typing_cursor: Option<bool> = None;

    while !app.should_quit {
        let _ = app.term.poll();

        if let Some(req) = app.term.take_interactive() {
            run_interactive_session(terminal, &req)?;
            last_typing_cursor = None;
            if let Ok(updated) = fs_index::FileIndex::scan(root) {
                file_index = updated;
            }
            continue;
        }

        if app.take_rescan_needed() {
            if let Ok(updated) = fs_index::FileIndex::scan(root) {
                file_index = updated;
            }
        }

        let typing = app.is_typing_mode();
        if last_typing_cursor != Some(typing) {
            let style = if typing {
                SetCursorStyle::SteadyBar
            } else {
                SetCursorStyle::SteadyBlock
            };
            let _ = execute!(terminal.backend_mut(), style);
            last_typing_cursor = Some(typing);
        }

        terminal.draw(|frame| ui::draw(frame, app, highlighter))?;

        let has_event = if app.term.is_running() {
            event::poll(Duration::from_millis(40))?
        } else {
            true
        };

        if has_event {
            if let Event::Key(key) = event::read()? {
                if key.kind == KeyEventKind::Press {
                    app.handle_key(key, &file_index, highlighter)?;
                }
            }
        }
    }

    Ok(())
}

fn run_interactive_session(
    terminal: &mut Terminal<CrosstermBackend<Stdout>>,
    req: &term::InteractiveRequest,
) -> Result<()> {
    restore_terminal();
    match &req.command {
        Some(cmd) => println!(
            "\x1b[36m── kuro terminal interactiva ({}) ──\x1b[0m\n\x1b[90m❯ {cmd}\x1b[0m\n",
            req.cwd.display()
        ),
        None => println!(
            "\x1b[36m── kuro subshell ({}) — escribe 'exit' para volver al editor ──\x1b[0m\n",
            req.cwd.display()
        ),
    }

    #[cfg(windows)]
    unsafe {
        SetConsoleCtrlHandler(Some(ignore_ctrl_c), 1);
    }

    let mut proc = term::build_interactive_shell(req);
    let status = proc
        .stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .status();

    #[cfg(windows)]
    unsafe {
        SetConsoleCtrlHandler(Some(ignore_ctrl_c), 0);
    }

    if let Err(err) = status {
        eprintln!("\nError al ejecutar comando interactivo: {err}");
    }
    if req.pause_after {
        println!("\n\x1b[90m── Proceso terminado. Pulsa Enter para volver a kuro... ──\x1b[0m");
        let mut buf = String::new();
        let _ = io::stdin().read_line(&mut buf);
    }

    enable_raw_mode()?;
    execute!(terminal.backend_mut(), EnterAlternateScreen)?;
    terminal.clear()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::{KeyCode, KeyEvent, KeyEventState, KeyModifiers};

    fn press(
        app: &mut app::App,
        code: KeyCode,
        mods: KeyModifiers,
        idx: &fs_index::FileIndex,
        hl: &mut highlight::Highlighter,
    ) {
        let ev = KeyEvent {
            code,
            modifiers: mods,
            kind: KeyEventKind::Press,
            state: KeyEventState::NONE,
        };
        app.handle_key(ev, idx, hl).unwrap();
    }

    #[test]
    fn modes_utf8_search_picker_undo_and_quit_work() {
        let root = std::env::temp_dir().join(format!("kuro_app_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&root);
        std::fs::write(root.join("otro.rs"), "fn main() {}\n").unwrap();
        let empty_idx = fs_index::FileIndex { root: root.clone(), files: Vec::new() };
        let full_idx = fs_index::FileIndex { root: root.clone(), files: vec!["otro.rs".into()] };
        let mut hl = highlight::Highlighter::new();
        let mut app = app::App::new(root.clone(), None).unwrap();

        let rel = KeyEvent {
            code: KeyCode::Char('q'),
            modifiers: KeyModifiers::NONE,
            kind: KeyEventKind::Release,
            state: KeyEventState::NONE,
        };
        app.handle_key(rel, &empty_idx, &mut hl).unwrap();
        assert!(!app.should_quit);

        "iñ🚀fin".chars().for_each(|c| press(&mut app, KeyCode::Char(c), KeyModifiers::NONE, &empty_idx, &mut hl));
        press(&mut app, KeyCode::Char('{'), KeyModifiers::CONTROL | KeyModifiers::ALT, &empty_idx, &mut hl);
        press(&mut app, KeyCode::Esc, KeyModifiers::NONE, &empty_idx, &mut hl);
        assert_eq!(app.buffer.lines[0], "ñ🚀fin{}");

        "/fin".chars().for_each(|c| press(&mut app, KeyCode::Char(c), KeyModifiers::NONE, &empty_idx, &mut hl));
        press(&mut app, KeyCode::Enter, KeyModifiers::NONE, &empty_idx, &mut hl);
        assert_eq!(app.buffer.cursor.col, 2);

        press(&mut app, KeyCode::Char('p'), KeyModifiers::CONTROL, &empty_idx, &mut hl);
        for c in [KeyCode::Down, KeyCode::Enter, KeyCode::Esc] {
            press(&mut app, c, KeyModifiers::NONE, &empty_idx, &mut hl);
        }

        (app.scroll_row, app.buffer.dirty) = (12, false);
        press(&mut app, KeyCode::Char('p'), KeyModifiers::CONTROL, &full_idx, &mut hl);
        press(&mut app, KeyCode::Enter, KeyModifiers::NONE, &full_idx, &mut hl);
        assert_eq!((app.buffer.cursor.row, app.buffer.cursor.col, app.scroll_row), (0, 0, 0));

        // Ctrl+T abre y oculta el panel de terminal integrada
        press(&mut app, KeyCode::Char('t'), KeyModifiers::CONTROL, &empty_idx, &mut hl);
        assert!(app.term.visible);
        press(&mut app, KeyCode::Esc, KeyModifiers::NONE, &empty_idx, &mut hl);
        assert!(!app.term.visible);

        for _ in 0..210 {
            press(&mut app, KeyCode::Char('o'), KeyModifiers::NONE, &empty_idx, &mut hl);
            press(&mut app, KeyCode::Char('a'), KeyModifiers::NONE, &empty_idx, &mut hl);
            press(&mut app, KeyCode::Esc, KeyModifiers::NONE, &empty_idx, &mut hl);
        }
        assert_eq!(app.undo_stack.len(), 200);
        press(&mut app, KeyCode::Char('q'), KeyModifiers::NONE, &empty_idx, &mut hl);
        assert!(!app.should_quit);
        press(&mut app, KeyCode::Char('q'), KeyModifiers::NONE, &empty_idx, &mut hl);
        assert!(app.should_quit);
        let _ = std::fs::remove_dir_all(&root);
    }
}
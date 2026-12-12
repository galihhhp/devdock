use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc::{channel, Receiver, TryRecvError};
use std::time::{Duration, Instant};

use crossterm::{
    event::{self, Event, KeyCode, KeyEvent, KeyModifiers},
    execute,
    terminal::{disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen},
};
use ratatui::{
    backend::CrosstermBackend,
    layout::{Constraint, Direction, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, BorderType, Borders, Clear, Padding, Paragraph},
    Frame, Terminal,
};

use crate::config::Resolved;
use crate::ops;
use crate::platform;
use crate::proc::{self, Info};

enum Msg {
    Action {
        label: String,
        verb: &'static str,
        err: Option<String>,
    },
}

struct App {
    services: Vec<Resolved>,
    infos: BTreeMap<String, Info>,
    cursor: usize,
    logs: Vec<String>,
    filter: String,
    filtering: bool,
    busy: BTreeSet<String>,
    note: String,
    note_err: bool,
    confirm: Option<String>,
    with_tui: bool,
    cfg_path: std::path::PathBuf,
    logs_cleared: BTreeSet<String>,
    scroll: usize,
    log_rows: usize,
    page: usize,
    pending_add: bool,
    port_prompt: Option<PortPrompt>,
    edit: Option<EditForm>,
}

#[derive(Clone)]
struct EditForm {
    name: String,
    source: String,
    dir: String,
    port: String,
    host: String,
    group: String,
    focus: usize,
}

#[derive(Clone)]
struct PortPrompt {
    name: String,
    dir: String,
    host: String,
    suggested: i64,
    input: String,
}

impl App {
    fn visible(&self) -> Vec<usize> {
        if self.filter.is_empty() {
            return (0..self.services.len()).collect();
        }
        let q = self.filter.to_lowercase();
        let mut out = Vec::new();
        for (i, svc) in self.services.iter().enumerate() {
            let hay = format!(
                "{} {} {} {} {}",
                svc.name, svc.group, svc.host, svc.url, svc.dir
            )
            .to_lowercase();
            if hay.contains(&q) {
                out.push(i);
            }
        }
        out
    }

    fn selected(&self) -> Option<&Resolved> {
        let vis = self.visible();
        if vis.is_empty() {
            return None;
        }
        let idx = self.cursor.min(vis.len() - 1);
        Some(&self.services[vis[idx]])
    }

    fn clamp(&mut self) {
        let len = self.visible().len();
        if len == 0 {
            self.cursor = 0;
            return;
        }
        if self.cursor >= len {
            self.cursor = len - 1;
        }
    }

    fn reset_log_view(&mut self) {
        self.scroll = 0;
        self.log_rows = 0;
    }

    fn refresh(&mut self) {
        self.infos.clear();
        for svc in &self.services {
            self.infos.insert(svc.name.clone(), proc::status(svc));
        }
        let cleared = self
            .selected()
            .map(|s| self.logs_cleared.contains(&s.name))
            .unwrap_or(false);
        if cleared {
            self.logs.clear();
        } else if let Some(svc) = self.selected() {
            self.logs = proc::log_tail(&svc.log_path, 400);
        }
    }

    fn reload(&mut self) {
        match crate::discover::build(&self.cfg_path) {
            Ok((_, rep)) => {
                self.services = rep.services;
                self.clamp();
                self.refresh();
            }
            Err(e) => {
                self.note = e;
                self.note_err = true;
            }
        }
    }
}

fn truncate(s: &str, width: usize) -> String {
    let chars: Vec<char> = s.chars().collect();
    if chars.len() <= width {
        return s.to_string();
    }
    if width < 2 {
        return chars[..width].iter().collect();
    }
    let mut out: String = chars[..width - 1].iter().collect();
    out.push('…');
    out
}

pub fn run(
    services: Vec<Resolved>,
    with_tui: bool,
    cfg_path: std::path::PathBuf,
) -> Result<(), String> {
    enable_raw_mode().map_err(|e| e.to_string())?;
    let mut stdout = std::io::stdout();
    execute!(stdout, EnterAlternateScreen).map_err(|e| e.to_string())?;
    let backend = CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend).map_err(|e| e.to_string())?;

    let mut app = App {
        services,
        infos: BTreeMap::new(),
        cursor: 0,
        logs: Vec::new(),
        logs_cleared: BTreeSet::new(),
        scroll: 0,
        log_rows: 0,
        page: 10,
        pending_add: false,
        port_prompt: None,
        edit: None,
        filter: String::new(),
        filtering: false,
        busy: BTreeSet::new(),
        note: String::new(),
        note_err: false,
        confirm: None,
        with_tui,
        cfg_path,
    };
    app.refresh();

    let (tx, rx): (std::sync::mpsc::Sender<Msg>, Receiver<Msg>) = channel();

    let result = loop {
        if let Err(e) = terminal.draw(|f| draw(f, &mut app)) {
            break Err(e.to_string());
        }

        drain_actions(&mut app, &rx);

        match event::poll(Duration::from_millis(200)) {
            Ok(true) => match event::read() {
                Ok(Event::Key(key)) => {
                    if handle_key(&mut app, key, &tx) {
                        break Ok(());
                    }
                }
                Ok(_) => {}
                Err(e) => break Err(e.to_string()),
            },
            Ok(false) => {}
            Err(e) => break Err(e.to_string()),
        }

        if app.pending_add {
            app.pending_add = false;
            disable_raw_mode().ok();
            execute!(terminal.backend_mut(), LeaveAlternateScreen).ok();
            let picked = pick_folder();
            enable_raw_mode().ok();
            execute!(terminal.backend_mut(), EnterAlternateScreen).ok();
            terminal.clear().ok();

            if let Some(dir) = picked {
                match prepare_add(&app.cfg_path, &dir) {
                    Ok(prompt) => {
                        app.note.clear();
                        app.note_err = false;
                        app.port_prompt = Some(prompt);
                    }
                    Err(e) => {
                        app.note = e;
                        app.note_err = true;
                    }
                }
            }
        }

        static_tick(&mut app);
    };

    disable_raw_mode().ok();
    execute!(terminal.backend_mut(), LeaveAlternateScreen).ok();
    terminal.show_cursor().ok();
    result
}

fn drain_actions(app: &mut App, rx: &Receiver<Msg>) {
    loop {
        match rx.try_recv() {
            Ok(Msg::Action { label, verb, err }) => {
                app.busy.remove(&label);
                match err {
                    Some(e) => {
                        app.note = e;
                        app.note_err = true;
                    }
                    None => {
                        let word = match verb {
                            "start" => "started",
                            "restart" => "restarted",
                            _ => "stopped",
                        };
                        let port = app
                            .services
                            .iter()
                            .find(|s| s.name == label)
                            .map(|s| s.port)
                            .unwrap_or(0);
                        app.note = format!("{} {} on port {}", label, word, port);
                        app.note_err = false;
                        app.scroll = 0;
                        if verb == "stop" {
                            app.logs.clear();
                            app.logs_cleared.insert(label.clone());
                        } else {
                            app.logs_cleared.remove(&label);
                        }
                    }
                }
                app.refresh();
            }
            Err(TryRecvError::Empty) => break,
            Err(TryRecvError::Disconnected) => break,
        }
    }
}

fn static_tick(app: &mut App) {
    thread_local! {
        static LAST: std::cell::Cell<Option<Instant>> = const { std::cell::Cell::new(None) };
    }
    LAST.with(|last| {
        let now = Instant::now();
        let due = match last.get() {
            Some(t) => now.duration_since(t) >= Duration::from_millis(600),
            None => true,
        };
        if due {
            app.refresh();
            last.set(Some(now));
        }
    });
}

fn handle_key(app: &mut App, key: KeyEvent, tx: &std::sync::mpsc::Sender<Msg>) -> bool {
    if let Some(mut f) = app.edit.take() {
        let mut keep = true;
        match key.code {
            KeyCode::Tab | KeyCode::Down | KeyCode::Right => f.focus = (f.focus + 1) % 3,
            KeyCode::BackTab | KeyCode::Up | KeyCode::Left => f.focus = (f.focus + 2) % 3,
            KeyCode::Esc => keep = false,
            KeyCode::Enter => match save_edit(&app.cfg_path, &f) {
                Ok(msg) => {
                    app.note = msg;
                    app.note_err = false;
                    keep = false;
                    if let Ok((_, rep)) = crate::discover::build(&app.cfg_path) {
                        app.services = rep.services;
                    }
                    app.reset_log_view();
                    app.refresh();
                }
                Err(e) => {
                    app.note = e;
                    app.note_err = true;
                }
            },
            KeyCode::Backspace => {
                let slot = match f.focus {
                    0 => &mut f.port,
                    1 => &mut f.host,
                    _ => &mut f.group,
                };
                slot.pop();
            }
            KeyCode::Char(c) => match f.focus {
                0 => {
                    if c.is_ascii_digit() && f.port.len() < 5 {
                        f.port.push(c);
                    }
                }
                1 => {
                    if !c.is_whitespace() {
                        f.host.push(c);
                    }
                }
                _ => {
                    if !c.is_whitespace() {
                        f.group.push(c);
                    }
                }
            },
            _ => {}
        }
        if keep {
            app.edit = Some(f);
        }
        return false;
    }

    if let Some(p) = app.port_prompt.clone() {
        match key.code {
            KeyCode::Enter => {
                let wanted = if p.input.is_empty() {
                    p.suggested
                } else {
                    p.input.parse::<i64>().unwrap_or(0)
                };
                match commit_add(&app.cfg_path, &p.name, &p.dir, wanted) {
                    Ok(msg) => {
                        app.note = msg;
                        app.note_err = false;
                        app.port_prompt = None;
                        if let Ok((_, rep)) = crate::discover::build(&app.cfg_path) {
                            app.services = rep.services;
                        }
                        app.reset_log_view();
                        app.refresh();
                    }
                    Err(e) => {
                        app.note = e;
                        app.note_err = true;
                    }
                }
            }
            KeyCode::Esc => {
                app.port_prompt = None;
                app.note = "add cancelled".to_string();
                app.note_err = false;
            }
            KeyCode::Backspace => {
                if let Some(p) = app.port_prompt.as_mut() {
                    p.input.pop();
                }
            }
            KeyCode::Char(c) if c.is_ascii_digit() => {
                if let Some(p) = app.port_prompt.as_mut() {
                    if p.input.len() < 5 {
                        p.input.push(c);
                    }
                }
            }
            _ => {}
        }
        return false;
    }

    if app.confirm.is_some() {
        match key.code {
            KeyCode::Char('y') | KeyCode::Char('Y') | KeyCode::Enter => {
                let name = app.confirm.take().unwrap_or_default();
                if let Some(svc) = app.services.iter().find(|s| s.name == name).cloned() {
                    app.busy.insert(svc.name.clone());
                    let cfg_path = app.cfg_path.clone();
                    match ops::remove(&cfg_path, &svc) {
                        Ok(note) => {
                            app.busy.remove(&svc.name);
                            app.note = format!("{}: {}", svc.name, note);
                            app.note_err = false;
                            app.reload();
                        }
                        Err(e) => {
                            app.busy.remove(&svc.name);
                            app.note = e;
                            app.note_err = true;
                        }
                    }
                }
            }
            _ => app.confirm = None,
        }
        return false;
    }

    if app.filtering {
        match key.code {
            KeyCode::Esc => {
                app.filtering = false;
                app.filter.clear();
                app.cursor = 0;
            }
            KeyCode::Enter => app.filtering = false,
            KeyCode::Backspace => {
                app.filter.pop();
            }
            KeyCode::Char(c) => app.filter.push(c),
            _ => {}
        }
        app.clamp();
        app.reset_log_view();
        return false;
    }

    match key.code {
        KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => return true,
        KeyCode::Char('q') => return true,
        KeyCode::Char('j') | KeyCode::Down => {
            app.cursor += 1;
            app.clamp();
            app.reset_log_view();
        }
        KeyCode::Char('k') | KeyCode::Up => {
            app.cursor = app.cursor.saturating_sub(1);
            app.clamp();
            app.reset_log_view();
        }
        KeyCode::Char('g') => {
            app.cursor = 0;
            app.reset_log_view();
        }
        KeyCode::Char('G') => {
            app.cursor = app.visible().len().saturating_sub(1);
            app.clamp();
            app.reset_log_view();
        }
        KeyCode::Char('[') => {
            app.scroll = (app.scroll + 1).min(app.log_rows.saturating_sub(1));
        }
        KeyCode::Char(']') => {
            app.scroll = app.scroll.saturating_sub(1);
        }
        KeyCode::Char('{') => {
            let step = app.page.max(1);
            app.scroll = (app.scroll + step).min(app.log_rows.saturating_sub(1));
        }
        KeyCode::Char('}') => {
            let step = app.page.max(1);
            app.scroll = app.scroll.saturating_sub(step);
        }
        KeyCode::Char('f') => {
            app.scroll = 0;
        }
        KeyCode::Char('a') => {
            app.pending_add = true;
        }
        KeyCode::Char('e') => {
            if let Some(svc) = app.selected() {
                app.edit = Some(EditForm {
                    name: svc.name.clone(),
                    source: svc.source.clone(),
                    dir: svc.dir.clone(),
                    port: svc.port.to_string(),
                    host: svc.host.clone(),
                    group: svc.group.clone(),
                    focus: 0,
                });
            }
        }
        KeyCode::PageUp => {
            let step = app.page.max(1);
            app.scroll = (app.scroll + step).min(app.log_rows.saturating_sub(1));
        }
        KeyCode::PageDown => {
            let step = app.page.max(1);
            app.scroll = app.scroll.saturating_sub(step);
        }
        KeyCode::Home => {
            app.scroll = app.log_rows.saturating_sub(1);
        }
        KeyCode::End => {
            app.scroll = 0;
        }
        KeyCode::Char('/') => {
            app.filtering = true;
            app.filter.clear();
            app.cursor = 0;
        }
        KeyCode::Esc => {
            app.filter.clear();
            app.cursor = 0;
        }
        KeyCode::Char('s') => {
            if let Some(svc) = app.selected().cloned() {
                if app.busy.contains(&svc.name) {
                    return false;
                }
                app.busy.insert(svc.name.clone());
                let with_tui = app.with_tui;
                let info = app.infos.get(&svc.name).cloned();
                let tx = tx.clone();
                let label = svc.name.clone();
                std::thread::spawn(move || {
                    let owned = info.map(|i| i.owned).unwrap_or(false);
                    let res = if owned {
                        proc::stop(&svc, Duration::from_secs(10))
                    } else {
                        proc::start(&svc, with_tui, Duration::from_secs(25))
                    };
                    let _ = tx.send(Msg::Action {
                        label,
                        verb: if owned { "stop" } else { "start" },
                        err: res.err(),
                    });
                });
            }
        }
        KeyCode::Char('r') => {
            if let Some(svc) = app.selected().cloned() {
                if app.busy.contains(&svc.name) {
                    return false;
                }
                app.busy.insert(svc.name.clone());
                let with_tui = app.with_tui;
                let tx = tx.clone();
                let label = svc.name.clone();
                std::thread::spawn(move || {
                    let res = proc::restart(&svc, with_tui);
                    let _ = tx.send(Msg::Action {
                        label,
                        verb: "restart",
                        err: res.err(),
                    });
                });
            }
        }
        KeyCode::Char('S') => {
            let shown: Vec<Resolved> = app
                .visible()
                .into_iter()
                .map(|i| app.services[i].clone())
                .filter(|s| !app.busy.contains(&s.name))
                .filter(|s| !app.infos.get(&s.name).map(|i| i.owned).unwrap_or(false))
                .collect();
            for svc in shown {
                spawn_action(app, tx, svc, true);
            }
        }
        KeyCode::Char('X') => {
            let shown: Vec<Resolved> = app
                .visible()
                .into_iter()
                .map(|i| app.services[i].clone())
                .filter(|s| !app.busy.contains(&s.name))
                .filter(|s| app.infos.get(&s.name).map(|i| i.owned).unwrap_or(false))
                .collect();
            for svc in shown {
                spawn_action(app, tx, svc, false);
            }
        }
        KeyCode::Char('o') => {
            if let Some(svc) = app.selected().cloned() {
                match platform::open(&svc.url) {
                    Ok(_) => {
                        app.note = format!("opened {}", svc.url);
                        app.note_err = false;
                    }
                    Err(e) => {
                        app.note = e;
                        app.note_err = true;
                    }
                }
            }
        }
        KeyCode::Char('c') => {
            if let Some(svc) = app.selected().cloned() {
                match platform::copy(&svc.url) {
                    Ok(_) => {
                        app.note = format!("copied {}", svc.url);
                        app.note_err = false;
                    }
                    Err(e) => {
                        app.note = e;
                        app.note_err = true;
                    }
                }
            }
        }
        KeyCode::Char('d') => {
            if let Some(svc) = app.selected().cloned() {
                if !app.busy.contains(&svc.name) {
                    app.confirm = Some(svc.name.clone());
                }
            }
        }
        _ => {}
    }
    false
}

fn spawn_action(app: &mut App, tx: &std::sync::mpsc::Sender<Msg>, svc: Resolved, start: bool) {
    app.busy.insert(svc.name.clone());
    let tx = tx.clone();
    let with_tui = app.with_tui;
    std::thread::spawn(move || {
        let err = if start {
            proc::start(&svc, with_tui, Duration::from_secs(25))
        } else {
            proc::stop(&svc, Duration::from_secs(10))
        }
        .err();
        let _ = tx.send(Msg::Action {
            label: svc.name,
            verb: if start { "start" } else { "stop" },
            err,
        });
    });
}

fn dot(label: &str) -> (Span<'static>, Color) {
    match label {
        "running" => (Span::raw("●"), Color::Green),
        "starting" => (Span::raw("◐"), Color::Yellow),
        "held" => (Span::raw("◆"), Color::Red),
        _ => (Span::raw("○"), Color::DarkGray),
    }
}

fn draw(f: &mut Frame, app: &mut App) {
    let size = f.area();
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1),
            Constraint::Min(5),
            Constraint::Length(1),
            Constraint::Length(1),
        ])
        .split(size);

    let running = app
        .infos
        .values()
        .filter(|i| i.owned && i.listening)
        .count();

    let mut header = vec![
        Span::styled(
            " devdock ",
            Style::default()
                .fg(Color::Black)
                .bg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            format!(" {}/{} running", running, app.services.len()),
            Style::default().fg(if running > 0 {
                Color::Green
            } else {
                Color::Indexed(245)
            }),
        ),
    ];
    if !app.filter.is_empty() || app.filtering {
        header.push(Span::styled(
            "  filter: ",
            Style::default().fg(Color::DarkGray),
        ));
        header.push(Span::styled(
            app.filter.clone(),
            Style::default().fg(Color::Green),
        ));
    }
    f.render_widget(Paragraph::new(Line::from(header)), chunks[0]);

    let body = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Length(list_width(size.width)),
            Constraint::Min(20),
        ])
        .split(chunks[1]);

    draw_list(f, app, body[0]);
    draw_log(f, app, body[1]);

    let status_style = if app.note_err {
        Style::default().fg(Color::Red)
    } else {
        Style::default().fg(Color::Green)
    };
    f.render_widget(
        Paragraph::new(app.note.clone()).style(status_style),
        chunks[2],
    );

    let footer = footer_line();
    f.render_widget(Paragraph::new(footer), chunks[3]);

    draw_popup(f, app);
}

fn list_width(total: u16) -> u16 {
    if total < 90 {
        (total / 2).max(26)
    } else {
        44
    }
}

fn tail_fit(s: &str, width: usize) -> String {
    use unicode_width::UnicodeWidthStr;

    if s.width() <= width {
        return s.to_string();
    }
    let mut out: Vec<char> = Vec::new();
    let mut used = 0usize;
    for ch in s.chars().rev() {
        use unicode_width::UnicodeWidthChar;
        let w = ch.width().unwrap_or(1);
        if used + w > width.saturating_sub(1) {
            break;
        }
        used += w;
        out.push(ch);
    }
    out.reverse();
    format!("\u{2026}{}", out.into_iter().collect::<String>())
}

fn centered(area: Rect, width: u16, height: u16) -> Rect {
    let width = width.min(area.width);
    let height = height.min(area.height);
    Rect {
        x: area.x + (area.width - width) / 2,
        y: area.y + (area.height - height) / 2,
        width,
        height,
    }
}

fn draw_popup(f: &mut Frame, app: &App) {
    let (title, accent, lines) = if let Some(p) = &app.port_prompt {
        let shown = if p.input.is_empty() {
            p.suggested.to_string()
        } else {
            p.input.clone()
        };
        let port_now: i64 = shown.parse().unwrap_or(0);
        (
            " add project ",
            Color::Cyan,
            vec![
                Line::from(Span::styled(
                    p.name.clone(),
                    Style::default()
                        .fg(Color::White)
                        .add_modifier(Modifier::BOLD),
                )),
                Line::from(Span::styled(
                    tail_fit(&p.dir, 62),
                    Style::default().fg(Color::Indexed(245)),
                )),
                Line::raw(""),
                Line::from(vec![
                    Span::styled("port  ", Style::default().fg(Color::Cyan)),
                    Span::styled(
                        format!("[{}]", p.suggested),
                        Style::default().fg(Color::Indexed(245)),
                    ),
                    Span::raw("  "),
                    Span::styled(
                        format!("{}", shown),
                        Style::default()
                            .fg(Color::Yellow)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::styled("▏", Style::default().fg(Color::Yellow)),
                    Span::styled(
                        "  type to change",
                        Style::default().fg(Color::Indexed(242)),
                    ),
                ]),
                Line::from(vec![
                    Span::styled("url   ", Style::default().fg(Color::Cyan)),
                    Span::styled(
                        format!("http://{}:{}", p.host, port_now),
                        Style::default().fg(Color::Green),
                    ),
                ]),
                Line::raw(""),
                Line::from(vec![
                    Span::styled(
                        "enter",
                        Style::default()
                            .fg(Color::Black)
                            .bg(Color::Green)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(" add   ", Style::default().fg(Color::Indexed(245))),
                    Span::styled(
                        "esc",
                        Style::default()
                            .fg(Color::Black)
                            .bg(Color::Indexed(245))
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(" cancel", Style::default().fg(Color::Indexed(245))),
                ]),
            ],
        )
    } else if let Some(f) = &app.edit {
        (
            " edit service ",
            Color::Cyan,
            vec![
                Line::from(Span::styled(
                    f.name.clone(),
                    Style::default()
                        .fg(Color::White)
                        .add_modifier(Modifier::BOLD),
                )),
                Line::from(Span::styled(
                    tail_fit(&f.dir, 62),
                    Style::default().fg(Color::Indexed(245)),
                )),
                Line::raw(""),
                field_line("port", &f.port, f.focus == 0),
                field_line("host", &f.host, f.focus == 1),
                field_line("group", &f.group, f.focus == 2),
                Line::raw(""),
                Line::from(vec![
                    Span::styled(
                        "tab",
                        Style::default()
                            .fg(Color::Black)
                            .bg(Color::Indexed(245))
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(" next   ", Style::default().fg(Color::Indexed(245))),
                    Span::styled(
                        "enter",
                        Style::default()
                            .fg(Color::Black)
                            .bg(Color::Green)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(" save   ", Style::default().fg(Color::Indexed(245))),
                    Span::styled(
                        "esc",
                        Style::default()
                            .fg(Color::Black)
                            .bg(Color::Indexed(245))
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(" cancel", Style::default().fg(Color::Indexed(245))),
                ]),
            ],
        )
    } else if let Some(name) = &app.confirm {
        (
            " remove service ",
            Color::Red,
            vec![
                Line::from(Span::styled(
                    format!("remove {} for good?", name),
                    Style::default()
                        .fg(Color::White)
                        .add_modifier(Modifier::BOLD),
                )),
                Line::from(Span::styled(
                    "its devdock.toml and config entry go away",
                    Style::default().fg(Color::Indexed(245)),
                )),
                Line::raw(""),
                Line::from(vec![
                    Span::styled(
                        "y",
                        Style::default()
                            .fg(Color::Black)
                            .bg(Color::Red)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(" remove   ", Style::default().fg(Color::Indexed(245))),
                    Span::styled(
                        "any other key",
                        Style::default()
                            .fg(Color::Black)
                            .bg(Color::Indexed(245))
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(" cancel", Style::default().fg(Color::Indexed(245))),
                ]),
            ],
        )
    } else {
        return;
    };

    let area = centered(f.area(), 72, (lines.len() as u16) + 4);
    f.render_widget(Clear, area);
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(accent))
        .title(Span::styled(
            title,
            Style::default()
                .fg(Color::Black)
                .bg(accent)
                .add_modifier(Modifier::BOLD),
        ));
    let inner = block.inner(area);
    f.render_widget(block, area);
    f.render_widget(
        Paragraph::new(lines).block(Block::default().padding(Padding::horizontal(1))),
        inner,
    );
}

fn draw_list(f: &mut Frame, app: &App, area: Rect) {
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(Color::Cyan));
    let inner = block.inner(area);
    f.render_widget(block, area);

    let vis = app.visible();
    let mut lines: Vec<Line> = Vec::new();

    if vis.is_empty() {
        lines.push(Line::from(Span::styled(
            "no match",
            Style::default().fg(Color::DarkGray),
        )));
    }

    let width = inner.width as usize;
    for (row, idx) in vis.iter().enumerate() {
        if row >= inner.height as usize {
            break;
        }
        let svc = &app.services[*idx];
        let info = app.infos.get(&svc.name);
        let label = info.map(|i| i.label()).unwrap_or("stopped");
        let (glyph, color) = dot(label);

        let busy = app.busy.contains(&svc.name);
        let name = if busy {
            format!("{} …", svc.name)
        } else {
            svc.name.clone()
        };

        let name_width = width.saturating_sub(12).max(6);
        let name = truncate(&name, name_width);
        let port = format!("{:>5}", svc.port);

        let selected = row == app.cursor;
        let base = if selected {
            Style::default()
                .bg(Color::Indexed(237))
                .fg(Color::Indexed(230))
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(Color::Indexed(252))
        };

        let mut spans = vec![
            if selected {
                Span::styled("▌", Style::default().fg(Color::Cyan))
            } else {
                Span::raw(" ")
            },
            Span::styled(glyph.content.to_string(), Style::default().fg(color)),
            Span::raw(" "),
            Span::styled(format!("{:<width$}", name, width = name_width), base),
            Span::raw(" "),
            Span::styled(port, Style::default().fg(Color::Indexed(245))),
        ];
        if label == "held" {
            spans.push(Span::styled(" !", Style::default().fg(Color::Red)));
        }
        lines.push(Line::from(spans));
    }

    f.render_widget(Paragraph::new(lines), inner);
}

fn draw_log(f: &mut Frame, app: &mut App, area: Rect) {
    let svc = match app.selected() {
        Some(s) => s,
        None => {
            let block = Block::default()
                .borders(Borders::ALL)
                .border_type(BorderType::Rounded)
                .border_style(Style::default().fg(Color::Indexed(238)));
            f.render_widget(block, area);
            return;
        }
    };

    let info = app.infos.get(&svc.name);
    let title = match info {
        Some(i) if i.owner_pid != 0 && !i.owned => Line::from(Span::styled(
            format!(
                " port {} held by {} ({}) ",
                svc.port,
                if i.owner_name.is_empty() {
                    "another process"
                } else {
                    &i.owner_name
                },
                i.owner_pid
            ),
            Style::default().fg(Color::Red),
        )),
        Some(i) => {
            let mut spans = vec![
                Span::styled(
                    format!(" {} ", svc.name),
                    Style::default().add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    format!("{} ", i.label()),
                    Style::default().fg(dot(i.label()).1),
                ),
                Span::styled(svc.url.clone(), Style::default().fg(Color::Cyan)),
            ];
            if !svc.group.is_empty() {
                spans.push(Span::styled(
                    format!(" [{}]", svc.group),
                    Style::default().fg(Color::Magenta),
                ));
            }
            spans.push(Span::raw(" "));
            Line::from(spans)
        }
        None => Line::from(Span::styled(
            format!(" {} ", svc.name),
            Style::default().add_modifier(Modifier::BOLD),
        )),
    };

    let title = if app.scroll > 0 {
        let mut t = title;
        t.spans.push(Span::styled(
            format!(" \u{2191}{} ", app.scroll),
            Style::default().fg(Color::Yellow),
        ));
        t
    } else {
        title
    };

    let border = match info {
        Some(i) if i.owner_pid != 0 && !i.owned => Color::Red,
        Some(i) if i.owned && i.listening => Color::Green,
        Some(i) if i.owned => Color::Yellow,
        _ => Color::Indexed(240),
    };
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(border))
        .title(title);
    let inner = block.inner(area);
    f.render_widget(block, area);

    let width = inner.width as usize;
    let room = inner.height as usize;
    let mut lines: Vec<Line> = Vec::new();

    let source: Vec<String> = if app.logs.is_empty() {
        vec!["no log yet — press s to start".to_string()]
    } else {
        app.logs.clone()
    };

    let tail_from = source.len().saturating_sub(200);
    for raw in &source[tail_from..] {
        let clean = strip_ansi(raw).replace('\t', "    ");
        let style = if app.logs.is_empty() {
            Style::default().fg(Color::DarkGray)
        } else {
            log_style(&clean)
        };
        for piece in wrap_text(&clean, width) {
            lines.push(Line::from(Span::styled(piece, style)));
        }
    }

    let total = lines.len();
    if app.scroll > 0 {
        let grew = total.saturating_sub(app.log_rows);
        app.scroll = (app.scroll + grew).min(total.saturating_sub(1));
    }
    app.log_rows = total;
    app.page = room.max(1);

    let (start, end) = log_window(total, app.scroll, room);
    let visible: Vec<Line> = lines.split_off(start).into_iter().take(end - start).collect();
    f.render_widget(Paragraph::new(visible), inner);
}

fn log_window(total: usize, scroll: usize, room: usize) -> (usize, usize) {
    let end = total.saturating_sub(scroll);
    let start = end.saturating_sub(room);
    (start, end)
}

fn wrap_text(line: &str, width: usize) -> Vec<String> {
    use unicode_width::UnicodeWidthChar;

    use unicode_width::UnicodeWidthStr;

    let width = width.max(1);
    if line.width() <= width {
        return vec![line.to_string()];
    }
    let mut out: Vec<String> = Vec::new();
    let mut rest: Vec<char> = line.chars().collect();
    loop {
        if rest.is_empty() {
            out.push(String::new());
            return out;
        }
        let mut used = 0usize;
        let mut fit = 0usize;
        for (i, ch) in rest.iter().enumerate() {
            let w = ch.width().unwrap_or(0);
            if i > 0 && used + w > width {
                break;
            }
            used += w;
            fit = i + 1;
        }
        if fit >= rest.len() {
            out.push(rest.iter().collect());
            return out;
        }
        let cut = if rest.get(fit) == Some(&' ') {
            fit
        } else {
            rest[..fit]
                .iter()
                .rposition(|c| *c == ' ')
                .map(|i| i + 1)
                .unwrap_or(fit)
        };
        let piece: String = rest[..cut].iter().collect();
        let piece = piece.trim_end();
        if !piece.is_empty() {
            out.push(piece.to_string());
        }
        rest.drain(..cut);
        while rest.first() == Some(&' ') {
            rest.remove(0);
        }
        if out.len() > 5000 {
            return out;
        }
    }
}

fn save_edit(cfg_path: &Path, f: &EditForm) -> Result<String, String> {
    let port = f
        .port
        .trim()
        .parse::<i64>()
        .map_err(|_| "port must be a number".to_string())?;

    if f.source == "config" {
        let cfg = crate::config::load(cfg_path)?;
        let key = cfg
            .services
            .iter()
            .find(|(k, s)| *k == &f.name || s.name == f.name)
            .map(|(k, _)| k.clone())
            .ok_or_else(|| format!("{} is not in the machine config", f.name))?;
        crate::config::set_service_fields(cfg_path, &key, port, &f.host, &f.group)?;
    } else {
        crate::config::set_project_fields(Path::new(&f.source), port, &f.host, &f.group)?;
    }
    Ok(format!("saved {} on {}", f.name, port))
}

fn field_line(label: &str, value: &str, focused: bool) -> Line<'static> {
    let label_style = if focused {
        Style::default()
            .fg(Color::Cyan)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(Color::Indexed(245))
    };
    let value_style = if focused {
        Style::default()
            .fg(Color::Yellow)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(Color::White)
    };
    let mut spans = vec![
        Span::styled(
            if focused { "\u{25b8} " } else { "  " },
            Style::default().fg(Color::Cyan),
        ),
        Span::styled(format!("{:<6}", label), label_style),
        Span::styled(
            if value.is_empty() {
                "(none)".to_string()
            } else {
                value.to_string()
            },
            value_style,
        ),
    ];
    if focused {
        spans.push(Span::styled("\u{258f}", Style::default().fg(Color::Yellow)));
    }
    Line::from(spans)
}

fn pick_folder() -> Option<PathBuf> {
    let output = if cfg!(target_os = "macos") {
        Command::new("osascript")
            .args([
                "-e",
                "POSIX path of (choose folder with prompt \"Add a project to devdock\")",
            ])
            .output()
            .ok()?
    } else {
        Command::new("zenity")
            .args([
                "--file-selection",
                "--directory",
                "--title=Add a project to devdock",
            ])
            .output()
            .ok()?
    };

    if !output.status.success() {
        return None;
    }
    let raw = String::from_utf8(output.stdout).ok()?;
    let path = raw.trim().trim_end_matches('/');
    if path.is_empty() {
        return None;
    }
    Some(PathBuf::from(path))
}

fn prepare_add(cfg_path: &Path, dir: &Path) -> Result<PortPrompt, String> {
    let dir_str = std::fs::canonicalize(dir)
        .map_err(|_| format!("not a directory: {}", dir.display()))?
        .to_string_lossy()
        .to_string();

    let base = Path::new(&dir_str);
    if !base.join("package.json").is_file() && !base.join(crate::config::PROJECT_FILE).is_file() {
        return Err(format!("{} has no package.json — wrong folder?", dir_str));
    }

    let name = base
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .ok_or_else(|| "cannot name that folder".to_string())?;

    let (cfg, rep) = crate::discover::build(cfg_path)?;
    if cfg.services.contains_key(&name) {
        return Err(format!("{} is already added", name));
    }

    let defaults = cfg.defaults.clone().unwrap_or_default();
    let suggested = crate::discover::free_port(&rep.services, defaults.port_start())
        .ok_or_else(|| "no free port left".to_string())?;

    Ok(PortPrompt {
        host: defaults.host_for(&name),
        name,
        dir: dir_str,
        suggested,
        input: String::new(),
    })
}

fn commit_add(cfg_path: &Path, name: &str, dir: &str, port: i64) -> Result<String, String> {
    if !(1..=65535).contains(&port) {
        return Err(format!("port {} out of range 1-65535", port));
    }

    let (cfg, rep) = crate::discover::build(cfg_path)?;
    if rep.services.iter().any(|s| s.port == port) {
        return Err(format!("port {} is already used by another service", port));
    }
    if crate::proc::listening("", port) {
        return Err(format!("port {} is taken by another process", port));
    }

    let defaults = cfg.defaults.clone().unwrap_or_default();
    let svc = crate::config::Service {
        dir: crate::config::compact(dir),
        host: defaults.host_for(name),
        port: Some(port),
        ..crate::config::Service::default()
    };
    crate::config::put_service(cfg_path, name, &svc)?;
    Ok(format!("added {} on {}", name, port))
}

fn footer_line() -> Line<'static> {
    let pairs = [
        ("j/k", "move"),
        ("s", "start/stop"),
        ("r", "restart"),
        ("o", "open"),
        ("c", "copy"),
        ("d", "remove"),
        ("a", "add"),
        ("e", "edit"),
        ("S/X", "shown"),
        ("[/]", "scroll"),
        ("f", "tail"),
        ("/", "filter"),
        ("q", "quit"),
    ];
    let mut spans: Vec<Span<'static>> = Vec::new();
    for (i, (key, label)) in pairs.iter().enumerate() {
        if i > 0 {
            spans.push(Span::raw("  "));
        }
        spans.push(Span::styled(
            format!(" {}", key),
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        ));
        spans.push(Span::styled(
            format!(" {}", label),
            Style::default().fg(Color::Indexed(245)),
        ));
    }
    Line::from(spans)
}

fn has_ci(hay: &str, needle: &str) -> bool {
    let h = hay.as_bytes();
    let n = needle.as_bytes();
    if n.is_empty() || h.len() < n.len() {
        return false;
    }
    h.windows(n.len()).any(|w| w.eq_ignore_ascii_case(n))
}

fn log_style(line: &str) -> Style {
    if has_ci(line, "error")
        || has_ci(line, "failed")
        || has_ci(line, "cannot")
        || has_ci(line, "panic")
    {
        Style::default().fg(Color::Indexed(203))
    } else if has_ci(line, "warn") {
        Style::default().fg(Color::Indexed(179))
    } else if has_ci(line, "ready")
        || has_ci(line, "listening")
        || has_ci(line, "compiled")
        || has_ci(line, "success")
    {
        Style::default().fg(Color::Indexed(114))
    } else {
        Style::default().fg(Color::Indexed(250))
    }
}

fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            if chars.peek() == Some(&'[') {
                chars.next();
                while let Some(&n) = chars.peek() {
                    chars.next();
                    if n.is_ascii_alphabetic() {
                        break;
                    }
                }
            }
            continue;
        }
        if c == '\r' {
            continue;
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quick_add_registers_a_picked_folder() {
        let dir = std::env::temp_dir().join(format!("devdock-add-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("proj")).unwrap();
        std::fs::create_dir_all(dir.join("empty")).unwrap();
        std::fs::write(dir.join("proj/package.json"), "{\"name\":\"proj\"}").unwrap();
        let cfg = dir.join("config.toml");
        std::fs::write(&cfg, "roots = []\n").unwrap();

        let prompt = prepare_add(&cfg, &dir.join("proj")).unwrap();
        assert_eq!(prompt.name, "proj");
        assert!(prompt.suggested > 0);

        let msg = commit_add(&cfg, &prompt.name, &prompt.dir, 4123).unwrap();
        assert!(msg.contains("added proj on 4123"), "{}", msg);

        let raw = std::fs::read_to_string(&cfg).unwrap();
        assert!(raw.contains("[services.proj]"), "{}", raw);
        assert!(raw.contains("proj.localhost"), "{}", raw);
        assert!(raw.contains("port = 4123"), "{}", raw);

        assert!(prepare_add(&cfg, &dir.join("proj")).is_err());
        assert!(prepare_add(&cfg, &dir.join("empty")).is_err());
        assert!(commit_add(&cfg, &prompt.name, &prompt.dir, 4123).is_err());
        assert!(commit_add(&cfg, &prompt.name, &prompt.dir, 0).is_err());
    }

    #[test]
    fn tail_fit_keeps_the_end_of_a_long_path() {
        assert_eq!(tail_fit("/a/b", 20), "/a/b");
        let long = "/Users/admin/Documents/platform-eng/bookmark-keeper";
        let cut = tail_fit(long, 24);
        use unicode_width::UnicodeWidthStr;
        assert_eq!(cut.width(), 24);
        assert!(cut.starts_with('\u{2026}'), "{}", cut);
        assert!(cut.ends_with("bookmark-keeper"), "{}", cut);
        assert_eq!(tail_fit("\u{65e5}\u{672c}\u{8a9e}", 3), "\u{2026}\u{8a9e}");
        assert_eq!(tail_fit("\u{65e5}\u{672c}\u{8a9e}", 2), "\u{2026}");
    }

    #[test]
    fn log_window_follows_tail_then_scrolls_back() {
        assert_eq!(log_window(300, 0, 20), (280, 300));
        assert_eq!(log_window(300, 19, 20), (261, 281));
        assert_eq!(log_window(300, 299, 20), (0, 1));
        assert_eq!(log_window(10, 0, 20), (0, 10));
        assert_eq!(log_window(0, 0, 20), (0, 0));
    }

    #[test]
    fn wrap_splits_on_words_and_hard_breaks() {
        assert_eq!(wrap_text("hello world", 7), vec!["hello", "world"]);
        assert_eq!(wrap_text("abcdefgh", 3), vec!["abc", "def", "gh"]);
        assert_eq!(wrap_text("short", 20), vec!["short"]);
        assert_eq!(wrap_text("", 5), vec![""]);
        assert_eq!(wrap_text("a b c d", 3), vec!["a b", "c d"]);
        assert_eq!(
            wrap_text("\u{65e5}\u{672c}\u{8a9e}\u{30c6}", 3),
            vec!["\u{65e5}", "\u{672c}", "\u{8a9e}", "\u{30c6}"]
        );
    }

    #[test]
    fn log_lines_tint_by_severity() {
        assert_eq!(
            log_style(" ERROR failed to bind").fg,
            Some(Color::Indexed(203))
        );
        assert_eq!(log_style("warning: deprecated").fg, Some(Color::Indexed(179)));
        assert_eq!(log_style("ready in 820ms").fg, Some(Color::Indexed(114)));
        assert_eq!(log_style("plain output").fg, Some(Color::Indexed(250)));
    }
}

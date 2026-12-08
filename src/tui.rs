use std::collections::{BTreeMap, BTreeSet};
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
    widgets::{Block, BorderType, Borders, Paragraph, Wrap},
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

    fn refresh(&mut self) {
        self.infos.clear();
        for svc in &self.services {
            self.infos.insert(svc.name.clone(), proc::status(svc));
        }
        if let Some(svc) = self.selected() {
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
        if let Err(e) = terminal.draw(|f| draw(f, &app)) {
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
        return false;
    }

    match key.code {
        KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => return true,
        KeyCode::Char('q') => return true,
        KeyCode::Char('j') | KeyCode::Down => {
            app.cursor += 1;
            app.clamp();
        }
        KeyCode::Char('k') | KeyCode::Up => {
            app.cursor = app.cursor.saturating_sub(1);
            app.clamp();
        }
        KeyCode::Char('g') => {
            app.cursor = 0;
        }
        KeyCode::Char('G') => {
            app.cursor = app.visible().len().saturating_sub(1);
            app.clamp();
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
        KeyCode::Char('a') => {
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
        KeyCode::Char('A') => {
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

fn draw(f: &mut Frame, app: &App) {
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
        Span::styled(" devdock ", Style::default().add_modifier(Modifier::BOLD)),
        Span::styled(
            format!(" {}/{} running", running, app.services.len()),
            Style::default().fg(Color::DarkGray),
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

    let footer = if let Some(name) = &app.confirm {
        Line::from(vec![
            Span::styled(
                format!(" remove {}?", name),
                Style::default().fg(Color::Red),
            ),
            Span::styled(
                "  y = yes   n = cancel",
                Style::default().fg(Color::DarkGray),
            ),
        ])
    } else {
        Line::from(Span::styled(
            " j/k move  s start/stop  r restart  o open  c copy  d remove  a/A shown  / filter  q quit",
            Style::default().fg(Color::DarkGray),
        ))
    };
    f.render_widget(Paragraph::new(footer), chunks[3]);
}

fn list_width(total: u16) -> u16 {
    if total < 90 {
        (total / 2).max(26)
    } else {
        44
    }
}

fn draw_list(f: &mut Frame, app: &App, area: Rect) {
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(Color::Indexed(238)));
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
                .bg(Color::Indexed(236))
                .fg(Color::Indexed(229))
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(Color::Indexed(252))
        };

        let mut spans = vec![
            Span::raw(" "),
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

fn draw_log(f: &mut Frame, app: &App, area: Rect) {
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
        Some(i) => Line::from(vec![
            Span::styled(
                format!(" {} ", svc.name),
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                if svc.group.is_empty() {
                    format!("{} · {} ", i.label(), svc.url)
                } else {
                    format!("{} · {} · {} ", svc.group, i.label(), svc.url)
                },
                Style::default().fg(Color::DarkGray),
            ),
        ]),
        None => Line::from(Span::styled(
            format!(" {} ", svc.name),
            Style::default().add_modifier(Modifier::BOLD),
        )),
    };

    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(Color::Indexed(238)))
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

    let start = source.len().saturating_sub(room);
    for raw in &source[start..] {
        let clean = strip_ansi(raw);
        let trimmed = truncate(&clean, width);
        let style = if app.logs.is_empty() {
            Style::default().fg(Color::DarkGray)
        } else {
            Style::default()
        };
        lines.push(Line::from(Span::styled(trimmed, style)));
    }

    f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner);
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

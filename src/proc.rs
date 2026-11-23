use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::net::{TcpStream, ToSocketAddrs};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use crate::config::{self, Resolved};
use crate::discover::{adapter_args, adapter_env};
use crate::platform;

#[derive(Serialize, Deserialize, Clone)]
pub struct State {
    pub name: String,
    pub pid: i32,
    pub pgid: i32,
    pub port: i64,
    pub dir: String,
    pub started_at: String,
}

#[derive(Clone)]
pub struct Info {
    pub listening: bool,
    pub owned: bool,
    pub pid: i32,
    pub owner_pid: i32,
    pub owner_name: String,
}

impl Info {
    pub fn label(&self) -> &'static str {
        if self.owned && self.listening {
            "running"
        } else if self.owned {
            "starting"
        } else if self.listening {
            "held"
        } else {
            "stopped"
        }
    }
}

pub fn slug(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for c in name.chars() {
        if c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.' {
            out.push(c);
        } else {
            out.push('-');
        }
    }
    if out.is_empty() {
        "service".to_string()
    } else {
        out
    }
}

pub fn state_path(name: &str) -> PathBuf {
    config::state_dir().join(format!("{}.json", slug(name)))
}

pub fn read_state(name: &str) -> Option<State> {
    let raw = fs::read_to_string(state_path(name)).ok()?;
    let st: State = serde_json::from_str(&raw).ok()?;
    if st.pid <= 0 {
        return None;
    }
    Some(st)
}

pub fn write_state(st: &State) -> Result<(), String> {
    let dir = config::state_dir();
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let body = serde_json::to_string_pretty(st).map_err(|e| e.to_string())?;
    fs::write(state_path(&st.name), body).map_err(|e| e.to_string())
}

pub fn clear_state(name: &str) {
    let _ = fs::remove_file(state_path(name));
}

pub fn alive(pid: i32) -> bool {
    if pid <= 0 {
        return false;
    }
    unsafe { libc::kill(pid, 0) == 0 }
}

fn connect_ok(addr: String) -> bool {
    if let Ok(addrs) = addr.to_socket_addrs() {
        for a in addrs {
            if TcpStream::connect_timeout(&a, Duration::from_millis(200)).is_ok() {
                return true;
            }
        }
    }
    false
}

pub fn listening(host: &str, port: i64) -> bool {
    if port <= 0 {
        return false;
    }
    let mut targets: Vec<String> = Vec::new();
    if !host.is_empty() && host != "0.0.0.0" && host != "::" {
        targets.push(format!("{}:{}", host, port));
    }
    targets.push(format!("127.0.0.1:{}", port));
    targets.push(format!("[::1]:{}", port));
    targets.into_iter().any(connect_ok)
}

pub fn owner(port: i64) -> (i32, String) {
    platform::port_owner(port)
}

pub fn status(svc: &Resolved) -> Info {
    let mut info = Info {
        listening: listening(&svc.host, svc.port),
        owned: false,
        pid: 0,
        owner_pid: 0,
        owner_name: String::new(),
    };

    if let Some(st) = read_state(&svc.name) {
        if alive(st.pid) {
            info.owned = true;
            info.pid = st.pid;
            if !info.listening {
                let (pid, name) = owner(svc.port);
                if pid != 0 && pid != st.pid {
                    info.listening = true;
                    info.owned = false;
                    info.owner_pid = pid;
                    info.owner_name = name;
                }
            }
            return info;
        }
        clear_state(&svc.name);
    }

    if info.listening {
        let (pid, name) = owner(svc.port);
        if pid != 0 {
            info.owner_pid = pid;
            info.owner_name = name;
        }
    }
    info
}

pub fn log_tail(path: &str, n: usize) -> Vec<String> {
    let raw = match fs::read_to_string(path) {
        Ok(r) => r,
        Err(_) => return Vec::new(),
    };
    let trimmed = raw.trim_end_matches('\n');
    if trimmed.is_empty() {
        return Vec::new();
    }
    let mut lines: Vec<String> = trimmed.split('\n').map(|s| s.to_string()).collect();
    if lines.len() > n {
        lines = lines.split_off(lines.len() - n);
    }
    lines
}

fn shell_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

fn build_command(svc: &Resolved, with_tui: bool) -> Option<Command> {
    let args = adapter_args(svc, with_tui);

    if svc.shell.is_empty() {
        let parts: Vec<&str> = svc.command.split_whitespace().collect();
        if parts.is_empty() {
            return None;
        }
        let mut cmd = Command::new(parts[0]);
        if parts.len() > 1 {
            cmd.args(&parts[1..]);
        }
        cmd.args(&args);
        cmd.current_dir(&svc.dir);
        return Some(cmd);
    }

    let mut argv: Vec<String> = vec![svc.command.clone()];
    argv.extend(args);
    let script = format!("cd {} && exec {}", shell_quote(&svc.dir), argv.join(" "));
    let mut cmd = Command::new(&svc.shell[0]);
    cmd.arg("-lc").arg(script).current_dir(&svc.dir);
    Some(cmd)
}

fn apply_env(cmd: &mut Command, svc: &Resolved) {
    let mut merged: BTreeMap<String, String> = BTreeMap::new();
    for (k, v) in svc.env.iter() {
        merged.insert(k.clone(), v.clone());
    }
    for (k, v) in adapter_env(svc) {
        merged.entry(k).or_insert(v);
    }
    merged.insert("NUXT_PORT".to_string(), svc.port.to_string());
    for (k, v) in merged {
        cmd.env(k, v);
    }
}

pub fn start(svc: &Resolved, with_tui: bool, timeout: Duration) -> Result<(), String> {
    let info = status(svc);
    if info.owned {
        return Err(format!(
            "{} is already {} on port {}",
            svc.name,
            info.label(),
            svc.port
        ));
    }
    let (holder, holder_name) = owner(svc.port);
    if holder != 0 {
        let who = if holder_name.is_empty() {
            "another process".to_string()
        } else {
            holder_name
        };
        return Err(format!(
            "port {} held by {} (PID {}), not starting {}",
            svc.port, who, holder, svc.name
        ));
    }
    if !Path::new(&svc.dir).is_dir() {
        return Err(format!("{}: dir not found: {}", svc.name, svc.dir));
    }

    if let Some(parent) = Path::new(&svc.log_path).parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let mut log = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&svc.log_path)
        .map_err(|e| e.to_string())?;
    let stamp = chrono::Local::now().to_rfc3339();
    let _ = writeln!(
        log,
        "\n=== {} start {} (adapter {}, port {}) ===",
        svc.name, stamp, svc.adapter, svc.port
    );

    let mut cmd = match build_command(svc, with_tui) {
        Some(c) => c,
        None => return Err(format!("{}: command is empty", svc.name)),
    };

    let out = log.try_clone().map_err(|e| e.to_string())?;
    let err = log.try_clone().map_err(|e| e.to_string())?;
    cmd.stdout(out)
        .stderr(err)
        .stdin(std::process::Stdio::null());
    apply_env(&mut cmd, svc);
    cmd.process_group(0);

    let mut child = cmd.spawn().map_err(|e| e.to_string())?;
    let pid = child.id() as i32;

    let st = State {
        name: svc.name.clone(),
        pid,
        pgid: pid,
        port: svc.port,
        dir: svc.dir.clone(),
        started_at: stamp,
    };
    if let Err(e) = write_state(&st) {
        kill_group(pid);
        return Err(e);
    }

    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if listening(&svc.host, svc.port) {
            return Ok(());
        }
        match child.try_wait() {
            Ok(Some(_)) => {
                clear_state(&svc.name);
                let tail = log_tail(&svc.log_path, 12);
                if tail.is_empty() {
                    return Err(format!(
                        "{} exited before binding port {}",
                        svc.name, svc.port
                    ));
                }
                return Err(format!(
                    "{} exited before binding port {}\n{}",
                    svc.name,
                    svc.port,
                    tail.join("\n")
                ));
            }
            Ok(None) => {}
            Err(_) => {}
        }
        std::thread::sleep(Duration::from_millis(200));
    }

    kill_group(pid);
    clear_state(&svc.name);
    Err(format!(
        "{} did not bind port {} within {}s",
        svc.name,
        svc.port,
        timeout.as_secs()
    ))
}

fn kill_group(pgid: i32) {
    if pgid <= 0 {
        return;
    }
    unsafe {
        libc::kill(-pgid, libc::SIGTERM);
    }
}

pub fn stop(svc: &Resolved, timeout: Duration) -> Result<(), String> {
    let st = match read_state(&svc.name) {
        Some(s) if alive(s.pid) => s,
        _ => {
            clear_state(&svc.name);
            let (pid, name) = owner(svc.port);
            if pid != 0 {
                let who = if name.is_empty() {
                    "another process".to_string()
                } else {
                    name
                };
                return Err(format!(
                    "port {} held by {} (PID {}), not by devdock — refusing to kill it",
                    svc.port, who, pid
                ));
            }
            return Err(format!("{} is not running", svc.name));
        }
    };

    let pgid = if st.pgid > 0 { st.pgid } else { st.pid };
    unsafe {
        libc::kill(-pgid, libc::SIGTERM);
    }

    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if !alive(st.pid) && !listening(&svc.host, svc.port) {
            clear_state(&svc.name);
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(150));
    }

    unsafe {
        libc::kill(-pgid, libc::SIGKILL);
    }
    for _ in 0..20 {
        if !alive(st.pid) && !listening(&svc.host, svc.port) {
            clear_state(&svc.name);
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(100));
    }

    Err(format!("{} (PID {}) did not die", svc.name, st.pid))
}

pub fn restart(svc: &Resolved, with_tui: bool) -> Result<(), String> {
    if status(svc).owned {
        stop(svc, Duration::from_secs(10))?;
    }
    start(svc, with_tui, Duration::from_secs(25))
}

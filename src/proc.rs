use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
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
    #[serde(default)]
    pub start_marker: String,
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
    let mut targets: Vec<String> = vec![format!("127.0.0.1:{}", port), format!("[::1]:{}", port)];
    if !host.is_empty() && host != "0.0.0.0" && host != "::" {
        targets.push(format!("{}:{}", host, port));
    }
    targets.into_iter().any(connect_ok)
}

pub fn owner(port: i64) -> (i32, String) {
    platform::port_owner(port)
}

fn marker_ok(st: &State) -> bool {
    if st.start_marker.is_empty() {
        return true;
    }
    let fresh = chrono::DateTime::parse_from_rfc3339(&st.started_at)
        .map(|t| (chrono::Local::now() - t.with_timezone(&chrono::Local)).num_seconds() < 3)
        .unwrap_or(false);
    if fresh {
        return true;
    }
    platform::proc_start_marker(st.pid).as_deref() == Some(st.start_marker.as_str())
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
            if !info.listening && !marker_ok(&st) {
                clear_state(&svc.name);
            } else {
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
        } else {
            clear_state(&svc.name);
        }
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

fn build_command(svc: &Resolved, with_tui: bool, path: Option<&str>) -> Option<Command> {
    let args = adapter_args(svc, with_tui);
    let command = resolve_command(svc, path);

    if svc.shell.is_empty() {
        let parts: Vec<&str> = command.split_whitespace().collect();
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

    let mut argv: Vec<String> = vec![command];
    argv.extend(args);
    let script = format!("cd {} && exec {}", shell_quote(&svc.dir), argv.join(" "));
    let mut cmd = Command::new(&svc.shell[0]);
    cmd.arg("-lc").arg(script).current_dir(&svc.dir);
    Some(cmd)
}

fn effective_path(svc: &Resolved) -> Option<String> {
    if let Some(p) = svc.env.get("PATH") {
        if !p.is_empty() {
            return Some(p.clone());
        }
    }
    shell_path(&env_shell(svc))
}

fn which(bin: &str, path: Option<&str>) -> bool {
    let dirs = match path {
        Some(p) => p.to_string(),
        None => std::env::var("PATH").unwrap_or_default(),
    };
    dirs.split(':')
        .filter(|d| !d.is_empty())
        .any(|d| match fs::metadata(Path::new(d).join(bin)) {
            Ok(md) => md.is_file() && md.permissions().mode() & 0o111 != 0,
            Err(_) => false,
        })
}

fn project_pm(dir: &str) -> String {
    let manifest = Path::new(dir).join("package.json");
    if let Ok(raw) = fs::read_to_string(&manifest) {
        if let Ok(json) = serde_json::from_str::<serde_json::Value>(&raw) {
            if let Some(spec) = json.get("packageManager").and_then(|v| v.as_str()) {
                let name = spec.split('@').next().unwrap_or("").trim();
                if !name.is_empty() {
                    return name.to_string();
                }
            }
        }
    }
    let locks = [
        ("bun.lockb", "bun"),
        ("bun.lock", "bun"),
        ("pnpm-lock.yaml", "pnpm"),
        ("yarn.lock", "yarn"),
        ("package-lock.json", "npm"),
    ];
    for (file, pm) in locks {
        if Path::new(dir).join(file).is_file() {
            return pm.to_string();
        }
    }
    "yarn".to_string()
}

fn runner_command(pm: &str, path: Option<&str>) -> String {
    let corepack_able = matches!(pm, "yarn" | "pnpm" | "npm");
    let runner = if which(pm, path) {
        pm.to_string()
    } else if corepack_able && which("corepack", path) {
        format!("corepack {}", pm)
    } else {
        pm.to_string()
    };
    format!("{} run dev", runner)
}

fn resolve_command(svc: &Resolved, path: Option<&str>) -> String {
    if svc.command != config::DEFAULT_COMMAND {
        return svc.command.clone();
    }
    runner_command(&project_pm(&svc.dir), path)
}

const PATH_MARK: &str = "__DEVDOCK_PATH__";

fn env_shell(svc: &Resolved) -> String {
    if let Some(first) = svc.shell.first() {
        if !first.is_empty() {
            return first.clone();
        }
    }
    match std::env::var("SHELL") {
        Ok(s) if !s.is_empty() => s,
        _ => "/bin/sh".to_string(),
    }
}

fn shell_path_once(shell: &str, flag: &str) -> Option<String> {
    let script = format!("printf '{0}%s{0}' \"$PATH\"", PATH_MARK);
    let mut child = Command::new(shell)
        .args([flag, &script])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    return None;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(_) => return None,
        }
    }
    let mut buf = String::new();
    child.stdout.take()?.read_to_string(&mut buf).ok()?;
    let start = buf.find(PATH_MARK)? + PATH_MARK.len();
    let rest = &buf[start..];
    let end = rest.find(PATH_MARK)?;
    let path = rest[..end].trim().to_string();
    if path.is_empty() {
        None
    } else {
        Some(path)
    }
}

fn path_cache_file() -> PathBuf {
    config::state_dir().join("shell_path.txt")
}

fn cached_shell_path() -> Option<String> {
    let raw = fs::read_to_string(path_cache_file()).ok()?;
    let path = raw.trim().to_string();
    if path.is_empty() {
        None
    } else {
        Some(path)
    }
}

fn shell_path(shell: &str) -> Option<String> {
    let live = shell_path_once(shell, "-ilc").or_else(|| shell_path_once(shell, "-lc"));
    if let Some(path) = &live {
        let file = path_cache_file();
        if let Some(parent) = file.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let _ = fs::write(&file, path);
        return Some(path.clone());
    }
    cached_shell_path()
}

fn not_found_hint(tail: &[String], path: Option<&str>) -> Option<String> {
    if !tail.iter().any(|l| l.contains("command not found")) {
        return None;
    }
    let resolved = path.unwrap_or("<inherited from devdock>");
    Some(format!(
        "devdock: a command was not found on PATH: {}\nfix: pin env = {{ PATH = '...' }} for this service in config.toml",
        resolved
    ))
}

fn apply_env(cmd: &mut Command, svc: &Resolved, path: Option<&str>) {
    let mut merged: BTreeMap<String, String> = BTreeMap::new();
    for (k, v) in svc.env.iter() {
        merged.insert(k.clone(), v.clone());
    }
    for (k, v) in adapter_env(svc) {
        merged.entry(k).or_insert(v);
    }
    if !merged.contains_key("PATH") {
        if let Some(p) = path {
            merged.insert("PATH".to_string(), p.to_string());
        }
    }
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
    if let Ok(md) = fs::metadata(&svc.log_path) {
        if md.len() >= svc.log_max {
            let _ = fs::rename(&svc.log_path, format!("{}.1", svc.log_path));
        }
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

    let path = effective_path(svc);
    let mut cmd = match build_command(svc, with_tui, path.as_deref()) {
        Some(c) => c,
        None => return Err(format!("{}: command is empty", svc.name)),
    };

    let out = log.try_clone().map_err(|e| e.to_string())?;
    let err = log.try_clone().map_err(|e| e.to_string())?;
    cmd.stdout(out)
        .stderr(err)
        .stdin(std::process::Stdio::null());
    apply_env(&mut cmd, svc, path.as_deref());
    cmd.process_group(0);

    let mut child = cmd.spawn().map_err(|e| e.to_string())?;
    let pid = child.id() as i32;
    let exited = Arc::new(AtomicBool::new(false));
    let exited_flag = exited.clone();
    std::thread::spawn(move || {
        let _ = child.wait();
        exited_flag.store(true, Ordering::SeqCst);
    });

    let st = State {
        name: svc.name.clone(),
        pid,
        pgid: pid,
        port: svc.port,
        dir: svc.dir.clone(),
        started_at: stamp,
        start_marker: platform::proc_start_marker(pid).unwrap_or_default(),
    };
    if let Err(e) = write_state(&st) {
        kill_group(pid);
        return Err(e);
    }

    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if listening(&svc.host, svc.port) {
            if !svc.url.is_empty() {
                let _ = platform::copy(&svc.url);
            }
            return Ok(());
        }
        if exited.load(Ordering::SeqCst) {
            clear_state(&svc.name);
            let tail = log_tail(&svc.log_path, 12);
            if tail.is_empty() {
                return Err(format!(
                    "{} exited before binding port {}",
                    svc.name, svc.port
                ));
            }
            let mut lines = vec![format!(
                "{} exited before binding port {}",
                svc.name, svc.port
            )];
            lines.extend(tail.iter().cloned());
            if let Some(hint) = not_found_hint(&tail, path.as_deref()) {
                lines.push(hint);
            }
            return Err(lines.join("\n"));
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
    if !marker_ok(&st) {
        clear_state(&svc.name);
        return Err(format!(
            "{}: PID {} is a different process now (stale state), cleared — nothing killed",
            svc.name, st.pid
        ));
    }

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

#[cfg(test)]
mod tests {
    use super::*;

    fn tmpdir(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("devdock-test-{}-{}", name, std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn fake_bin(dir: &Path, name: &str) {
        let path = dir.join(name);
        fs::write(&path, "#!/bin/sh\n").unwrap();
        let mut perm = fs::metadata(&path).unwrap().permissions();
        perm.set_mode(0o755);
        fs::set_permissions(&path, perm).unwrap();
    }

    #[test]
    fn pm_from_package_manager_field() {
        let dir = tmpdir("pm-field");
        fs::write(
            dir.join("package.json"),
            r#"{"packageManager":"pnpm@9.12.0"}"#,
        )
        .unwrap();
        assert_eq!(project_pm(dir.to_str().unwrap()), "pnpm");
    }

    #[test]
    fn pm_from_lockfile() {
        let dir = tmpdir("pm-lock");
        fs::write(dir.join("bun.lockb"), "").unwrap();
        assert_eq!(project_pm(dir.to_str().unwrap()), "bun");
    }

    #[test]
    fn pm_defaults_to_yarn() {
        let dir = tmpdir("pm-default");
        assert_eq!(project_pm(dir.to_str().unwrap()), "yarn");
    }

    #[test]
    fn runner_prefers_binary_on_path() {
        let dir = tmpdir("runner-bin");
        fake_bin(&dir, "yarn");
        assert_eq!(runner_command("yarn", dir.to_str()), "yarn run dev");
    }

    #[test]
    fn runner_falls_back_to_corepack() {
        let dir = tmpdir("runner-corepack");
        fake_bin(&dir, "corepack");
        assert_eq!(
            runner_command("yarn", dir.to_str()),
            "corepack yarn run dev"
        );
        assert_eq!(
            runner_command("pnpm", dir.to_str()),
            "corepack pnpm run dev"
        );
    }

    #[test]
    fn runner_leaves_bun_bare() {
        let dir = tmpdir("runner-bun");
        fake_bin(&dir, "corepack");
        assert_eq!(runner_command("bun", dir.to_str()), "bun run dev");
    }

    fn fake_shell(dir: &Path) -> String {
        let path = dir.join("fakesh");
        let body = format!(
            "#!/bin/sh\ncase \"$1\" in\n  -ilc) exit 1 ;;\n  -lc) printf '{0}/usr/bin{0}' ;;\nesac\n",
            PATH_MARK
        );
        fs::write(&path, body).unwrap();
        let mut perm = fs::metadata(&path).unwrap().permissions();
        perm.set_mode(0o755);
        fs::set_permissions(&path, perm).unwrap();
        path.to_str().unwrap().to_string()
    }

    #[test]
    fn shell_path_retries_non_interactive() {
        let dir = tmpdir("shell-retry");
        let shell = fake_shell(&dir);
        assert!(shell_path_once(&shell, "-ilc").is_none());
        assert_eq!(
            shell_path_once(&shell, "-lc").as_deref(),
            Some("/usr/bin")
        );
    }

    #[test]
    fn hint_only_on_command_not_found() {
        let tail = vec!["zsh:1: command not found: yarn".to_string()];
        let hint = not_found_hint(&tail, Some("/usr/bin:/bin")).unwrap();
        assert!(hint.contains("/usr/bin:/bin"));
        assert!(not_found_hint(&["listening on 3000".to_string()], None).is_none());
    }
}

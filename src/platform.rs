use std::io::Write;
use std::process::{Command, Stdio};

fn which(bin: &str) -> Option<String> {
    let path = std::env::var("PATH").unwrap_or_default();
    for dir in path.split(':') {
        if dir.is_empty() {
            continue;
        }
        let candidate = format!("{}/{}", dir, bin);
        if std::path::Path::new(&candidate).is_file() {
            return Some(candidate);
        }
    }
    None
}

pub fn open(target: &str) -> Result<(), String> {
    let candidates: Vec<&str> = if cfg!(target_os = "macos") {
        vec!["open"]
    } else if cfg!(target_os = "windows") {
        vec!["rundll32"]
    } else {
        vec!["xdg-open", "open"]
    };
    for bin in candidates {
        if which(bin).is_some() {
            Command::new(bin)
                .arg(target)
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .map_err(|e| e.to_string())?;
            return Ok(());
        }
    }
    Err("no opener found (xdg-open)".to_string())
}

pub fn copy(text: &str) -> Result<(), String> {
    let candidates: Vec<&str> = vec!["pbcopy", "wl-copy", "xclip"];
    for bin in candidates {
        if which(bin).is_none() {
            continue;
        }
        let mut cmd = Command::new(bin);
        if bin == "xclip" {
            cmd.args(["-selection", "clipboard"]);
        }
        let mut child = cmd
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| e.to_string())?;
        if let Some(stdin) = child.stdin.as_mut() {
            stdin
                .write_all(text.as_bytes())
                .map_err(|e| e.to_string())?;
        }
        drop(child.stdin.take());
        child.wait().map_err(|e| e.to_string())?;
        return Ok(());
    }
    Err("no clipboard tool found (pbcopy/wl-copy/xclip)".to_string())
}

pub fn port_owner(port: i64) -> (i32, String) {
    let port_str = port.to_string();

    if which("lsof").is_some() {
        if let Ok(out) = Command::new("lsof")
            .args([
                "-nP",
                "-Fpc",
                &format!("-iTCP:{}", port_str),
                "-sTCP:LISTEN",
            ])
            .output()
        {
            if let Ok(text) = String::from_utf8(out.stdout) {
                let parsed = parse_lsof(&text);
                if parsed.0 != 0 {
                    return parsed;
                }
            }
        }
    }

    if which("ss").is_some() {
        if let Ok(out) = Command::new("ss")
            .args(["-ltnpH", &format!("sport = :{}", port_str)])
            .output()
        {
            if let Ok(text) = String::from_utf8(out.stdout) {
                let parsed = parse_ss(&text);
                if parsed.0 != 0 {
                    return parsed;
                }
            }
        }
    }

    if cfg!(target_os = "windows") {
        if let Ok(out) = Command::new("netstat").args(["-ano", "-p", "TCP"]).output() {
            if let Ok(text) = String::from_utf8(out.stdout) {
                if let Some(found) = parse_netstat(&text, &port_str) {
                    return found;
                }
            }
        }
    }

    (0, String::new())
}

fn parse_lsof(text: &str) -> (i32, String) {
    let mut pid = 0;
    let mut name = String::new();
    for line in text.lines() {
        if line.len() < 2 {
            continue;
        }
        let (tag, rest) = line.split_at(1);
        match tag {
            "p" => {
                if pid == 0 {
                    if let Ok(n) = rest.parse::<i32>() {
                        pid = n;
                    }
                }
            }
            "c" if name.is_empty() => {
                name = rest.to_string();
            }
            _ => {}
        }
    }
    (pid, name)
}

fn parse_ss(text: &str) -> (i32, String) {
    for line in text.lines() {
        let idx = match line.find("users:(") {
            Some(i) => i,
            None => continue,
        };
        let rest = &line[idx..];
        let pid_idx = match rest.find("pid=") {
            Some(i) => i,
            None => continue,
        };
        let after = &rest[pid_idx + 4..];
        let digits: String = after.chars().take_while(|c| c.is_ascii_digit()).collect();
        let pid: i32 = match digits.parse() {
            Ok(p) => p,
            Err(_) => continue,
        };
        let mut name = String::new();
        if let Some(start) = after.find("((\"") {
            let tail = &after[start + 3..];
            if let Some(end) = tail.find('"') {
                name = tail[..end].to_string();
            }
        }
        return (pid, name);
    }
    (0, String::new())
}

fn parse_netstat(text: &str, port: &str) -> Option<(i32, String)> {
    for line in text.lines() {
        let fields: Vec<&str> = line.split_whitespace().collect();
        if fields.len() < 5 {
            continue;
        }
        if !fields[1].ends_with(&format!(":{}", port)) {
            continue;
        }
        if !fields[3].eq_ignore_ascii_case("LISTENING") {
            continue;
        }
        if let Ok(pid) = fields[4].parse::<i32>() {
            return Some((pid, String::new()));
        }
    }
    None
}

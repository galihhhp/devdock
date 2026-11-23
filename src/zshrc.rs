use std::fs;
use std::path::Path;

use crate::config::{self, Config, Service};

pub struct ZshEntry {
    pub folder: String,
    pub host: String,
    pub port: i64,
}

fn parse_entry(folder: &str, value: &str) -> Option<ZshEntry> {
    let idx = value.rfind(':')?;
    if idx < 1 {
        return None;
    }
    let host = value[..idx].trim().to_string();
    let port: i64 = value[idx + 1..].trim().parse().ok()?;
    if !(1..=65535).contains(&port) {
        return None;
    }
    let folder = folder.trim().to_string();
    if folder.is_empty() || host.is_empty() {
        return None;
    }
    Some(ZshEntry { folder, host, port })
}

pub fn parse_zshrc(path: &Path) -> Result<Vec<ZshEntry>, String> {
    let raw = fs::read_to_string(path).map_err(|e| e.to_string())?;
    let mut entries: Vec<ZshEntry> = Vec::new();
    let mut in_block = false;

    for line in raw.lines() {
        let trimmed = line.trim();

        if !in_block {
            if trimmed.contains("DEV_PROJECTS=(") {
                in_block = true;
                continue;
            }
            if let Some(rest) = trimmed.strip_prefix("DEV_PROJECTS[") {
                if let Some(close) = rest.find("]=") {
                    let folder = &rest[..close];
                    let value = &rest[close + 2..];
                    if let Some(e) = parse_entry(folder, value.trim()) {
                        entries.push(e);
                    }
                }
            }
            continue;
        }

        if trimmed == ")" {
            in_block = false;
            continue;
        }
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }

        let fields: Vec<&str> = trimmed.split_whitespace().collect();
        if fields.len() < 2 {
            continue;
        }
        if let Some(e) = parse_entry(fields[0], fields[1]) {
            entries.push(e);
        }
    }

    entries.sort_by_key(|e| e.port);
    Ok(entries)
}

pub fn import_zshrc(
    zshrc: &Path,
    config_path: &Path,
    base_dir: &str,
    force: bool,
) -> Result<usize, String> {
    if !force && config_path.exists() {
        return Err(format!(
            "{} already exists (use --force to overwrite)",
            config_path.to_string_lossy()
        ));
    }

    let entries = parse_zshrc(zshrc)?;
    if entries.is_empty() {
        return Err(format!(
            "no DEV_PROJECTS entries found in {}",
            zshrc.to_string_lossy()
        ));
    }

    let base = config::expand(base_dir);

    let mut cfg = Config::default();
    for e in &entries {
        let svc = Service {
            dir: Path::new(&base)
                .join(&e.folder)
                .to_string_lossy()
                .to_string(),
            host: e.host.clone(),
            port: Some(e.port),
            ..Service::default()
        };
        cfg.services.insert(e.folder.clone(), svc);
    }

    config::save(config_path, &mut cfg)?;
    Ok(entries.len())
}

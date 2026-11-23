use std::fs;
use std::path::Path;
use std::time::Duration;

use crate::config::{self, Resolved};
use crate::proc;

fn entry_key(cfg: &config::Config, name: &str) -> Option<String> {
    if cfg.services.contains_key(name) {
        return Some(name.to_string());
    }
    for (key, svc) in cfg.services.iter() {
        if svc.name == name {
            return Some(key.clone());
        }
    }
    None
}

pub fn remove(cfg_path: &Path, svc: &Resolved) -> Result<String, String> {
    let mut cfg = config::load(cfg_path)?;
    let mut note = String::new();

    if proc::status(svc).owned {
        proc::stop(svc, Duration::from_secs(10))?;
        note.push_str("stopped, ");
    }

    if svc.source == "config" {
        let key = match entry_key(&cfg, &svc.name) {
            Some(k) => k,
            None => {
                return Err(format!(
                    "{} not found in {}",
                    svc.name,
                    cfg_path.to_string_lossy()
                ))
            }
        };
        cfg.services.remove(&key);
        config::save(cfg_path, &mut cfg)?;
        note.push_str("removed from machine config");
        return Ok(note);
    }

    fs::remove_file(&svc.source).map_err(|e| e.to_string())?;
    note.push_str(&format!("deleted {}", config::compact(&svc.source)));

    if let Some(key) = entry_key(&cfg, &svc.name) {
        cfg.services.remove(&key);
        config::save(cfg_path, &mut cfg)?;
        note.push_str(", removed from machine config");
    }
    Ok(note)
}

pub fn set_port(cfg_path: &Path, svc: &Resolved, port: i64) -> Result<String, String> {
    if !(1..=65535).contains(&port) {
        return Err(format!("port {} out of range 1-65535", port));
    }

    if svc.source == "config" {
        let mut cfg = config::load(cfg_path)?;
        let key = match entry_key(&cfg, &svc.name) {
            Some(k) => k,
            None => {
                return Err(format!(
                    "{} not found in {}",
                    svc.name,
                    cfg_path.to_string_lossy()
                ))
            }
        };
        let mut entry = cfg.services.get(&key).cloned().unwrap_or_default();
        entry.port = Some(port);
        cfg.services.insert(key, entry);
        config::save(cfg_path, &mut cfg)?;
        return Ok(config::compact(&cfg_path.to_string_lossy()));
    }

    let dir = Path::new(&svc.source)
        .parent()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_else(|| svc.dir.clone());
    let mut project = config::load_project(&dir)?;
    project.port = Some(port);
    project.dir = String::new();
    config::write_project(&dir, &project, true)?;
    Ok(config::compact(&svc.source))
}

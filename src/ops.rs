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
    let cfg = config::load(cfg_path)?;
    let mut note = String::new();

    if proc::status(svc).owned {
        proc::stop(svc, Duration::from_secs(10))?;
        note.push_str("stopped, ");
    }

    if svc.source == "config" {
        let key = entry_key(&cfg, &svc.name)
            .ok_or_else(|| format!("{} not found in {}", svc.name, cfg_path.to_string_lossy()))?;
        config::drop_service(cfg_path, &key)?;
        note.push_str("removed from machine config");
        return Ok(note);
    }

    fs::remove_file(&svc.source).map_err(|e| e.to_string())?;
    note.push_str(&format!("deleted {}", config::compact(&svc.source)));

    if let Some(key) = entry_key(&cfg, &svc.name) {
        config::drop_service(cfg_path, &key)?;
        note.push_str(", removed from machine config");
    }
    Ok(note)
}

pub fn set_port(cfg_path: &Path, svc: &Resolved, port: i64) -> Result<String, String> {
    if !(1..=65535).contains(&port) {
        return Err(format!("port {} out of range 1-65535", port));
    }

    let cfg = config::load(cfg_path)?;

    if svc.source == "config" {
        let key = entry_key(&cfg, &svc.name)
            .ok_or_else(|| format!("{} not found in {}", svc.name, cfg_path.to_string_lossy()))?;
        config::set_service_port(cfg_path, &key, port)?;
        return Ok(config::compact(&cfg_path.to_string_lossy()));
    }

    config::set_project_port(Path::new(&svc.source), port)?;
    Ok(config::compact(&svc.source))
}

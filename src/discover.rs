use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use crate::config::{self, Config, Report, Resolved, Service, PROJECT_FILE};

pub struct AdapterSpec {
    pub args: Vec<&'static str>,
    pub strict_flag: Option<&'static str>,
    pub no_tui_flag: Option<&'static str>,
    pub extra_no_tui: Vec<&'static str>,
    pub port_env: Vec<&'static str>,
}

fn spec(name: &str) -> AdapterSpec {
    match name {
        "nuxt" => AdapterSpec {
            args: vec!["--host", "{host}", "--port", "{port}"],
            strict_flag: Some("--strictPort"),
            no_tui_flag: Some("--no-tui"),
            extra_no_tui: vec!["--no-fork", "--no-takeover"],
            port_env: vec![],
        },
        "vite" => AdapterSpec {
            args: vec!["--host", "{host}", "--port", "{port}"],
            strict_flag: Some("--strictPort"),
            no_tui_flag: None,
            extra_no_tui: vec![],
            port_env: vec![],
        },
        "next" => AdapterSpec {
            args: vec!["-H", "{host}", "-p", "{port}"],
            strict_flag: None,
            no_tui_flag: None,
            extra_no_tui: vec![],
            port_env: vec![],
        },
        "angular" | "astro" | "remix" => AdapterSpec {
            args: vec!["--host", "{host}", "--port", "{port}"],
            strict_flag: None,
            no_tui_flag: None,
            extra_no_tui: vec![],
            port_env: vec![],
        },
        "cra" => AdapterSpec {
            args: vec![],
            strict_flag: None,
            no_tui_flag: None,
            extra_no_tui: vec![],
            port_env: vec!["PORT", "HOST"],
        },
        _ => AdapterSpec {
            args: vec![],
            strict_flag: None,
            no_tui_flag: None,
            extra_no_tui: vec![],
            port_env: vec!["PORT"],
        },
    }
}

pub fn adapter_args(svc: &Resolved, with_tui: bool) -> Vec<String> {
    let s = spec(&svc.adapter);
    let port = svc.port.to_string();
    let mut args: Vec<String> = Vec::new();
    for a in &s.args {
        match *a {
            "{host}" => args.push(svc.host.clone()),
            "{port}" => args.push(port.clone()),
            other => args.push(other.to_string()),
        }
    }
    if svc.strict_port {
        if let Some(flag) = s.strict_flag {
            args.push(flag.to_string());
        }
    }
    if !with_tui {
        if let Some(flag) = s.no_tui_flag {
            args.push(flag.to_string());
            for extra in &s.extra_no_tui {
                args.push(extra.to_string());
            }
        }
    }
    for a in &svc.args {
        args.push(a.clone());
    }
    args
}

pub fn adapter_env(svc: &Resolved) -> BTreeMap<String, String> {
    let s = spec(&svc.adapter);
    let mut env = BTreeMap::new();
    for key in &s.port_env {
        if *key == "HOST" {
            env.insert("HOST".to_string(), svc.host.clone());
        } else {
            env.insert(key.to_string(), svc.port.to_string());
        }
    }
    env
}

struct Builder<'a> {
    cfg: &'a Config,
    services: Vec<Resolved>,
    sources: BTreeMap<String, String>,
    warnings: Vec<String>,
    errors: Vec<String>,
}

impl<'a> Builder<'a> {
    fn add(&mut self, name: String, svc: Service, source: String) {
        if let Some(prev) = self.sources.get(&name) {
            self.warnings
                .push(format!("{}: duplicate name, keeping {}", name, prev));
            return;
        }
        if config::expand(&svc.dir).is_empty() {
            self.errors
                .push(format!("{}: no dir (set dir = \"...\")", name));
            return;
        }
        self.sources.insert(name.clone(), source.clone());
        self.services.push(self.cfg.resolve(&name, &svc, &source));
    }

    fn scan(&mut self, dir: &str) {
        if Path::new(dir).join(PROJECT_FILE).is_file() {
            self.load(dir);
        }
        let depth = self
            .cfg
            .defaults
            .as_ref()
            .map(|d| d.scan_depth())
            .unwrap_or(1);
        for child in walk_dirs(dir, depth) {
            if child.join(PROJECT_FILE).is_file() {
                self.load(&child.to_string_lossy());
            }
        }
    }

    fn load(&mut self, dir: &str) {
        match config::load_project(dir) {
            Ok(svc) => {
                let mut name = svc.name.clone();
                if name.is_empty() {
                    name = Path::new(dir)
                        .file_name()
                        .map(|s| s.to_string_lossy().to_string())
                        .unwrap_or_else(|| dir.to_string());
                }
                let source = Path::new(dir)
                    .join(PROJECT_FILE)
                    .to_string_lossy()
                    .to_string();
                self.add(name, svc, source);
            }
            Err(e) => self.errors.push(e),
        }
    }
}

pub fn build(config_path: &Path) -> Result<(Config, Report), String> {
    let cfg = config::load(config_path)?;

    let mut builder = Builder {
        cfg: &cfg,
        services: Vec::new(),
        sources: BTreeMap::new(),
        warnings: Vec::new(),
        errors: Vec::new(),
    };

    let keys: Vec<String> = cfg.services.keys().cloned().collect();
    for key in keys {
        if let Some(svc) = cfg.services.get(&key).cloned() {
            builder.add(key, svc, "config".to_string());
        }
    }

    for root in cfg.roots.clone() {
        let root_dir = config::expand(&root);
        if !Path::new(&root_dir).is_dir() {
            builder.warnings.push(format!("root not found: {}", root));
            continue;
        }
        builder.scan(&root_dir);
    }

    builder
        .services
        .sort_by(|a, b| a.port.cmp(&b.port).then(a.name.cmp(&b.name)));

    let mut rep = Report {
        services: builder.services,
        warnings: builder.warnings,
        errors: builder.errors,
    };
    let errs = validate(&rep.services);
    rep.errors.extend(errs);
    Ok((cfg, rep))
}

fn validate(services: &[Resolved]) -> Vec<String> {
    let mut errs: Vec<String> = Vec::new();
    let mut by_port: BTreeMap<i64, Vec<String>> = BTreeMap::new();
    let mut seen: BTreeMap<String, bool> = BTreeMap::new();

    for svc in services {
        if svc.name.trim().is_empty() {
            errs.push("service with empty name".to_string());
            continue;
        }
        if seen.contains_key(&svc.name) {
            errs.push(format!("{}: defined twice", svc.name));
        }
        seen.insert(svc.name.clone(), true);

        if svc.host.trim().is_empty() {
            errs.push(format!("{}: host is required", svc.name));
        }
        if svc.port == 0 {
            errs.push(format!("{}: port is required (set port = N)", svc.name));
        } else if svc.port < 1 || svc.port > 65535 {
            errs.push(format!(
                "{}: port {} out of range 1-65535",
                svc.name, svc.port
            ));
        } else {
            by_port.entry(svc.port).or_default().push(svc.name.clone());
        }
        if svc.command.trim().is_empty() {
            errs.push(format!("{}: command is empty", svc.name));
        }
        if !Path::new(&svc.dir).is_dir() {
            errs.push(format!("{}: dir not found: {}", svc.name, svc.dir));
        }
    }

    for (port, names) in by_port {
        if names.len() > 1 {
            errs.push(format!(
                "port {} used by {} services: {}",
                port,
                names.len(),
                names.join(", ")
            ));
        }
    }
    errs
}

pub fn dirs_in(dir: &str) -> Vec<PathBuf> {
    let entries = match fs::read_dir(dir) {
        Ok(e) => e,
        Err(_) => return Vec::new(),
    };
    let mut children: Vec<PathBuf> = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with('.') || name == "node_modules" {
            continue;
        }
        children.push(path);
    }
    children.sort();
    children
}

pub fn walk_dirs(root: &str, depth: u32) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    let mut level = dirs_in(root);
    for _ in 0..depth.max(1) {
        out.extend(level.iter().cloned());
        let mut next: Vec<PathBuf> = Vec::new();
        for dir in &level {
            next.extend(dirs_in(&dir.to_string_lossy()));
        }
        if next.is_empty() {
            break;
        }
        level = next;
    }
    out
}

pub fn free_port(services: &[Resolved], start: i64) -> Option<i64> {
    let used: Vec<i64> = services.iter().map(|s| s.port).collect();
    let mut port = if start < 1 { 3000 } else { start };
    while port <= 65535 {
        if !used.contains(&port) && !crate::proc::listening("", port) {
            return Some(port);
        }
        port += 1;
    }
    None
}

pub fn has_dev_script(dir: &str) -> bool {
    let raw = match fs::read_to_string(Path::new(dir).join("package.json")) {
        Ok(r) => r,
        Err(_) => return false,
    };
    let pkg: serde_json::Value = match serde_json::from_str(&raw) {
        Ok(v) => v,
        Err(_) => return false,
    };
    pkg.get("scripts")
        .and_then(|s| s.get("dev"))
        .map(|v| v.is_string())
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("devdock-discover-{}-{}", name, std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn walk_dirs_respects_depth_and_skips_junk() {
        let root = tmp("walk");
        fs::create_dir_all(root.join("app1").join("packages").join("pkg1")).unwrap();
        fs::create_dir_all(root.join("node_modules").join("junk")).unwrap();
        fs::create_dir_all(root.join(".cache")).unwrap();
        let base = root.to_str().unwrap();

        let one = walk_dirs(base, 1);
        assert_eq!(one.len(), 1, "{:?}", one);
        assert!(one[0].ends_with("app1"));

        let two = walk_dirs(base, 2);
        assert!(two.iter().any(|p| p.ends_with("packages")), "{:?}", two);
        assert!(
            !two.iter()
                .any(|p| p.to_string_lossy().contains("node_modules")),
            "{:?}",
            two
        );
        assert!(
            !two.iter().any(|p| p.to_string_lossy().contains(".cache")),
            "{:?}",
            two
        );
    }

    #[test]
    fn free_port_skips_a_port_that_is_already_listening() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let busy = listener.local_addr().unwrap().port() as i64;
        let got = free_port(&[], busy).expect("a free port above the busy one");
        assert_ne!(got, busy);
        assert!(got > busy, "got {}", got);
    }
}

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

pub const PROJECT_FILE: &str = "devdock.toml";
pub const DEFAULT_COMMAND: &str = "yarn run dev";

#[derive(Deserialize, Serialize, Default, Clone)]
#[serde(deny_unknown_fields, default)]
pub struct Config {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub roots: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub defaults: Option<Defaults>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub services: BTreeMap<String, Service>,
}

#[derive(Deserialize, Serialize, Default, Clone)]
#[serde(deny_unknown_fields, default)]
pub struct Defaults {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shell: Option<String>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub log_dir: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub command: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub adapter: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub strict_port: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub with_tui: Option<bool>,
}

#[derive(Deserialize, Serialize, Default, Clone)]
#[serde(deny_unknown_fields, default)]
pub struct Service {
    #[serde(skip_serializing_if = "String::is_empty")]
    pub name: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub dir: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub host: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub port: Option<i64>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub command: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub adapter: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub strict_port: Option<bool>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub group: String,
}

#[derive(Clone)]
pub struct Resolved {
    pub name: String,
    pub dir: String,
    pub host: String,
    pub port: i64,
    pub command: String,
    pub adapter: String,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub strict_port: bool,
    pub group: String,
    pub url: String,
    pub log_path: String,
    pub source: String,
    pub shell: Vec<String>,
}

pub struct Report {
    pub services: Vec<Resolved>,
    pub warnings: Vec<String>,
    pub errors: Vec<String>,
}

impl Report {
    pub fn ports_label(&self) -> String {
        if self.services.is_empty() {
            return "none".to_string();
        }
        let mut ports: Vec<i64> = self.services.iter().map(|s| s.port).collect();
        ports.sort();
        let first = ports[0];
        let last = ports[ports.len() - 1];
        if first == last {
            first.to_string()
        } else {
            format!("{}-{}", first, last)
        }
    }
}

pub fn home() -> PathBuf {
    env::var("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("/"))
}

pub fn config_path() -> PathBuf {
    if let Ok(p) = env::var("DEVDOCK_CONFIG") {
        if !p.is_empty() {
            return PathBuf::from(expand(&p));
        }
    }
    if let Ok(x) = env::var("XDG_CONFIG_HOME") {
        if !x.is_empty() {
            return PathBuf::from(x).join("devdock").join("config.toml");
        }
    }
    home().join(".config").join("devdock").join("config.toml")
}

pub fn state_dir() -> PathBuf {
    if let Ok(d) = env::var("DEVDOCK_STATE") {
        if !d.is_empty() {
            return PathBuf::from(d);
        }
    }
    if let Ok(d) = env::var("XDG_STATE_HOME") {
        if !d.is_empty() {
            return PathBuf::from(d).join("devdock");
        }
    }
    home().join(".local").join("state").join("devdock")
}

pub fn expand(p: &str) -> String {
    if p.is_empty() {
        return String::new();
    }
    if p == "~" {
        return home().to_string_lossy().to_string();
    }
    if let Some(rest) = p.strip_prefix("~/") {
        return home().join(rest).to_string_lossy().to_string();
    }
    p.to_string()
}

pub fn compact(p: &str) -> String {
    let h = home().to_string_lossy().to_string();
    if p == h {
        return "~".to_string();
    }
    if let Some(rest) = p.strip_prefix(&format!("{}/", h)) {
        return format!("~/{}", rest);
    }
    p.to_string()
}

pub fn load(path: &Path) -> Result<Config, String> {
    let raw = fs::read_to_string(path).map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            format!(
                "no config at {} (run: devdock init)",
                path.to_string_lossy()
            )
        } else {
            format!("{}: {}", path.to_string_lossy(), e)
        }
    })?;
    toml::from_str(&raw).map_err(|e| format!("{}: {}", path.to_string_lossy(), e))
}

pub fn load_project(dir: &str) -> Result<Service, String> {
    let path = Path::new(dir).join(PROJECT_FILE);
    let raw = fs::read_to_string(&path).map_err(|e| e.to_string())?;
    let mut svc: Service =
        toml::from_str(&raw).map_err(|e| format!("{}: {}", path.to_string_lossy(), e))?;
    svc.dir = dir.to_string();
    Ok(svc)
}

pub fn save(path: &Path, cfg: &mut Config) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    normalize(cfg);
    let body = toml::to_string(cfg).map_err(|e| e.to_string())?;
    let header = "# devdock machine config\n# roots: where to look for devdock.toml project files\n# services: explicit projects outside those roots\n\n";
    let content = format!("{}{}", header, body);
    let tmp = path.with_extension("toml.tmp");
    fs::write(&tmp, content).map_err(|e| e.to_string())?;
    fs::rename(&tmp, path).map_err(|e| e.to_string())
}

fn normalize(cfg: &mut Config) {
    for (key, svc) in cfg.services.iter_mut() {
        if &svc.name == key {
            svc.name = String::new();
        }
        svc.dir = compact(&svc.dir);
    }
    cfg.roots.sort();
}

pub fn write_project(dir: &str, svc: &Service, force: bool) -> Result<PathBuf, String> {
    let path = Path::new(dir).join(PROJECT_FILE);
    if !force && path.exists() {
        return Err(format!("{} already exists", path.to_string_lossy()));
    }
    let mut out = svc.clone();
    out.dir = String::new();
    let body = toml::to_string(&out).map_err(|e| e.to_string())?;
    let header = "# devdock project config — commit this so the port travels with the repo\n\n";
    fs::write(&path, format!("{}{}", header, body)).map_err(|e| e.to_string())?;
    Ok(path)
}

pub fn resolve_shell(d: &Option<Defaults>) -> Vec<String> {
    if let Some(defaults) = d {
        if let Some(shell) = &defaults.shell {
            if shell.is_empty() {
                return Vec::new();
            }
            return vec![shell.clone(), "-lc".to_string()];
        }
    }
    let mut candidates: Vec<String> = Vec::new();
    if let Ok(s) = env::var("SHELL") {
        if !s.is_empty() {
            candidates.push(s);
        }
    }
    candidates.push("/bin/zsh".to_string());
    candidates.push("/bin/bash".to_string());
    candidates.push("/bin/sh".to_string());
    for c in candidates {
        if Path::new(&c).is_file() {
            return vec![c, "-lc".to_string()];
        }
    }
    Vec::new()
}

pub fn log_dir(cfg: &Config) -> String {
    if let Some(d) = &cfg.defaults {
        if !d.log_dir.is_empty() {
            return expand(&d.log_dir);
        }
    }
    state_dir().join("logs").to_string_lossy().to_string()
}

impl Config {
    pub fn resolve(&self, name: &str, svc: &Service, source: &str) -> Resolved {
        let defaults = self.defaults.clone().unwrap_or_default();
        let dir = expand(&svc.dir);

        let mut command = svc.command.clone();
        if command.is_empty() {
            command = defaults.command.clone();
        }
        if command.is_empty() {
            command = DEFAULT_COMMAND.to_string();
        }

        let mut adapter = svc.adapter.clone();
        if adapter.is_empty() {
            adapter = defaults.adapter.clone();
        }
        if adapter.is_empty() {
            adapter = detect_adapter(&dir);
        }

        let mut strict_port = defaults.strict_port.unwrap_or(true);
        if let Some(v) = svc.strict_port {
            strict_port = v;
        }

        let port = svc.port.unwrap_or(0);
        let url = if !svc.host.is_empty() && port > 0 {
            format!("http://{}:{}", svc.host, port)
        } else {
            String::new()
        };

        let final_name = if svc.name.is_empty() {
            name.to_string()
        } else {
            svc.name.clone()
        };

        Resolved {
            name: final_name.clone(),
            dir,
            host: svc.host.clone(),
            port,
            command,
            adapter,
            args: svc.args.clone(),
            env: svc.env.clone(),
            strict_port,
            group: svc.group.clone(),
            url,
            log_path: Path::new(&log_dir(self))
                .join(format!("{}.log", final_name))
                .to_string_lossy()
                .to_string(),
            source: source.to_string(),
            shell: resolve_shell(&self.defaults),
        }
    }
}

pub fn detect_adapter(dir: &str) -> String {
    let raw = match fs::read_to_string(Path::new(dir).join("package.json")) {
        Ok(r) => r,
        Err(_) => return "generic".to_string(),
    };
    let pkg: serde_json::Value = match serde_json::from_str(&raw) {
        Ok(v) => v,
        Err(_) => return "generic".to_string(),
    };
    let has = |mods: &[&str]| -> bool {
        for key in ["dependencies", "devDependencies"] {
            if let Some(map) = pkg.get(key).and_then(|v| v.as_object()) {
                for m in mods {
                    if map.contains_key(*m) {
                        return true;
                    }
                }
            }
        }
        false
    };
    let adapter = if has(&["nuxt", "nuxt3"]) {
        "nuxt"
    } else if has(&["next"]) {
        "next"
    } else if has(&["@angular/cli"]) {
        "angular"
    } else if has(&["astro"]) {
        "astro"
    } else if has(&["vite", "@sveltejs/kit", "svelte"]) {
        "vite"
    } else if has(&["react-scripts"]) {
        "cra"
    } else if has(&["@remix-run/dev"]) {
        "remix"
    } else {
        "generic"
    };
    adapter.to_string()
}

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
    #[serde(skip_serializing_if = "Option::is_none")]
    pub log_max_mb: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub port_start: Option<i64>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub host_suffix: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub host: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scan_depth: Option<u32>,
}

impl Defaults {
    pub fn log_max_bytes(&self) -> u64 {
        self.log_max_mb.unwrap_or(10).max(1) * 1024 * 1024
    }

    pub fn port_start(&self) -> i64 {
        self.port_start.unwrap_or(3000).clamp(1, 65535)
    }

    pub fn host_suffix(&self) -> &str {
        if self.host_suffix.is_empty() {
            ".localhost"
        } else {
            &self.host_suffix
        }
    }

    pub fn host_for(&self, name: &str) -> String {
        if self.host.is_empty() {
            format!("{}{}", name, self.host_suffix())
        } else {
            self.host.clone()
        }
    }

    pub fn scan_depth(&self) -> u32 {
        self.scan_depth.unwrap_or(1).clamp(1, 4)
    }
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
    pub log_max: u64,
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

fn read_doc(path: &Path) -> Result<toml_edit::DocumentMut, String> {
    if !path.exists() {
        return Ok(toml_edit::DocumentMut::new());
    }
    let raw = fs::read_to_string(path).map_err(|e| format!("{}: {}", path.to_string_lossy(), e))?;
    if raw.trim().is_empty() {
        return Ok(toml_edit::DocumentMut::new());
    }
    raw.parse()
        .map_err(|e| format!("{}: {}", path.to_string_lossy(), e))
}

fn write_doc(path: &Path, doc: &toml_edit::DocumentMut) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let tmp = path.with_extension("toml.tmp");
    fs::write(&tmp, doc.to_string()).map_err(|e| e.to_string())?;
    fs::rename(&tmp, path).map_err(|e| e.to_string())
}

pub fn put_service(path: &Path, key: &str, svc: &Service) -> Result<(), String> {
    let mut out = svc.clone();
    if out.name == key {
        out.name = String::new();
    }
    out.dir = compact(&out.dir);
    let body = toml::to_string(&out).map_err(|e| e.to_string())?;
    let parsed = body
        .parse::<toml_edit::DocumentMut>()
        .map_err(|e| e.to_string())?;
    let table = parsed.as_table().clone();

    let mut doc = read_doc(path)?;
    if doc.get("services").is_none() {
        doc["services"] = toml_edit::Item::Table(toml_edit::Table::new());
    }
    let services = doc["services"]
        .as_table_mut()
        .ok_or_else(|| format!("{}: services is not a table", path.to_string_lossy()))?;
    services.insert(key, toml_edit::Item::Table(table));
    write_doc(path, &doc)
}

pub fn drop_service(path: &Path, key: &str) -> Result<(), String> {
    let mut doc = read_doc(path)?;
    if let Some(services) = doc.get_mut("services").and_then(|i| i.as_table_mut()) {
        services.remove(key);
    }
    write_doc(path, &doc)
}

pub fn set_service_port(path: &Path, key: &str, port: i64) -> Result<(), String> {
    let mut doc = read_doc(path)?;
    let services = doc
        .get_mut("services")
        .and_then(|i| i.as_table_mut())
        .ok_or_else(|| format!("{}: no [services] table", path.to_string_lossy()))?;
    let entry = services
        .get_mut(key)
        .and_then(|i| i.as_table_mut())
        .ok_or_else(|| format!("{}: no [services.{}]", path.to_string_lossy(), key))?;
    entry.insert("port", toml_edit::value(port));
    write_doc(path, &doc)
}

const DEFAULT_KEYS: [&str; 11] = [
    "adapter",
    "command",
    "host",
    "host_suffix",
    "log_dir",
    "log_max_mb",
    "port_start",
    "scan_depth",
    "shell",
    "strict_port",
    "with_tui",
];

fn toml_item(raw: &str) -> toml_edit::Item {
    if raw == "true" {
        return toml_edit::value(true);
    }
    if raw == "false" {
        return toml_edit::value(false);
    }
    if let Ok(n) = raw.parse::<i64>() {
        return toml_edit::value(n);
    }
    toml_edit::value(raw.trim_matches('"').to_string())
}

pub fn set_key(path: &Path, dotted: &str, raw: &str) -> Result<String, String> {
    let (section, key) = match dotted.split_once('.') {
        Some((s, k)) => (s, k),
        None => ("defaults", dotted),
    };
    if section != "defaults" {
        return Err(format!(
            "only defaults.<key> is settable, not '{}'",
            section
        ));
    }
    if !DEFAULT_KEYS.contains(&key) {
        return Err(format!(
            "unknown key '{}' — one of: {}",
            key,
            DEFAULT_KEYS.join(", ")
        ));
    }

    let mut doc = read_doc(path)?;
    if doc.get("defaults").is_none() {
        doc["defaults"] = toml_edit::Item::Table(toml_edit::Table::new());
    }
    let table = doc["defaults"]
        .as_table_mut()
        .ok_or_else(|| format!("{}: defaults is not a table", path.to_string_lossy()))?;
    table.insert(key, toml_item(raw));
    write_doc(path, &doc)?;
    Ok(format!("defaults.{} = {}", key, raw))
}

fn put_fields(
    table: &mut toml_edit::Table,
    port: i64,
    host: &str,
    group: &str,
) {
    table.insert("port", toml_edit::value(port));
    table.insert("host", toml_edit::value(host.to_string()));
    if group.is_empty() {
        table.remove("group");
    } else {
        table.insert("group", toml_edit::value(group.to_string()));
    }
}

pub fn set_service_fields(
    path: &Path,
    key: &str,
    port: i64,
    host: &str,
    group: &str,
) -> Result<(), String> {
    if !(1..=65535).contains(&port) {
        return Err(format!("port {} out of range 1-65535", port));
    }
    if host.trim().is_empty() {
        return Err("host cannot be empty".to_string());
    }
    let mut doc = read_doc(path)?;
    let services = doc
        .get_mut("services")
        .and_then(|i| i.as_table_mut())
        .ok_or_else(|| format!("{}: no [services] table", path.to_string_lossy()))?;
    let entry = services
        .get_mut(key)
        .and_then(|i| i.as_table_mut())
        .ok_or_else(|| format!("{}: no [services.{}]", path.to_string_lossy(), key))?;
    put_fields(entry, port, host.trim(), group.trim());
    write_doc(path, &doc)
}

pub fn set_project_fields(
    path: &Path,
    port: i64,
    host: &str,
    group: &str,
) -> Result<(), String> {
    if !(1..=65535).contains(&port) {
        return Err(format!("port {} out of range 1-65535", port));
    }
    if host.trim().is_empty() {
        return Err("host cannot be empty".to_string());
    }
    let mut doc = read_doc(path)?;
    let table = doc.as_table_mut();
    put_fields(table, port, host.trim(), group.trim());
    write_doc(path, &doc)
}

pub fn set_project_port(path: &Path, port: i64) -> Result<(), String> {
    let mut doc = read_doc(path)?;
    doc["port"] = toml_edit::value(port);
    write_doc(path, &doc)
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
            log_max: self.defaults.clone().unwrap_or_default().log_max_bytes(),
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

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("devdock-config-{}-{}", name, std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn set_key_writes_defaults_and_rejects_typos() {
        let dir = tmp("setkey");
        let path = dir.join("config.toml");
        fs::write(&path, "# keep\nroots = []\n").unwrap();

        set_key(&path, "defaults.host", "localhost").unwrap();
        set_key(&path, "port_start", "4100").unwrap();
        set_key(&path, "strict_port", "false").unwrap();

        let raw = fs::read_to_string(&path).unwrap();
        assert!(raw.contains("# keep"), "{}", raw);
        assert!(raw.contains("host = \"localhost\""), "{}", raw);
        assert!(raw.contains("port_start = 4100"), "{}", raw);
        assert!(raw.contains("strict_port = false"), "{}", raw);

        assert!(set_key(&path, "defaults.hots", "x").is_err());
        assert!(set_key(&path, "services.web", "x").is_err());
    }

    #[test]
    fn edits_keep_user_comments() {
        let dir = tmp("comments");
        let path = dir.join("config.toml");
        fs::write(
            &path,
            "# my notes\nroots = [\"~/work\"]\n\n[services.web]\nport = 3000\nhost = \"web.localhost\"  # keep me\n",
        )
        .unwrap();

        let api = Service {
            host: "api.localhost".to_string(),
            port: Some(3001),
            ..Service::default()
        };
        put_service(&path, "api", &api).unwrap();

        let raw = fs::read_to_string(&path).unwrap();
        assert!(raw.contains("# my notes"), "{}", raw);
        assert!(raw.contains("keep me"), "{}", raw);
        assert!(raw.contains("[services.api]"), "{}", raw);
        assert!(raw.contains("port = 3001"), "{}", raw);

        set_service_port(&path, "web", 4000).unwrap();
        let raw = fs::read_to_string(&path).unwrap();
        assert!(raw.contains("# my notes"), "{}", raw);
        assert!(raw.contains("keep me"), "{}", raw);
        assert!(raw.contains("[services.api]"), "{}", raw);

        drop_service(&path, "web").unwrap();
        let raw = fs::read_to_string(&path).unwrap();
        assert!(!raw.contains("[services.web]"), "{}", raw);
        assert!(raw.contains("# my notes"), "{}", raw);
        assert!(raw.contains("[services.api]"), "{}", raw);
    }
}

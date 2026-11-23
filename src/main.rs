mod config;
mod discover;
mod ops;
mod platform;
mod proc;
mod tui;
mod zshrc;

#[cfg(not(unix))]
compile_error!(
    "devdock supports macOS and Linux only: process groups and signal handling are Unix-specific"
);

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use config::Report;

const USAGE: &str = "devdock - local dev servers, port-locked by config

usage:
  devdock                          open the TUI
  devdock list [--json]            list services and status
  devdock start|stop|restart <name|group|all>
  devdock status <name>            exit 0 when running on its configured port
  devdock logs <name> [-f]         print the log

setup:
  devdock init                     create a machine config
  devdock add <dir>                register a project [--project] [--name x] [--host x] [--port n] [--group x] [--force]
  devdock remove <name>            stop and unregister a service
  devdock port <name> <n>          change the locked port [--restart]
  devdock scan [--write]           find projects with a dev script under your roots

config:
  devdock config path|edit|validate
  devdock config import-zshrc [--base ~/Documents] [--force]

shell:
  devdock names                    service names, one per line
  devdock groups                   group names with their services
  devdock completions <shell>      print completion script (zsh|bash|fish)
";

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(code) => std::process::exit(code),
        Err(e) => {
            eprintln!("devdock: {}", e);
            std::process::exit(1);
        }
    }
}

fn run(args: &[String]) -> Result<i32, String> {
    if args.is_empty() {
        return run_tui();
    }
    let rest = &args[1..];
    match args[0].as_str() {
        "tui" => run_tui(),
        "list" | "ls" => run_list(rest),
        "start" | "stop" | "restart" => run_action(&args[0], rest),
        "status" => run_status(rest),
        "logs" | "log" => run_logs(rest),
        "init" => run_init(),
        "add" => run_add(rest),
        "remove" | "rm" | "delete" => run_remove(rest),
        "port" => run_port(rest),
        "scan" => run_scan(rest),
        "config" => run_config(rest),
        "names" => run_names(),
        "groups" => run_groups(),
        "completions" => run_completions(rest),
        "help" | "-h" | "--help" => {
            print!("{}", USAGE);
            Ok(0)
        }
        other => Err(format!("unknown command {:?} (try: devdock help)", other)),
    }
}

fn load() -> Result<(config::Config, Report), String> {
    let path = config::config_path();
    let (cfg, rep) = discover::build(&path)?;
    for w in &rep.warnings {
        eprintln!("warn: {}", w);
    }
    if !rep.errors.is_empty() {
        for e in &rep.errors {
            eprintln!("error: {}", e);
        }
        return Err(format!(
            "{} problem(s) in {} (run: devdock config validate)",
            rep.errors.len(),
            path.to_string_lossy()
        ));
    }
    Ok((cfg, rep))
}

fn with_tui(cfg: &config::Config) -> bool {
    cfg.defaults
        .as_ref()
        .and_then(|d| d.with_tui)
        .unwrap_or(false)
}

fn run_tui() -> Result<i32, String> {
    let (cfg, rep) = load()?;
    if rep.services.is_empty() {
        return Err(
            "no services found (run: devdock init, devdock add <dir>, or devdock scan)".to_string(),
        );
    }
    tui::run(rep.services, with_tui(&cfg), config::config_path())?;
    Ok(0)
}

fn run_list(args: &[String]) -> Result<i32, String> {
    let mut as_json = false;
    for a in args {
        match a.as_str() {
            "--json" | "-j" => as_json = true,
            other => return Err(format!("unknown flag {:?}", other)),
        }
    }

    let (_, rep) = load()?;
    let mut rows: Vec<serde_json::Value> = Vec::new();

    for svc in &rep.services {
        let info = proc::status(svc);
        rows.push(serde_json::json!({
            "name": svc.name,
            "dir": svc.dir,
            "host": svc.host,
            "port": svc.port,
            "url": svc.url,
            "adapter": svc.adapter,
            "group": svc.group,
            "status": info.label(),
            "pid": info.pid,
            "owner_pid": info.owner_pid,
            "log": svc.log_path,
            "source": svc.source,
        }));
    }

    if as_json {
        println!(
            "{}",
            serde_json::to_string_pretty(&rows).map_err(|e| e.to_string())?
        );
        return Ok(0);
    }

    for row in &rows {
        let status = row["status"].as_str().unwrap_or("stopped");
        let marker = match status {
            "running" => "●",
            "starting" => "◐",
            "held" => "◆",
            _ => "○",
        };
        println!(
            "{} {:<38} {:<30} {:<8} {}",
            marker,
            row["name"].as_str().unwrap_or(""),
            row["url"].as_str().unwrap_or(""),
            row["adapter"].as_str().unwrap_or(""),
            status
        );
    }
    Ok(0)
}

fn distance(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    let mut cur = vec![0usize; b.len() + 1];
    for i in 1..=a.len() {
        cur[0] = i;
        for j in 1..=b.len() {
            let cost = if a[i - 1] == b[j - 1] { 0 } else { 1 };
            cur[j] = (prev[j] + 1).min(cur[j - 1] + 1).min(prev[j - 1] + cost);
        }
        std::mem::swap(&mut prev, &mut cur);
    }
    prev[b.len()]
}

fn initials(name: &str) -> String {
    name.split(['-', '_', '.'])
        .filter_map(|part| part.chars().next())
        .collect::<String>()
        .to_lowercase()
}

fn suggest(services: &[config::Resolved], target: &str) -> Vec<String> {
    let needle = target.to_lowercase();
    let mut hits: Vec<(usize, String)> = Vec::new();
    for svc in services {
        let name = svc.name.to_lowercase();
        let score = if name == needle {
            0
        } else if name.starts_with(&needle) {
            1
        } else if name.contains(&needle) {
            2
        } else if needle.len() >= 3 && initials(&name).contains(&needle) {
            3
        } else if needle.len() >= 3 && distance(&name, &needle) <= 3 {
            4
        } else {
            continue;
        };
        hits.push((score, svc.name.clone()));
    }
    hits.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)));
    hits.into_iter().take(3).map(|(_, n)| n).collect()
}

fn groups(services: &[config::Resolved]) -> Vec<&str> {
    let mut names: Vec<&str> = services
        .iter()
        .map(|s| s.group.as_str())
        .filter(|g| !g.is_empty())
        .collect();
    names.sort_unstable();
    names.dedup();
    names
}

fn select_services<'a>(
    services: &'a [config::Resolved],
    target: &str,
) -> Result<Vec<&'a config::Resolved>, String> {
    if target == "all" {
        return Ok(services.iter().collect());
    }
    if let Some(svc) = services.iter().find(|s| s.name == target) {
        return Ok(vec![svc]);
    }

    let members: Vec<&config::Resolved> = services.iter().filter(|s| s.group == target).collect();
    if !members.is_empty() {
        return Ok(members);
    }

    let hints = suggest(services, target);
    if hints.len() == 1 {
        return Err(format!(
            "unknown service {:?} — did you mean: {}?",
            target, hints[0]
        ));
    }
    if hints.len() > 1 {
        return Err(format!(
            "unknown service {:?} — did you mean one of: {}?",
            target,
            hints.join(", ")
        ));
    }
    let names: Vec<&str> = services.iter().map(|s| s.name.as_str()).collect();
    let group_names = groups(services);
    Err(format!(
        "unknown service or group {:?} (services: {}; groups: {})",
        target,
        names.join(", "),
        if group_names.is_empty() {
            "none".to_string()
        } else {
            group_names.join(", ")
        }
    ))
}

fn select_one<'a>(
    services: &'a [config::Resolved],
    target: &str,
) -> Result<&'a config::Resolved, String> {
    let mut found = select_services(services, target)?;
    if found.len() > 1 {
        let names: Vec<&str> = found.iter().map(|s| s.name.as_str()).collect();
        return Err(format!(
            "{:?} is a group of {} ({}); name one service",
            target,
            found.len(),
            names.join(", ")
        ));
    }
    found
        .pop()
        .ok_or_else(|| format!("{:?} matched no service", target))
}

fn run_names() -> Result<i32, String> {
    let (_, rep) = load()?;
    for svc in &rep.services {
        println!("{}", svc.name);
    }
    Ok(0)
}

fn run_groups() -> Result<i32, String> {
    let (_, rep) = load()?;
    let mut members: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for svc in &rep.services {
        if !svc.group.is_empty() {
            members.entry(&svc.group).or_default().push(&svc.name);
        }
    }
    if members.is_empty() {
        println!("no groups (set group = \"name\" on a service)");
        return Ok(0);
    }
    for (group, names) in members {
        println!("{}: {}", group, names.join(", "));
    }
    Ok(0)
}

const ZSH_COMPLETION: &str = r#"#compdef devdock

_devdock() {
  local -a services subcommands
  subcommands=(
    'tui:open the TUI'
    'list:list services'
    'start:start a service'
    'stop:stop a service'
    'restart:restart a service'
    'status:print one status'
    'logs:print the log'
    'init:create a machine config'
    'add:register a project'
    'remove:unregister a service'
    'port:change the locked port'
    'scan:find projects under roots'
    'config:config subcommands'
    'names:print service names'
    'groups:print groups'
    'completions:print completion script'
    'help:this text'
  )
  services=(${(f)"$(devdock names 2>/dev/null)"})
  groups=(${(f)"$(devdock groups 2>/dev/null | cut -d: -f1)"})

  if (( CURRENT == 2 )); then
    _describe -t commands 'command' subcommands
    return
  fi

  local cmd=${words[2]}
  case $cmd in
    start|stop|restart)
      _describe -t services 'service' services
      _describe -t groups 'group' groups
      _describe -t targets 'target' '(all)'
      ;;
    status|logs|log|remove|rm|delete)
      _describe -t services 'service' services
      ;;
    port)
      if (( CURRENT == 3 )); then
        _describe -t services 'service' services
      else
        _message 'port number'
      fi
      ;;
    config)
      _values 'subcommand' path edit validate import-zshrc
      ;;
    completions)
      _values 'shell' zsh bash fish
      ;;
    add)
      _files -/
      ;;
    *)
      _files
      ;;
  esac
}

_devdock "$@"
"#;

const BASH_COMPLETION: &str = r#"_devdock() {
  local cur cmd names
  cur="${COMP_WORDS[COMP_CWORD]}"
  names=$(devdock names 2>/dev/null)
  groups=$(devdock groups 2>/dev/null | cut -d: -f1)

  if [ "$COMP_CWORD" -eq 1 ]; then
    COMPREPLY=($(compgen -W "tui list start stop restart status logs init add remove port scan config names groups completions help" -- "$cur"))
    return
  fi

  cmd="${COMP_WORDS[1]}"
  case "$cmd" in
    start|stop|restart)
      COMPREPLY=($(compgen -W "$names $groups all" -- "$cur"))
      ;;
    status|logs|log|remove|rm|delete)
      COMPREPLY=($(compgen -W "$names" -- "$cur"))
      ;;
    port)
      if [ "$COMP_CWORD" -eq 2 ]; then
        COMPREPLY=($(compgen -W "$names" -- "$cur"))
      fi
      ;;
    config)
      COMPREPLY=($(compgen -W "path edit validate import-zshrc" -- "$cur"))
      ;;
    completions)
      COMPREPLY=($(compgen -W "zsh bash fish" -- "$cur"))
      ;;
    add)
      COMPREPLY=($(compgen -d -- "$cur"))
      ;;
  esac
}

complete -F _devdock devdock
"#;

const FISH_COMPLETION: &str = r#"complete -c devdock -f -n '__fish_use_subcommand' -a 'tui list start stop restart status logs init add remove port scan config names groups completions help'
complete -c devdock -f -n '__fish_seen_subcommand_from start stop restart' -a '(devdock names 2>/dev/null; devdock groups 2>/dev/null | string split -f1 ":"; echo all)'
complete -c devdock -f -n '__fish_seen_subcommand_from status logs log remove rm delete' -a '(devdock names 2>/dev/null)'
complete -c devdock -f -n '__fish_seen_subcommand_from port' -a '(devdock names 2>/dev/null)'
complete -c devdock -f -n '__fish_seen_subcommand_from config' -a 'path edit validate import-zshrc'
complete -c devdock -f -n '__fish_seen_subcommand_from completions' -a 'zsh bash fish'
complete -c devdock -n '__fish_seen_subcommand_from add' -a '(__fish_complete_directories)'
"#;

fn run_completions(args: &[String]) -> Result<i32, String> {
    let shell = args.first().map(|s| s.as_str()).unwrap_or("");
    match shell {
        "zsh" => print!("{}", ZSH_COMPLETION),
        "bash" => print!("{}", BASH_COMPLETION),
        "fish" => print!("{}", FISH_COMPLETION),
        "" => {
            eprintln!("usage: devdock completions <zsh|bash|fish>");
            return Ok(1);
        }
        other => return Err(format!("unknown shell {:?} (zsh, bash, fish)", other)),
    }
    Ok(0)
}

fn run_action(action: &str, args: &[String]) -> Result<i32, String> {
    if args.len() != 1 {
        return Err(format!(
            "{} needs exactly one target: a service name, a group, or 'all'",
            action
        ));
    }
    let (cfg, rep) = load()?;
    let targets: Vec<config::Resolved> = select_services(&rep.services, &args[0])?
        .into_iter()
        .cloned()
        .collect();
    let tui = with_tui(&cfg);
    if targets.len() > 1 {
        println!("{}: {} services in parallel", action, targets.len());
    }

    let mut handles = Vec::new();
    for svc in targets {
        let action = action.to_string();
        handles.push(std::thread::spawn(move || {
            let result = match action.as_str() {
                "start" => proc::start(&svc, tui, Duration::from_secs(25)),
                "stop" => proc::stop(&svc, Duration::from_secs(10)),
                _ => proc::restart(&svc, tui),
            };
            (svc, result)
        }));
    }

    let mut first_err: Option<String> = None;
    for handle in handles {
        let (svc, result) = match handle.join() {
            Ok(v) => v,
            Err(_) => return Err(format!("{} worker panicked", action)),
        };
        match result {
            Ok(_) => println!("{}: {} ok on port {}", svc.name, action, svc.port),
            Err(e) => {
                eprintln!("{}: {}", svc.name, e);
                if first_err.is_none() {
                    first_err = Some(e);
                }
            }
        }
    }
    match first_err {
        Some(e) => Err(e),
        None => Ok(0),
    }
}

fn run_status(args: &[String]) -> Result<i32, String> {
    if args.len() != 1 {
        return Err("status needs exactly one service name".to_string());
    }
    let (_, rep) = load()?;
    let svc = select_one(&rep.services, &args[0])?;
    let info = proc::status(svc);
    println!("{} {} {}", info.label(), svc.url, svc.dir);
    if info.label() == "running" {
        Ok(0)
    } else {
        Ok(3)
    }
}

fn run_logs(args: &[String]) -> Result<i32, String> {
    if args.is_empty() {
        return Err("logs needs a service name".to_string());
    }
    let name = &args[0];
    let mut follow = false;
    for a in &args[1..] {
        match a.as_str() {
            "-f" | "--follow" => follow = true,
            other => return Err(format!("unknown flag {:?}", other)),
        }
    }

    let (_, rep) = load()?;
    let path = select_one(&rep.services, name)?.log_path.clone();

    if !follow {
        let lines = proc::log_tail(&path, 200);
        if lines.is_empty() {
            eprintln!("no log at {}", path);
            return Ok(0);
        }
        println!("{}", lines.join("\n"));
        return Ok(0);
    }

    let status = Command::new("tail")
        .args(["-n", "200", "-f", &path])
        .status()
        .map_err(|e| e.to_string())?;
    Ok(status.code().unwrap_or(0))
}

fn run_init() -> Result<i32, String> {
    let path = config::config_path();
    if path.exists() {
        println!("config already exists: {}", path.to_string_lossy());
        return Ok(0);
    }
    let mut cfg = config::Config::default();
    cfg.roots.push("~/Documents".to_string());
    config::save(&path, &mut cfg)?;
    println!("created {}", path.to_string_lossy());
    println!("next: devdock scan --write, or devdock add <dir>");
    Ok(0)
}

fn run_scan(args: &[String]) -> Result<i32, String> {
    let mut write = false;
    for a in args {
        match a.as_str() {
            "--write" | "-w" => write = true,
            other => return Err(format!("unknown flag {:?}", other)),
        }
    }

    let cfg_path = config::config_path();
    let (mut cfg, rep) = discover::build(&cfg_path)?;

    let mut known: Vec<String> = rep.services.iter().map(|s| s.dir.clone()).collect();
    let mut services = rep.services.clone();
    let mut found = 0;

    for root in cfg.roots.clone() {
        let root_dir = config::expand(&root);
        let entries = match fs::read_dir(&root_dir) {
            Ok(e) => e,
            Err(_) => continue,
        };
        let mut children: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_dir())
            .collect();
        children.sort();

        for dir in children {
            let name = match dir.file_name() {
                Some(n) => n.to_string_lossy().to_string(),
                None => continue,
            };
            if name.starts_with('.') {
                continue;
            }
            let dir_str = dir.to_string_lossy().to_string();
            if known.contains(&dir_str) {
                continue;
            }
            if dir.join(config::PROJECT_FILE).is_file() {
                continue;
            }
            if !discover::has_dev_script(&dir_str) {
                continue;
            }

            let port = discover::free_port(&services, 3000);
            let host = format!("{}.localhost", name);
            let svc = config::Service {
                dir: config::compact(&dir_str),
                host: host.clone(),
                port: Some(port),
                ..config::Service::default()
            };
            if write {
                cfg.services.insert(name.clone(), svc);
            }
            known.push(dir_str.clone());
            services.push(config::Resolved {
                name: name.clone(),
                dir: dir_str,
                host: host.clone(),
                port,
                command: String::new(),
                adapter: String::new(),
                args: Vec::new(),
                env: Default::default(),
                strict_port: true,
                group: String::new(),
                url: String::new(),
                log_path: String::new(),
                source: String::new(),
                shell: Vec::new(),
            });
            found += 1;
            println!(
                "{} {:<38} {:<30} {}",
                if write { "+" } else { "?" },
                name,
                host,
                port
            );
        }
    }

    if found == 0 {
        println!("nothing new found");
        return Ok(0);
    }
    if !write {
        println!("\nre-run with --write to save");
        return Ok(0);
    }

    config::save(&cfg_path, &mut cfg)?;
    println!(
        "\nsaved {} service(s) to {}",
        found,
        cfg_path.to_string_lossy()
    );
    Ok(0)
}

fn run_add(args: &[String]) -> Result<i32, String> {
    let mut target: Option<String> = None;
    let mut name = String::new();
    let mut host = String::new();
    let mut group = String::new();
    let mut port: i64 = 0;
    let mut project = false;
    let mut force = false;

    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        if a == "--project" || a == "-p" {
            project = true;
        } else if a == "--force" || a == "-f" {
            force = true;
        } else if a == "--name" || a == "--host" || a == "--port" || a == "--group" {
            i += 1;
            if i >= args.len() {
                return Err(format!("{} needs a value", a));
            }
            let v = &args[i];
            match a.as_str() {
                "--name" => name = v.clone(),
                "--host" => host = v.clone(),
                "--group" => group = v.clone(),
                _ => port = v.parse().unwrap_or(0),
            }
        } else if let Some(v) = a.strip_prefix("--name=") {
            name = v.to_string();
        } else if let Some(v) = a.strip_prefix("--host=") {
            host = v.to_string();
        } else if let Some(v) = a.strip_prefix("--port=") {
            port = v.parse().unwrap_or(0);
        } else if let Some(v) = a.strip_prefix("--group=") {
            group = v.to_string();
        } else if a.starts_with('-') {
            return Err(format!("unknown flag {:?}", a));
        } else if target.is_none() {
            target = Some(a.clone());
        } else {
            return Err("add takes one directory".to_string());
        }
        i += 1;
    }

    let raw_target = target.unwrap_or_else(|| ".".to_string());
    let expanded = config::expand(&raw_target);
    let dir = fs::canonicalize(&expanded).map_err(|_| format!("not a directory: {}", expanded))?;
    let dir = dir.to_string_lossy().to_string();
    if !Path::new(&dir).is_dir() {
        return Err(format!("not a directory: {}", dir));
    }

    if !force {
        let has_pkg = Path::new(&dir).join("package.json").is_file();
        let has_project = Path::new(&dir).join(config::PROJECT_FILE).is_file();
        if !has_pkg && !has_project {
            return Err(format!(
                "{} has no package.json and no {} — pointing at the wrong dir? (use --force to add anyway)",
                config::compact(&dir),
                config::PROJECT_FILE
            ));
        }
    }

    if name.is_empty() {
        name = Path::new(&dir)
            .file_name()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(|| "service".to_string());
    }
    if host.is_empty() {
        host = format!("{}.localhost", name);
    }

    let cfg_path = config::config_path();
    let (mut cfg, rep) = discover::build(&cfg_path)?;
    if port == 0 {
        port = discover::free_port(&rep.services, 3000);
    }
    if let Some(other) = rep.services.iter().find(|s| s.port == port) {
        return Err(format!("port {} already used by {}", port, other.name));
    }

    let mut svc = config::Service {
        host: host.clone(),
        port: Some(port),
        group: group.clone(),
        ..config::Service::default()
    };

    if project {
        let path = config::write_project(&dir, &svc, false)?;
        println!("wrote {}", path.to_string_lossy());
        println!("commit it so the port travels with the repo");
        return Ok(0);
    }

    svc.dir = config::compact(&dir);
    cfg.services.insert(name.clone(), svc);
    config::save(&cfg_path, &mut cfg)?;
    println!("added {} → {}  {}", name, host, dir);
    println!("port is locked to {}", port);
    Ok(0)
}

fn run_remove(args: &[String]) -> Result<i32, String> {
    if args.len() != 1 {
        return Err("remove needs exactly one service name".to_string());
    }
    if args[0] == "all" {
        return Err("remove takes one service name, not all".to_string());
    }

    let cfg_path = config::config_path();
    let (_, rep) = discover::build(&cfg_path)?;
    let svc = select_one(&rep.services, &args[0])?;
    let note = ops::remove(&cfg_path, svc)?;
    println!("{}: {}", args[0], note);
    Ok(0)
}

fn run_port(args: &[String]) -> Result<i32, String> {
    let mut restart = false;
    let mut positional: Vec<&String> = Vec::new();
    for a in args {
        match a.as_str() {
            "--restart" | "-r" => restart = true,
            other if other.starts_with('-') => return Err(format!("unknown flag {:?}", other)),
            _ => positional.push(a),
        }
    }
    if positional.len() != 2 {
        return Err("usage: devdock port <name> <n> [--restart]".to_string());
    }

    let name = positional[0].clone();
    let port: i64 = positional[1]
        .parse()
        .map_err(|_| format!("{:?} is not a port number", positional[1]))?;
    if !(1..=65535).contains(&port) {
        return Err(format!("port {} out of range 1-65535", port));
    }

    let cfg_path = config::config_path();
    let (cfg, rep) = discover::build(&cfg_path)?;
    let svc = select_one(&rep.services, &name)?.clone();

    if svc.port == port {
        println!("{} is already on port {}", svc.name, port);
        return Ok(0);
    }
    if let Some(other) = rep
        .services
        .iter()
        .find(|s| s.name != svc.name && s.port == port)
    {
        return Err(format!("port {} already used by {}", port, other.name));
    }

    let was_running = proc::status(&svc).owned;
    let (holder, holder_name) = proc::owner(port);
    if holder != 0 && !was_running {
        return Err(format!(
            "port {} is in use by {} (PID {})",
            port,
            if holder_name.is_empty() {
                "another process"
            } else {
                &holder_name
            },
            holder
        ));
    }

    let where_changed = ops::set_port(&cfg_path, &svc, port)?;
    println!(
        "{}: port {} -> {}  ({})",
        svc.name, svc.port, port, where_changed
    );
    println!("url: http://{}:{}", svc.host, port);

    if !restart {
        if was_running {
            println!(
                "running process still on the old port — restart it: devdock restart {}",
                svc.name
            );
        }
        return Ok(0);
    }
    if !was_running {
        println!("not running, nothing to bounce");
        return Ok(0);
    }

    let (_, fresh_rep) = discover::build(&cfg_path)?;
    let fresh = select_one(&fresh_rep.services, &name)?;
    proc::restart(fresh, with_tui(&cfg))?;
    println!("{}: restarted on port {}", svc.name, port);
    Ok(0)
}

fn run_config(args: &[String]) -> Result<i32, String> {
    if args.is_empty() {
        return Err("config needs a subcommand: path | edit | validate | import-zshrc".to_string());
    }
    let path = config::config_path();
    match args[0].as_str() {
        "path" => {
            println!("{}", path.to_string_lossy());
            Ok(0)
        }
        "edit" => run_edit(&path),
        "validate" => run_validate(&path),
        "import-zshrc" => run_import(&path, &args[1..]),
        other => Err(format!("unknown config subcommand {:?}", other)),
    }
}

fn run_edit(path: &Path) -> Result<i32, String> {
    if !path.exists() {
        return Err(format!(
            "no config at {} (run: devdock init)",
            path.to_string_lossy()
        ));
    }
    let editor = std::env::var("DEVDOCK_EDITOR")
        .or_else(|_| std::env::var("EDITOR"))
        .unwrap_or_else(|_| "vi".to_string());
    let status = Command::new(&editor)
        .arg(path)
        .status()
        .map_err(|e| e.to_string())?;
    if !status.success() {
        return Err(format!("{} exited with {}", editor, status));
    }
    run_validate(path)
}

fn run_validate(path: &Path) -> Result<i32, String> {
    let (_, rep) = discover::build(path)?;
    for w in &rep.warnings {
        eprintln!("warn: {}", w);
    }
    if !rep.errors.is_empty() {
        for e in &rep.errors {
            eprintln!("error: {}", e);
        }
        return Err(format!(
            "{} problem(s) in {}",
            rep.errors.len(),
            path.to_string_lossy()
        ));
    }
    println!(
        "ok  {} services, ports {}\n    {}\n",
        rep.services.len(),
        rep.ports_label(),
        path.to_string_lossy()
    );
    for svc in &rep.services {
        println!(
            "  {:<38} {:<30} {:<8} {}",
            svc.name,
            svc.url,
            svc.adapter,
            config::compact(&svc.dir)
        );
    }
    Ok(0)
}

fn run_import(path: &Path, args: &[String]) -> Result<i32, String> {
    let mut force = false;
    let mut base = "~/Documents".to_string();
    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        if a == "--force" || a == "-f" {
            force = true;
        } else if a == "--base" {
            i += 1;
            if i >= args.len() {
                return Err("--base needs a value".to_string());
            }
            base = args[i].clone();
        } else if let Some(v) = a.strip_prefix("--base=") {
            base = v.to_string();
        } else {
            return Err(format!("unknown flag {:?}", a));
        }
        i += 1;
    }

    let home = config::home();
    let zshrc_path = home.join(".zshrc");
    let count = zshrc::import_zshrc(&zshrc_path, path, &base, force)?;
    println!(
        "imported {} services from {} (base {})\n",
        count,
        zshrc_path.to_string_lossy(),
        base
    );
    run_validate(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn svc(name: &str, port: i64, group: &str) -> config::Resolved {
        config::Resolved {
            name: name.to_string(),
            dir: format!("/tmp/{}", name),
            host: format!("{}.localhost", name),
            port,
            command: "yarn run dev".to_string(),
            adapter: "generic".to_string(),
            args: Vec::new(),
            env: BTreeMap::new(),
            strict_port: true,
            group: group.to_string(),
            url: format!("http://{}.localhost:{}", name, port),
            log_path: format!("/tmp/{}.log", name),
            source: "config".to_string(),
            shell: Vec::new(),
        }
    }

    fn fixture() -> Vec<config::Resolved> {
        vec![
            svc("web", 3000, "front"),
            svc("api", 3001, "back"),
            svc("admin", 3002, "front"),
            svc("bare", 3003, ""),
        ]
    }

    fn names(list: &[&config::Resolved]) -> Vec<String> {
        list.iter().map(|s| s.name.clone()).collect()
    }

    #[test]
    fn group_target_resolves_to_its_members() {
        let services = fixture();
        let hit = select_services(&services, "front").unwrap();
        assert_eq!(names(&hit), vec!["web".to_string(), "admin".to_string()]);
    }

    #[test]
    fn service_name_beats_a_same_named_group() {
        let services = vec![svc("web", 3000, "web"), svc("api", 3001, "web")];
        let hit = select_services(&services, "web").unwrap();
        assert_eq!(names(&hit), vec!["web".to_string()]);
    }

    #[test]
    fn all_still_means_every_service() {
        let services = fixture();
        assert_eq!(select_services(&services, "all").unwrap().len(), 4);
    }

    #[test]
    fn unknown_target_lists_the_groups() {
        let services = fixture();
        let err = match select_services(&services, "zzzzzzzz") {
            Ok(_) => panic!("expected an error"),
            Err(e) => e,
        };
        assert!(err.contains("front"), "{}", err);
        assert!(err.contains("back"), "{}", err);
    }

    #[test]
    fn single_target_commands_refuse_a_group() {
        let services = fixture();
        assert!(select_one(&services, "front").is_err());
        assert_eq!(select_one(&services, "api").unwrap().name, "api");
    }

    #[test]
    fn groups_skips_services_without_one() {
        let services = fixture();
        assert_eq!(groups(&services), vec!["back", "front"]);
    }
}

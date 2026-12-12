# devdock

Start, stop and watch your local dev servers from one terminal window. Keyboard-driven, like lazygit.

The point of devdock is that **a service always runs on the port you configured**. No silent port drift. If your port is taken, it refuses and tells you who holds it, instead of quietly starting on `3002` while you keep hitting `3001` wondering why nothing loaded.

```
┌ devdock ──────────────┬ web ──────────────────────────────────────┐
│ ● web            3000 │  ready in 812 ms                          │
│ ○ api            3001 │  ➜ Local: http://web.localhost:3000       │
│ ◐ admin          3002 │                                           │
└───────────────────────┴───────────────────────────────────────────┘
  j/k move  s start/stop  r restart  o open  c copy  d remove  a add  S/X shown
```

## Install

Prebuilt binary for macOS (arm64, x86_64) and Linux (x86_64, arm64):

```sh
curl -fsSL https://raw.githubusercontent.com/galihhhp/devdock/main/install.sh | sh
```

It picks the right asset from the latest release and drops it in `~/.local/bin`.
`./install.sh --dry-run` prints what it would fetch without downloading anything.

Or build it yourself:

```sh
cargo install --git https://github.com/galihhhp/devdock
```

Or from a clone:

```sh
cargo build --release
install -m 755 target/release/devdock ~/.local/bin/devdock
```

Requirements: macOS or Linux. Rust 1.74+ to build.

### Uninstall

```sh
rm ~/.local/bin/devdock
rm -rf ~/.config/devdock ~/.local/state/devdock
```

devdock runs nothing in the background — no launchd plist, no shell hook — so the
binary and those two directories are the whole install.

## Quick start

```sh
devdock init                 # create ~/.config/devdock/config.toml
devdock scan                 # find projects with a dev script under your roots
devdock scan --write         # save what it found
devdock                      # open the TUI
```

Already have a list of services somewhere? `devdock add ~/path/to/project` registers one, picking a free port and `name.localhost` automatically.

## The port guarantee

Every service has a `port` in config. That port is the only port it will ever run on:

- the port is passed explicitly (`--port`, or `PORT` env for frameworks without a flag);
- `--strictPort` is passed where the framework supports it, so the server exits instead of incrementing;
- after starting, devdock waits for that exact port to answer. If the process exits without binding it, or the port never comes up, the process is killed and the failure is reported with the last log lines;
- duplicate ports in config are a validation error before anything spawns.

Stopping is safe too. devdock records the PID and process group it started, and only ever kills that group. If a port is held by something devdock did not start, it tells you the PID and refuses to touch it.

## Config

Two layers.

**Machine config** — `~/.config/devdock/config.toml`. Where to look, and any explicit services:

```toml
roots = ["~/Documents", "~/work"]

[services.api]
dir  = "~/code/api"
host = "api.localhost"
port = 3010
```

**Project config** — `devdock.toml` committed in the repo. The port travels with the project to any machine:

```toml
port = 3002
host = "api.localhost"
command = "yarn run dev"
```

`devdock add <dir> --project` writes this file for you. Explicit services in the machine config and discovered project files are merged by name.

Validate anytime:

```sh
devdock config validate
devdock config edit      # opens $EDITOR, validates on save
```

### Fields

| field | default | meaning |
|---|---|---|
| `port` | required | locked port, 1–65535 |
| `host` | required | hostname for `--host` and the URL |
| `dir` | service name | absolute project path (machine config only) |
| `command` | `yarn run dev` | the dev command |
| `adapter` | auto-detected | how to pass host/port |
| `args` | none | extra args appended verbatim |
| `env` | none | extra environment variables |
| `strict_port` | `true` | pass the framework's strict-port flag |
| `name` | folder name | display name override |
| `group` | none | start/stop this service with others: `devdock start <group>` |

### Defaults

`[defaults]` in the machine config applies to every service that does not override it:

```toml
[defaults]
shell = "/bin/zsh"      # "" execs the command without a shell
log_dir = "~/.logs"
log_max_mb = 10         # rotate <name>.log to <name>.log.1 past this size
port_start = 3000       # first port `add` and `scan` try
host_suffix = ".test"   # host pattern for new services (default .localhost)
scan_depth = 2          # folder levels `scan` walks under each root
with_tui = false        # keep the framework's own terminal UI
```

| field | default | meaning |
|---|---|---|
| `shell` | `$SHELL` | shell used to launch commands |
| `log_dir` | state dir | where service logs live |
| `command` | auto-detected | dev command for services without one |
| `adapter` | auto-detected | force one adapter for every service |
| `strict_port` | `true` | pass the framework's strict-port flag |
| `with_tui` | `false` | keep the framework's own terminal UI |
| `log_max_mb` | `10` | log rotation threshold |
| `port_start` | `3000` | first port tried by `add` and `scan` |
| `host_suffix` | `.localhost` | host suffix for new services |
| `host` | none | fixed host for every new service, overrides `host_suffix` |
| `scan_depth` | `1` | levels walked under each root |

Edits made by `add`, `port`, `remove` and `scan --write` touch only the key they
change, so comments you add to `config.toml` survive.

`<name>.localhost` resolves to `127.0.0.1` on macOS and in every browser, but a
few Linux setups only special-case the bare `localhost`. If `devdock doctor`
reports a host that does not resolve, set `host = "localhost"` under `[defaults]`
and every new service uses that instead of a per-service subdomain.

### Groups

A group is just a name on a service. Give two or more services the same `group` and they move together:

```toml
[services.web]
group = "shop"
port = 3000

[services.api]
group = "shop"
port = 3001
```

```sh
devdock start shop     # both, in parallel
devdock stop shop
devdock groups         # shop: api, web
```

A service name always wins over a group name. `status`, `logs`, `port` and `remove` take one service, so they refuse a group and list its members instead.

## Adapters

devdock knows how to pass a host and port to:

`nuxt` · `vite` · `next` · `angular` · `astro` · `remix` · `cra` · `generic`

Detection reads `package.json`. Unknown stacks fall back to `generic`, which sets `PORT` — and the post-start port check still applies, so the guarantee holds either way. Override with `adapter = "vite"`.

## Commands

| command | what it does |
|---|---|
| `devdock` | open the TUI |
| `devdock list [--json]` | services and their status |
| `devdock start\|stop\|restart <name\|group\|all>` | control services, one process per service in parallel |
| `devdock status <name>` | exit 0 when running on its port, 3 when not |
| `devdock logs <name> [-f]` | print or follow the log |
| `devdock add <dir>` | register a project (`--project`, `--port`, `--host`, `--name`, `--group`) |
| `devdock remove <name>` | stop and unregister |
| `devdock port <name> <n>` | change the locked port (`--restart`) |
| `devdock scan [--write]` | find projects under your roots |
| `devdock names` | service names, one per line |
| `devdock groups` | group names with their services |
| `devdock completions <shell>` | completion script for zsh, bash or fish |
| `devdock config path\|edit\|validate` | config helpers |
| `devdock doctor` | check config, dirs, ports, adapters and log sizes |
| `devdock version` | print the version |

### TUI keys

`j`/`k` or arrows move · `s` start/stop · `r` restart · `o` open in browser · `c` copy URL · `d` remove (asks first) · `a` add a project with the folder picker · `S`/`X` start/stop everything shown (narrow it with `/`) · `/` filter · `g`/`G` top/bottom · `q` quit

Logs live in `~/.local/state/devdock/logs/<name>.log`. Service state lives in `~/.local/state/devdock/`. A log that grows past `log_max_mb` is rotated to `<name>.log.1` on the next start.

## Shell completion

```sh
# zsh
devdock completions zsh > ~/.zfunc/_devdock

# bash
devdock completions bash > /etc/bash_completion.d/devdock

# fish
devdock completions fish > ~/.config/fish/completions/devdock.fish
```

Service-taking commands complete from `devdock names`.

Wrong names get suggestions: `devdock start adm` → `did you mean: admin-panel?`

## Environment

| variable | purpose |
|---|---|
| `DEVDOCK_CONFIG` | override the config path |
| `DEVDOCK_STATE` | override the state directory |
| `DEVDOCK_EDITOR` | editor for `config edit` (falls back to `$EDITOR`, then `vi`) |
| `XDG_CONFIG_HOME`, `XDG_STATE_HOME` | respected |

Services start through `$SHELL -lc` so your normal `PATH` (nvm, corepack, mise) is present. Set `shell = ""` in defaults to skip the shell and exec the command directly.

## Rex integration (optional)

Toggle devdock as a floating pane from [rex](https://www.superlogical.com/rex).

1. Copy the plugin into your rex config directory:

   cp rex/devdock.lua ~/.config/rex/devdock.lua

2. Load it at the end of `~/.config/rex/init.lua`:

   dofile(os.getenv("HOME") .. "/.config/rex/devdock.lua").setup({ key = "cmd+shift+s" })

3. Reload and confirm:

   rex config reload
   rex keymap | grep devdock

Then `cmd+shift+s` opens devdock in a floating layer, focused on the
current pane's directory. Pressing it again hides it.

Options passed to `setup`:

| key     | default        | meaning                             |
|---------|----------------|-------------------------------------|
| key     | cmd+shift+s    | key binding, nil to disable         |
| command | resolved       | devdock binary, looked up on PATH   |
| ratio   | 0.4            | split size when float is false      |
| float   | true           | floating layer instead of a split   |
| bounds  | {0,0,1,1}      | floating layer bounds               |

Pick a key that is free on your machine. Shortcuts set in the rex client
app take priority over `init.lua`, so a key that already does something in
rex will keep doing that.

## Why not just run `yarn dev`?

Because after four projects you stop remembering which one is on which port, and `lsof` is not a dashboard. devdock keeps the list, keeps the ports honest, and puts the log next to the status.

## Release

`./release.sh` does the git work; you run it, nothing is pushed automatically.

```sh
./release.sh push                  # push the current branch
./release.sh release patch         # bump, tag, push, create the GitHub release
./release.sh release minor         # same, minor bump
./release.sh gh                    # just the GitHub release for the newest tag
./release.sh release --dry-run     # print the commands, change nothing
```

`release` refuses on a dirty tree and on an existing tag, runs `./build.sh` (which
fails on warnings) before tagging, and uploads the locally built binary as
`devdock-<os>-<arch>`. A failed push leaves the local tag behind: re-run the push
with `git push origin <tag>`.

## License

MIT

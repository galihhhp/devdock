#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"

REMOTE=${REMOTE:-origin}
DRY=0

usage() {
  cat <<'EOF'
release.sh push                     push the current branch to origin
release.sh release [bump]           bump, tag, push, then create the GitHub
                                    release (bump = patch|minor|major|x.y.z)
release.sh gh [tag]                 create the GitHub release for a tag if CI
                                    did not (default: the newest local tag)

options:
  --dry-run    print the commands instead of running them
  -h, --help   this text
EOF
}

say() { printf '\033[36m%s\033[0m\n' "$*"; }

run() {
  say "+ $*"
  [ "$DRY" = 1 ] || "$@"
}

need_clean() {
  if [ -n "$(git status --porcelain)" ]; then
    echo "release.sh: working tree is dirty, commit first" >&2
    git status --short >&2
    exit 1
  fi
}

current_version() {
  python3 - <<'PY'
import re, pathlib
text = pathlib.Path("Cargo.toml").read_text()
m = re.search(r'^version = "([^"]+)"', text, re.M)
print(m.group(1) if m else "0.0.0")
PY
}

next_version() {
  python3 - "$1" "$2" <<'PY'
import sys
want, now = sys.argv[1], sys.argv[2]
major, minor, patch = (int(x) for x in now.split(".")[:3])
if want == "major":
    print(f"{major + 1}.0.0")
elif want == "minor":
    print(f"{major}.{minor + 1}.0")
elif want == "patch":
    print(f"{major}.{minor}.{patch + 1}")
elif want.count(".") == 2:
    print(want)
else:
    sys.exit(f"not a version or bump: {want}")
PY
}

bump_version() {
  python3 - "$1" <<'PY'
import re, sys, pathlib
new = sys.argv[1]
p = pathlib.Path("Cargo.toml")
text = p.read_text()
out, done = [], False
for line in text.splitlines():
    if not done and re.match(r'^version = "', line):
        line = f'version = "{new}"'
        done = True
    out.append(line)
p.write_text("\n".join(out) + "\n")
print(f"Cargo.toml version = {new}")
PY
}

latest_tag() {
  git describe --tags --abbrev=0 2>/dev/null || echo ""
}

cmd_push() {
  local branch
  branch=$(git rev-parse --abbrev-ref HEAD)
  run git push -u "$REMOTE" "$branch"
}

cmd_release() {
  local bump=${1:-patch}
  local now new tag
  now=$(current_version)
  new=$(next_version "$bump" "$now")
  tag="v$new"

  need_clean

  if git rev-parse -q --verify "refs/tags/$tag" >/dev/null; then
    echo "release.sh: tag $tag already exists" >&2
    exit 1
  fi

  say "releasing $now -> $new"

  if [ "$DRY" = 1 ]; then
    say "+ set Cargo.toml version to $new"
  else
    bump_version "$new"
  fi
  run cargo check --all-targets --message-format short
  run ./build.sh

  run git add Cargo.toml Cargo.lock
  run git commit -m "chore(release): $tag"
  run git tag -a "$tag" -m "$tag"

  local branch
  branch=$(git rev-parse --abbrev-ref HEAD)
  run git push "$REMOTE" "$branch"
  run git push "$REMOTE" "$tag"

  say "CI builds the release assets for $tag from .github/workflows/release.yml"
  say "watch it with: gh run watch"
  if [ "$DRY" = 1 ]; then
    say "dry run: nothing published"
  fi
}

cmd_gh() {
  local tag=${1:-$(latest_tag)}
  if [ -z "$tag" ]; then
    echo "release.sh: no tag found locally, run 'release.sh release' first" >&2
    exit 1
  fi

  say "creating the release for $tag (CI attaches the binaries)"
  run gh release create "$tag" --title "devdock $tag" --generate-notes
}

ACTION=${1:-}
[ $# -gt 0 ] && shift || true

ARGS=()
for arg in "$@"; do
  case "$arg" in
    --dry-run) DRY=1 ;;
    -h | --help) usage; exit 0 ;;
    *) ARGS+=("$arg") ;;
  esac
done

case "$ACTION" in
  push) cmd_push ;;
  release) cmd_release "${ARGS[0]:-patch}" ;;
  gh) cmd_gh "${ARGS[0]:-}" ;;
  "" | -h | --help) usage ;;
  *)
    echo "release.sh: unknown command '$ACTION'" >&2
    usage
    exit 1
    ;;
esac

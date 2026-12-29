#!/usr/bin/env bash
# Tests what scripts/release.sh decides, in a throwaway repository with a
# stand-in for cargo: `Cargo.lock` lists "name version" lines, those marked
# "build" are not in the program, and `cargo update` takes them from $UPDATE.
set -euo pipefail
script="$(dirname "$(readlink -f "${BASH_SOURCE[0]}")")/release.sh"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
mkdir "$tmp/bin" "$tmp/repo"
cat >"$tmp/bin/cargo" <<'STUB'
#!/usr/bin/env bash
case "$*" in
  tree*) dir="$(dirname "$3")"; echo "rocas v1.2.3 (/x)"; awk '!/build/ { print $1 " v" $2 }' "$dir/Cargo.lock" ;;
  "update --workspace"*) ;;
  update) [[ -z "$UPDATE" ]] || printf '%b' "$UPDATE" >Cargo.lock ;;
esac
STUB
printf '#!/usr/bin/env bash\ntouch CHANGELOG.md\n' >"$tmp/bin/git-cliff"
chmod +x "$tmp/bin/"*
export PATH="$tmp/bin:$PATH" UPDATE=""
export GIT_AUTHOR_NAME=t GIT_AUTHOR_EMAIL=t@t GIT_COMMITTER_NAME=t GIT_COMMITTER_EMAIL=t@t
export GIT_CONFIG_GLOBAL=/dev/null

# A repository released as v1.2.3, then the changes made by the function $1.
repo() {
  rm -rf "$tmp/repo"
  mkdir -p "$tmp/repo/scripts" "$tmp/repo/crates/rocas/src" "$tmp/repo/crates/rocas/tests"
  cd "$tmp/repo"
  cp "$script" scripts/
  printf '[workspace.package]\nversion = "1.2.3"\n' >Cargo.toml
  printf 'libc 0.2.1\ntoml 1.0.0 build\n' >Cargo.lock
  touch CHANGELOG.md crates/rocas/src/main.rs
  git init --quiet .
  git add .
  git commit --quiet -m "chore(release): v1.2.3"
  git tag v1.2.3
}
change() {
  mkdir -p "$(dirname "$1")"
  echo "$2" >"$1"
  git add .
  git commit --quiet -m "$3"
}
# expect NAME VERSION BUMP: what the script prints, and whether it says so in
# Cargo.toml too.
expect() {
  local got
  got="$(scripts/release.sh "$3" 2>"$tmp/log")" || got=failed
  [[ "$got" == "$2" ]] || { echo "release-test: $1: expected '$2', got '$got'" >&2; cat "$tmp/log" >&2; exit 1; }
  [[ "$2" == failed || -z "$(git status --porcelain)" ]] || { echo "release-test: $1: left changes behind" >&2; exit 1; }
  [[ -z "$2" || "$2" == failed ]] || grep -q "^version = \"$2\"" Cargo.toml || { echo "release-test: $1: version not set" >&2; exit 1; }
}

repo; expect "nothing changed" "" dependencies
repo; UPDATE='libc 0.2.2\ntoml 1.0.0 build\n' expect "a crate in the program changed" 1.2.4 dependencies
[[ "$(git log --format=%s -n 2 | tail -1)" == "chore(deps): update libc 0.2.1 to 0.2.2" ]]
repo; UPDATE='libc 0.2.10\nnew 1.0.0\n' expect "a crate came in" 1.2.4 dependencies
[[ "$(git log --format=%s -n 2 | tail -1)" == "chore(deps): update libc 0.2.1 to 0.2.10, added new 1.0.0" ]]
repo; UPDATE='libc 0.2.1\ntoml 1.1.0 build\n' expect "only a build tool changed" "" dependencies
repo; UPDATE='libc 0.2.0\n' expect "a crate would go back" failed dependencies
repo; change Cargo.lock $'libc 0.2.1\nsys 0.6.0\nsys 0.9.0\nrc 1.0.0-rc.1' "x"; git tag -f v1.2.3 >/dev/null
UPDATE='libc 0.2.1\nsys 0.9.0\nrc 1.0.0\n' expect "one of two versions went, a pre-release was finished" 1.2.4 dependencies
[[ "$(git log --format=%s -n 2 | tail -1)" == "chore(deps): update rc 1.0.0-rc.1 to 1.0.0, sys 0.6.0/0.9.0 to 0.9.0" ]]
repo; change Cargo.lock "libc 0.2.2" "fix(deps): update libc"; expect "a merged security update" 1.2.4 dependencies
repo; change crates/rocas/src/main.rs x "feat: x"
UPDATE='libc 0.2.2\n' expect "unreleased code" "" dependencies
expect "released by hand" 1.3.0 minor
repo; change crates/rocas/tests/e2e.rs x "test: x"; change README.md x "docs: x"
UPDATE='libc 0.2.2\n' expect "changes users never get" 1.2.4 dependencies
repo; expect "major" 2.0.0 major
repo; git checkout --quiet -b other; change README.md x "docs: x"; git tag v1.2.4; git checkout --quiet -
expect "the next tag is taken" failed patch
repo; git tag -d v1.2.3 >/dev/null; git tag v1.2.2; expect "tag and version differ" failed patch
repo; echo x >>Cargo.toml; expect "uncommitted changes" failed patch
echo "release-test: ok"

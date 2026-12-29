#!/usr/bin/env bash
# Commits a release: the new version, the lock file and the changelog. Pushes
# and tags nothing, so it can be tried in any clone.
#
#   scripts/release.sh dependencies|patch|minor|major [NOTES_FILE]
#
# Prints the new version, or nothing when there is nothing to release. Says why
# on stderr, and writes the release notes to NOTES_FILE.
#
# `dependencies` runs every month (.github/workflows/release.yml). It updates
# the dependencies first and only releases when that changes the program and
# main holds nothing else that users do not have yet: people's unfinished work
# must not go out with it. The others release main as it is.
set -euo pipefail
cd "$(dirname "$(dirname "$(readlink -f "${BASH_SOURCE[0]}")")")"

say() { echo "$*" >&2; }
fail() {
  say "error: $*"
  exit 1
}

# The crates in the program built from the folder $1, "name version" each.
# Leaves out our own, and what only the build or the tests use.
crates_in() {
  cargo tree --manifest-path "$1/Cargo.toml" --locked --package rocas --edges normal \
    --target all --prefix none | awk '!/ \(\// && NF { print $1, substr($2, 2) }' | sort -u
}

bump="${1:-}"
notes="${2:-/dev/null}"
[[ "$bump" =~ ^(dependencies|patch|minor|major)$ ]] ||
  fail "usage: scripts/release.sh dependencies|patch|minor|major [NOTES_FILE]"
[[ -z "$(git status --porcelain --untracked-files=no)" ]] || fail "commit your changes first"

last="$(git describe --tags --abbrev=0 --match 'v[0-9]*')"
version="$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml)"
[[ "$version" =~ ^([0-9]+)\.([0-9]+)\.([0-9]+)$ ]] || fail "cannot count on from '$version'"
major="${BASH_REMATCH[1]}" minor="${BASH_REMATCH[2]}" patch="${BASH_REMATCH[3]}"
[[ "$last" == "v$version" ]] ||
  fail "Cargo.toml has version $version, but the last release is $last"

case "$bump" in
  major) next="$((major + 1)).0.0" ;;
  minor) next="$major.$((minor + 1)).0" ;;
  *) next="$major.$minor.$((patch + 1))" ;;
esac
! git rev-parse --quiet --verify "refs/tags/v$next" >/dev/null ||
  fail "v$next exists already, but is not part of this branch"

if [[ "$bump" == dependencies ]]; then
  unreleased="$(git diff --name-only "$last" HEAD -- Cargo.toml crates ':(exclude,glob)crates/*/tests/**')"
  if [[ -n "$unreleased" ]]; then
    say "No release: main has changes that are not in $last yet. Release them by hand, with patch, minor or major."
    say "$unreleased"
    exit 0
  fi

  released="$(mktemp -d)"
  trap 'rm -rf "$released"' EXIT
  git archive "$last" | tar -x -C "$released"

  # A version that turns out to be broken or malicious is mostly withdrawn
  # within days, and here nobody looks at it before it is released.
  CARGO_REGISTRY_GLOBAL_MIN_PUBLISH_AGE="${ROCAS_MIN_AGE:-14 days}" cargo update >&2

  crates_in "$released" >"$released/old"
  crates_in . >"$released/new"
  # "libc 0.2.191 to 0.2.192", "added x 1.0.0", "removed y 2.0.0". A crate that
  # is in there in several versions counts with all of them.
  changes="$(awk '
    !($1 in seen) { seen[$1]; order[++n] = $1 }
    FNR == NR { old[$1] = old[$1] (old[$1] ? "/" : "") $2; next }
    { new[$1] = new[$1] (new[$1] ? "/" : "") $2 }
    END {
      for (i = 1; i <= n; i++) {
        name = order[i]
        if (old[name] == new[name]) continue
        if (!old[name]) print "added " name " " new[name]
        else if (!new[name]) print "removed " name " " old[name]
        else print name " " old[name] " to " new[name]
      }
    }' "$released/old" "$released/new")"
  if [[ -z "$changes" ]]; then
    git checkout --quiet Cargo.lock
    say "No release: the dependencies in the program are the same as in $last."
    exit 0
  fi
  # Cargo before 1.103 goes back to an older version when the locked one is
  # younger than the minimum age.
  while read -r name old _ new; do
    # With several versions of one crate there is no telling which one went.
    [[ "$name" == added || "$name" == removed || "$old$new" == */* ]] && continue
    # sort puts "1.0.0~rc" before "1.0.0", but "1.0.0-rc" after it.
    [[ "$(printf '%s\n%s\n' "${old/-/\~}" "${new/-/\~}" | sort -V | tail -1)" == "${new/-/\~}" ]] ||
      fail "the update takes $name from $old back to $new"
  done <<<"$changes"
  if ! git diff --quiet Cargo.lock; then
    git commit --quiet -m "chore(deps): update $(paste -sd, <<<"$changes" | sed 's/,/, /g')" Cargo.lock
  fi
fi

sed -i "s/^version = \"$version\"\$/version = \"$next\"/" Cargo.toml
cargo update --workspace --quiet
git cliff --tag "v$next" --output CHANGELOG.md
git cliff --tag "v$next" --unreleased --strip header --output "$notes"
git commit --quiet -m "chore(release): v$next" Cargo.toml Cargo.lock CHANGELOG.md
echo "$next"

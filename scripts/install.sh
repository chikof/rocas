#!/bin/sh
# Installs or updates rocas on macOS and Linux, for the user who runs it:
#   curl -fsSL https://raw.githubusercontent.com/chikof/rocas/main/scripts/install.sh | sh
#
# ROCAS_DIR is the folder to install into, ~/.local/bin unless set.
set -eu

fail() {
  echo "rocas: $*" >&2
  exit 1
}

# In a function, so that a download cut off half-way runs nothing.
main() {
  case "$(uname -s)" in
    Linux) system=unknown-linux-gnu ;;
    Darwin) system=apple-darwin ;;
    *) fail "this script is for macOS and Linux; on Windows use rocas-setup.exe" ;;
  esac
  case "$(uname -m)" in
    x86_64 | amd64) machine=x86_64 ;;
    arm64 | aarch64) machine=aarch64 ;;
    *) fail "there is no build for $(uname -m)" ;;
  esac
  folder="${ROCAS_DIR:-$HOME/.local/bin}"
  releases=https://github.com/chikof/rocas/releases

  # Where "latest" leads to names the version.
  tag="$(curl -fsSLI -o /dev/null -w '%{url_effective}' "$releases/latest")"
  tag="${tag##*/}"
  case "$tag" in v[0-9]*) ;; *) fail "cannot find the latest release" ;; esac
  archive="rocas-$tag-$machine-$system.tar.gz"

  work="$(mktemp -d)"
  trap 'rm -rf "$work"' EXIT
  echo "Downloading rocas $tag"
  curl -fsSL -o "$work/$archive" "$releases/download/$tag/$archive"
  curl -fsSL -o "$work/SHA256SUMS" "$releases/download/$tag/SHA256SUMS"
  (
    cd "$work"
    grep " [ *]$archive\$" SHA256SUMS >sum || fail "SHA256SUMS does not list $archive"
    if command -v sha256sum >/dev/null; then sha256sum -c sum; else shasum -a 256 -c sum; fi >/dev/null ||
      fail "the download does not match its checksum"
    tar -xzf "$archive" rocas
  )

  mkdir -p "$folder"
  # Beside the old one first: a running program can be replaced, not written.
  cp "$work/rocas" "$folder/.rocas-new"
  chmod 755 "$folder/.rocas-new"
  version="$("$folder/.rocas-new" --version)" || {
    rm -f "$folder/.rocas-new"
    fail "this build does not run on your system; the installed rocas, if any, is unchanged"
  }
  mv -f "$folder/.rocas-new" "$folder/rocas"
  echo "Installed $version in $folder"

  # The old one would go on with the old program. 3.0.0 knows no 'quit'.
  if [ "$version" != "rocas 3.0.0" ]; then
    stopped="$("$folder/rocas" quit)" || echo "A running rocas could not be stopped. Stop it yourself."
    [ -z "$stopped" ] || echo "The rocas that was running has been stopped. Start it again in the settings."
  fi

  case ":$PATH:" in
    *":$folder:"*) echo "Next: rocas settings" ;;
    *)
      echo "Next: $folder/rocas settings"
      echo "To type only 'rocas', add $folder to your PATH."
      ;;
  esac
}

main "$@"

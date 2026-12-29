#!/usr/bin/env bash
# Starts rocas as a login does and uses its icon the way a person would. For a
# Mac nobody works on, such as in CI: it changes the user's own rocas.
#   installer/test-macos.sh PROGRAM FOLDER_FOR_PICTURES
set -euo pipefail
program="$(cd "$(dirname "$1")" && pwd)/$(basename "$1")"
mkdir -p "$2"
pictures="$(cd "$2" && pwd)"
box="$(mktemp -d)"
mkdir "$box/in" "$box/out"
config="$box/rocas.toml"
log="$box/rocas.log"
agent="$HOME/Library/LaunchAgents/Rocas.plist"

finish() {
  local code=$?
  screencapture -x "$pictures/end.png" || true
  [[ $code -eq 0 ]] || cat "$log" || true
  launchctl bootout "gui/$UID/Rocas" 2>/dev/null || true
  pkill -f "rocas.* settings" || true
  rm -rf "$box" "$agent"
}
trap finish EXIT

await() {
  local what="$1"
  shift
  for _ in $(seq 100); do
    if "$@" 2>/dev/null; then
      echo "ok: $what"
      return
    fi
    sleep 0.2
  done
  echo "timed out: $what" >&2
  exit 1
}
# Clicks a line of the menu, or one of its submenu.
choose() {
  local line="menu item \"$1\" of menu 1 of icon"
  [[ $# -eq 1 ]] || line="menu item \"$2\" of menu 1 of $line"
  osascript >/dev/null <<SCRIPT
tell application "System Events" to tell process "rocas"
  -- The last menu bar holds the icons; rocas has no menu of its own before it.
  repeat 50 times
    if (count of menu bars) > 0 then exit repeat
    delay 0.2
  end repeat
  set icon to menu bar item 1 of last menu bar
  ignoring application responses
    click icon
  end ignoring
  delay 1
  do shell script "screencapture -x '$pictures/menu.png'"
  click $line
end tell
SCRIPT
}

cat >"$config" <<TOML
[watcher]
watch_paths = ["$box/in"]
settle_ms = 200
[misc]
check_for_updates = false
[[rules]]
name = "Texts"
patterns = ["*.txt"]
destination = "$box/out"
TOML
"$program" --config "$config" autostart on
launchctl bootstrap "gui/$UID" "$agent"
await "it runs after a login" grep -q "Watching" "$log"
echo x >"$box/in/one.txt"
await "a file is moved" test -e "$box/out/one.txt"

osascript -e 'tell application "System Events" to tell process "rocas" to get {name, description} of every menu bar item of every menu bar' || true
choose "Pause"
await "the menu pauses it" grep -q "Paused" "$log"
echo x >"$box/in/two.txt"
sleep 2
await "a pause holds files back" test -e "$box/in/two.txt"
choose "Pause"
await "it goes on after the pause" test -e "$box/out/two.txt"
choose "Settings"
settings() { pgrep -f "rocas.* settings" >/dev/null; }
await "the menu opens the settings" settings
# The title is that of the page, so it has loaded.
page() {
  screencapture -x "$pictures/settings.png"
  osascript -e 'tell application "System Events" to get name of every window of (every process whose visible is true)' | tee "$pictures/windows.txt" | grep -q "Rocas settings"
}
await "the browser shows the settings" page
choose "Rules" "Texts"
await "the menu switches a rule off" grep -q "enabled = false" "$config"
choose "Quit"
await "the menu ends it" grep -q "Stopping rocas" "$log"
gone() { ! launchctl print "gui/$UID/Rocas" | grep -q "state = running"; }
await "the process is gone" gone
await "the settings stay open" settings

# The page in Safari, by its own test driver: pictures of the screen show no web
# pages on the Macs of GitHub.
osascript -e 'quit app "Safari"' || true
sleep 3
sudo safaridriver --enable
safaridriver -p 4455 &
driver=$!
ROCAS_NO_BROWSER=1 "$program" --config "$config" settings >"$box/url.txt" &
await "the settings have an address" grep -q http "$box/url.txt"
url="$(sed -n "s/^Settings: //p" "$box/url.txt")"
ask() { curl -sS --fail-with-body "http://127.0.0.1:4455/session$1" -d "$2"; }
await "Safari can be driven" curl -s -o /dev/null http://127.0.0.1:4455/status
ask "" '{"capabilities":{"alwaysMatch":{"browserName":"safari"}}}' >"$box/session.json" || {
  cat "$box/session.json"
  exit 1
}
session="/$(jq -r .value.sessionId "$box/session.json")"
ask "$session/url" "{\"url\":\"$url\"}" >/dev/null
script() { ask "$session/execute/sync" "$(jq -n --arg s "$1" '{script:$s,args:[]}')" | jq -r .value; }
shown() { script "return document.body.innerText" | tee "$pictures/safari.txt" | grep -q "Texts"; }
await "Safari shows the rule" shown
script "document.querySelector('#rules input[type=checkbox]').click(); document.getElementById('save').click()" >/dev/null
on() { ! grep -q "enabled = false" "$config"; }
await "Safari switches the rule on and saves" on
curl -sS "http://127.0.0.1:4455/session$session/screenshot" | jq -r .value | base64 -d >"$pictures/safari.png"
curl -sS -X DELETE "http://127.0.0.1:4455/session$session" >/dev/null
kill "$driver"

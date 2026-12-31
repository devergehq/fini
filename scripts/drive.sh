#!/usr/bin/env bash
# Drive a throwaway debug copy of Fini the way a person would: menu clicks and
# keys, then a screenshot of its windows. Everything it writes is in
# target/drive.
#
#   scripts/drive.sh start [--fresh]     build and start the copy
#   scripts/drive.sh menus               list its menu items: top|item|enabled (most are
#                                        off while it is not in front)
#   scripts/drive.sh menu "File" "Close" click a menu item
#   scripts/drive.sh keys cmd+shift+n    send one key (cmd, shift, alt, ctrl)
#   scripts/drive.sh windows             list its windows: name|x,y|w,h
#   scripts/drive.sh front               bring it to the front
#   scripts/drive.sh shot [name]         save its windows to target/drive/<name>-N.png
#   scripts/drive.sh stop                stop it
#
# The copy shows the design's offline mail (FINI_STAY, see design_capture.rs):
# no account, no Keychain, no Google. FINI_SUPPORT_DIR holds its store, cache and
# logs. HOME is a folder of its own too, for what goes by HOME: attachments
# saved to Downloads, and updates. The installed Fini's files are not touched.
#
# Clicks and keys need Accessibility for target/drive/FiniDriver.app (see
# drive-helper.swift), screenshots need Screen Recording for the terminal.
# Checks without a screen: scripts/drive-test.sh
set -euo pipefail
unset CDPATH
ROOT="$(cd "$(dirname "$0")/.." && pwd -P)"
OUT="$ROOT/target/drive"
HOME_DIR="$OUT/home"
PIDFILE="$OUT/pid"
BIN="$ROOT/target/debug/fini-app"
APP="$OUT/FiniDriver.app"
HELPER="$APP/Contents/MacOS/FiniDriver"

die() { echo "drive.sh: $*" >&2; exit 1; }
usage() { sed -n '2,15s/^# \{0,1\}//p' "$0" >&2; exit 2; }

[[ -f "$ROOT/Cargo.toml" && -d "$ROOT/crates/fini-app" ]] || die "not in a Fini checkout"
# A link here would send what is written, or deleted, somewhere else.
for d in "$ROOT/target" "$OUT" "$HOME_DIR" "$APP" "$PIDFILE"; do
  [[ ! -L "$d" ]] || die "$d is a link"
done
mkdir -p "$OUT/tmp"
export TMPDIR="$OUT/tmp"

# Built again only when its source changes: a new build needs a new grant.
helper() {
  local want
  want="$(shasum -a 256 <"$ROOT/scripts/drive-helper.swift" | cut -d' ' -f1)"
  [[ -x "$HELPER" && "$(cat "$OUT/helper.sha" 2>/dev/null)" == "$want" ]] && return
  [[ "$ROOT" != *[\"\\]* ]] || die "the checkout's path has a quote or a backslash"
  rm -rf "$APP" "$OUT/helper.sha"
  mkdir -p "$APP/Contents/MacOS"
  printf 'let checkout = "%s"\n' "$ROOT" >"$OUT/tmp/checkout.swift"
  cp "$ROOT/scripts/drive-helper.swift" "$OUT/tmp/main.swift"
  swiftc -O -module-cache-path "$OUT/tmp/modules" -o "$HELPER" "$OUT/tmp/checkout.swift" "$OUT/tmp/main.swift"
  cat >"$APP/Contents/Info.plist" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>au.com.deverge.fini.drive-helper</string>
<key>CFBundleName</key><string>FiniDriver</string>
<key>CFBundleExecutable</key><string>FiniDriver</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>LSUIElement</key><true/>
</dict></plist>
PLIST
  # The hardened runtime keeps other programs from loading code into it.
  codesign --force --sign - --options runtime "$APP" 2>/dev/null
  echo "$want" >"$OUT/helper.sha"
}

# The copy's process id, if the pid file still names our copy: ids are reused.
pid() {
  local p
  [[ -f "$PIDFILE" ]] || return 1
  p="$(cat "$PIDFILE")"
  [[ "$p" =~ ^[1-9][0-9]*$ ]] || return 1
  helper
  "$HELPER" check "$p" >/dev/null || return 1
  echo "$p"
}
running() { pid || die "no copy of this checkout is running (scripts/drive.sh start)"; }

# Through `open`, macOS judges the helper by its own grant, not the terminal's.
# `open` warns when the helper ends at once; the answer says whether it worked.
ask() {
  local out
  out="$(mktemp "$OUT/tmp/answer.XXXXXX")"
  open -W -n -g --stdout "$out" --stderr "$out" "$APP" --args "$@" 2>"$OUT/tmp/open.log" || true
  if [[ "$(tail -n 1 "$out")" == ok ]]; then sed '$d' "$out"; rm -f "$out"; return; fi
  local why
  why="$(cat "$out")"
  rm -f "$out"
  die "${why:-the helper gave no answer}"
}

command="${1:-}"
[[ $# -gt 0 ]] && shift
case "$command:$#" in
start:0 | start:1)
  [[ $# -eq 0 || "$1" == --fresh ]] || usage
  if p="$(pid)"; then
    [[ $# -eq 0 ]] || die "stop the running copy first"
    echo "already running: $p"
    exit 0
  fi
  helper
  (cd "$ROOT" && CARGO_TARGET_DIR="$ROOT/target" cargo build -q -p fini-app)
  [[ $# -eq 0 ]] || rm -rf "$HOME_DIR"
  mkdir -p "$HOME_DIR/support" "$HOME_DIR/tmp"
  HOME="$HOME_DIR" TMPDIR="$HOME_DIR/tmp" FINI_SUPPORT_DIR="$HOME_DIR/support" \
    FINI_CAPTURE="$HOME_DIR/unused.png" FINI_STAY=1 FINI_SCENE="${DRIVE_SCENE:-inbox}" \
    nohup "$BIN" >"$OUT/stdout.log" 2>&1 </dev/null &
  echo $! >"$PIDFILE"
  for _ in $(seq 1 40); do
    sleep 0.25
    if p="$(pid)" && [[ -n "$("$HELPER" window-ids "$p")" ]]; then
      echo "started $p"
      exit 0
    fi
  done
  die "no window after 10 s, see $OUT/stdout.log"
  ;;
stop:0)
  if p="$(pid)"; then kill "$p" && echo "stopped $p"; else echo "not running"; fi
  rm -f "$PIDFILE"
  ;;
menus:0 | windows:0 | front:0)
  p="$(running)"
  ask "$command" "$p"
  ;;
menu:2 | keys:1)
  p="$(running)"
  ask "$command" "$p" "$@"
  sleep 0.8 # the window draws
  ;;
shot:0 | shot:1)
  name="${1:-shot}"
  [[ "$name" =~ ^[A-Za-z0-9_-]+$ ]] || die "a name has letters, digits, - and _ only"
  p="$(running)"
  i=0
  for id in $("$HELPER" window-ids "$p"); do
    screencapture -x -o -l "$id" "$OUT/$name-$i.png"
    echo "$OUT/$name-$i.png"
    i=$((i + 1))
  done
  [[ $i -gt 0 ]] || die "no windows on screen"
  ;;
*) usage ;;
esac

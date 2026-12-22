#!/usr/bin/env bash
# Drive a real, isolated Fini (debug build) the way a person would: menu clicks
# and keystrokes through System Events, then a screenshot of its windows.
#
#   scripts/drive.sh start            build, launch with a throwaway data folder
#   scripts/drive.sh menu "Fini" "About Fini"     click a menu item (path of titles)
#   scripts/drive.sh menus            list every menu item: top|item|enabled
#   scripts/drive.sh keys "cmd+w"     send a keystroke (cmd/shift/alt/ctrl + key)
#   scripts/drive.sh windows          list windows: name|x,y|w,h
#   scripts/drive.sh shot <name>      screenshot every Fini window to target/drive/<name>-N.png
#   scripts/drive.sh stop             quit the copy this script started
#
# Isolation: a debug build keeps secrets under the dev Keychain service
# (dev.fini.Fini, login keychain), never the release build's items, and
# FINI_SUPPORT_DIR/STORE_DIR/CACHE_DIR point at target/drive/home. Your
# installed Fini, its mail, settings and Keychain are never touched.
# Needs Accessibility permission for the app running this script.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
OUT="$ROOT/target/drive"
HOME_DIR="$OUT/home"
PIDFILE="$OUT/pid"
PROC="fini-app"
mkdir -p "$OUT"

pid() { [[ -f "$PIDFILE" ]] && kill -0 "$(cat "$PIDFILE")" 2>/dev/null && cat "$PIDFILE"; }

# UI scripting runs inside FiniDriver.app, a tiny applet with its own
# Accessibility grant: macOS credits clicks to the app that launched the
# script, and a terminal or agent session started before a grant never gains
# it. The applet reads $OUT/cmd.applescript, runs it, writes $OUT/cmd.out.
# Built once and kept (rebuilding changes its signature and loses the grant).
DRIVER="${FINI_DRIVER_APP:-$HOME/Library/Application Support/FiniDriver/FiniDriver.app}"
ensure_driver() {
  [[ -d "$DRIVER" ]] && return
  mkdir -p "$(dirname "$DRIVER")"
  cat >"$OUT/driver.applescript" <<'AS'
on run
  set base to (system attribute "HOME") & "/.fini-driver/"
  set cmdFile to POSIX file (base & "cmd.applescript")
  set outPath to base & "cmd.out"
  set r to ""
  try
    set v to run script cmdFile
    try
      set r to v as text
    end try
  on error e number n
    if n is not -2753 then set r to "ERROR " & n & ": " & e
  end try
  set fh to open for access (POSIX file outPath) with write permission
  set eof of fh to 0
  write r to fh as «class utf8»
  close access fh
end run
AS
  osacompile -o "$DRIVER" "$OUT/driver.applescript"
  /usr/libexec/PlistBuddy -c "Add :LSUIElement bool true" "$DRIVER/Contents/Info.plist" 2>/dev/null || true
  /usr/libexec/PlistBuddy -c "Set :CFBundleIdentifier au.com.deverge.fini.driver" "$DRIVER/Contents/Info.plist" 2>/dev/null \
    || /usr/libexec/PlistBuddy -c "Add :CFBundleIdentifier string au.com.deverge.fini.driver" "$DRIVER/Contents/Info.plist"
  codesign --force --sign - "$DRIVER" >/dev/null 2>&1
  echo "built $DRIVER — allow it in System Settings › Privacy & Security › Accessibility" >&2
}
osa() {
  ensure_driver
  local box="$HOME/.fini-driver"; mkdir -p "$box"
  printf '%s\n' "$1" >"$box/cmd.applescript"; rm -f "$box/cmd.out"
  open -W -n "$DRIVER"
  local r; r=$(cat "$box/cmd.out" 2>/dev/null || echo "ERROR no output")
  if [[ "$r" == ERROR* ]]; then echo "$r" >&2; return 1; fi
  printf '%s\n' "$r"
}

case "${1:-}" in
start)
  if p=$(pid); then echo "already running: $p"; exit 0; fi
  (cd "$ROOT" && cargo build -q -p fini-app)
  mkdir -p "$HOME_DIR/support" "$HOME_DIR/store" "$HOME_DIR/cache"
  [[ "${2:-}" == "--fresh" ]] && rm -rf "$HOME_DIR"/{support,store,cache}/* || true
  FINI_SUPPORT_DIR="$HOME_DIR/support" FINI_STORE_DIR="$HOME_DIR/store" FINI_CACHE_DIR="$HOME_DIR/cache" \
    nohup "$ROOT/target/debug/fini-app" >"$OUT/stdout.log" 2>&1 &
  echo $! >"$PIDFILE"
  for _ in $(seq 1 40); do
    sleep 0.25
    n=$(osa "tell application \"System Events\" to count windows of (first process whose unix id is $(cat "$PIDFILE"))" 2>/dev/null || echo 0)
    [[ "$n" -gt 0 ]] && break
  done
  osa "tell application \"System Events\" to set frontmost of (first process whose unix id is $(cat "$PIDFILE")) to true" || true
  echo "started $(cat "$PIDFILE") windows=$n"
  ;;
stop)
  if p=$(pid); then kill "$p"; rm -f "$PIDFILE"; echo "stopped $p"; else echo "not running"; fi
  ;;
front)
  osa "tell application \"System Events\" to set frontmost of (first process whose unix id is $(pid)) to true"
  ;;
menus)
  osa "
  set out to \"\"
  tell application \"System Events\"
    set p to first process whose unix id is $(pid)
    repeat with mb in menu bar items of menu bar 1 of p
      set t to name of mb
      try
        repeat with mi in menu items of menu 1 of mb
          set n to name of mi
          if n is not missing value then
            set out to out & t & \"|\" & n & \"|\" & (enabled of mi) & linefeed
          end if
        end repeat
      end try
    end repeat
  end tell
  return out"
  ;;
menu)
  shift
  top="$1"; item="$2"
  osa "tell application \"System Events\"
    set p to first process whose unix id is $(pid)
    set frontmost of p to true
    click menu item \"$item\" of menu 1 of menu bar item \"$top\" of menu bar 1 of p
  end tell" >/dev/null
  sleep "${DRIVE_SETTLE:-0.8}"
  echo "clicked $top > $item"
  ;;
keys)
  combo="$2"; key="${combo##*+}"; mods=""
  [[ "$combo" == *cmd+* ]] && mods="$mods command down,"
  [[ "$combo" == *shift+* ]] && mods="$mods shift down,"
  [[ "$combo" == *alt+* ]] && mods="$mods option down,"
  [[ "$combo" == *ctrl+* ]] && mods="$mods control down,"
  mods="${mods%,}"
  using=""; [[ -n "$mods" ]] && using=" using {$mods}"
  case "$key" in
    enter|return) action="key code 36$using" ;;
    esc|escape) action="key code 53$using" ;;
    tab) action="key code 48$using" ;;
    down) action="key code 125$using" ;; up) action="key code 126$using" ;;
    *) action="keystroke \"$key\"$using" ;;
  esac
  osa "tell application \"System Events\"
    set frontmost of (first process whose unix id is $(pid)) to true
    $action
  end tell"
  sleep "${DRIVE_SETTLE:-0.6}"
  echo "sent $combo"
  ;;
windows)
  osa "
  set out to \"\"
  tell application \"System Events\"
    repeat with w in windows of (first process whose unix id is $(pid))
      set {x, y} to position of w
      set {ww, hh} to size of w
      set out to out & (name of w) & \"|\" & x & \",\" & y & \"|\" & ww & \",\" & hh & linefeed
    end repeat
  end tell
  return out"
  ;;
shot)
  name="${2:-shot}"; i=0
  # CGWindowIDs of this pid's on-screen windows, front to back.
  ids=$(swift -e "
import CoreGraphics
let l = CGWindowListCopyWindowInfo([.optionOnScreenOnly], kCGNullWindowID) as! [[String: Any]]
for w in l where (w[kCGWindowOwnerPID as String] as? Int) == $(pid) && (w[kCGWindowLayer as String] as? Int) == 0 { print(w[kCGWindowNumber as String]!) }
" 2>/dev/null)
  for id in $ids; do
    f="$OUT/$name-$i.png"; screencapture -x -o -l "$id" "$f"; echo "$f"; i=$((i+1))
  done
  [[ $i -gt 0 ]] || echo "no windows on screen"
  ;;
*) sed -n 2,15p "$0"; exit 1 ;;
esac

#!/usr/bin/env bash
# What drive.sh and its helper refuse, checked without a screen, a grant or
# Fini: a harmless program stands in for the debug build, in a made-up checkout
# under target/drive-test. No click or key is sent. Takes about half a minute.
set -uo pipefail
unset CDPATH
ROOT="$(cd "$(dirname "$0")/.." && pwd -P)"
T="$ROOT/target/drive-test"
rm -rf "$T"
C="$T/checkout"
D="$C/target/drive"
mkdir -p "$C/scripts" "$C/crates/fini-app" "$C/target/debug" "$T/tmp" "$T/bin"
export TMPDIR="$T/tmp"
touch "$C/Cargo.toml"
cp "$ROOT/scripts/drive.sh" "$ROOT/scripts/drive-helper.swift" "$C/scripts/"
PIDS=()
# shellcheck disable=SC2329 # run by the trap
finish() { for p in "${PIDS[@]}"; do kill "$p" 2>/dev/null; done; }
trap finish EXIT
failed=0 good="" far="" posing=""
ok() { echo "ok    $1"; }
bad() { echo "FAIL  $1: $2"; failed=1; }
# refuses <name> <words expected in the answer> <command…>
refuses() {
  local name="$1" want="$2" out
  shift 2
  if out="$("$@" 2>&1)"; then bad "$name" "it ran: $out"; elif [[ "$out" == *"$want"* ]]; then ok "$name"; else bad "$name" "$out"; fi
}
# is <name> <test arguments…>
is() { local name="$1"; shift; if test "$@"; then ok "$name"; else bad "$name" "$*"; fi; }

echo 'int main(void) { extern unsigned sleep(unsigned); sleep(120); return 0; }' >"$T/stand-in.c"
cc -o "$C/target/debug/fini-app" "$T/stand-in.c"
printf '#!/bin/sh\nexit 0\n' >"$T/bin/cargo" # `start` finds the stand-in built
chmod +x "$T/bin/cargo"
drive() { PATH="$T/bin:$PATH" "$C/scripts/drive.sh" "$@"; }
H="$D/FiniDriver.app/Contents/MacOS/FiniDriver"
# copy <variable> <program>: starts it as drive.sh starts the debug build
copy() {
  FINI_SUPPORT_DIR="$D/home/support" FINI_STAY=1 FINI_CAPTURE=x "$2" &
  PIDS+=($!)
  printf -v "$1" %s $!
  sleep 0.3
}

# Arguments
refuses "no command" "drive.sh start" drive
refuses "unknown command" "drive.sh start" drive run
refuses "menu without an item" "drive.sh start" drive menu File
refuses "start with another word" "drive.sh start" drive start --all
refuses "a picture's name with a path" "letters, digits" drive shot ../x
refuses "keys with no copy" "no copy" drive keys cmd+w

# --fresh deletes only target/drive/home; the copy gets folders of its own.
mkdir -p "$D/home/support"
touch "$D/home/support/old" "$D/keep.png" "$C/target/keep"
refuses "a copy without a window" "no window after" drive start --fresh
is "--fresh empties the copy's folder" ! -e "$D/home/support/old"
is "--fresh keeps the pictures" -e "$D/keep.png"
is "--fresh keeps the rest of target" -e "$C/target/keep"
own="$(cat "$D/pid")"
PIDS+=("$own")
env="$(ps -E -ww -o command= -p "$own" | tr ' ' '\n')"
for v in "HOME=$D/home" "TMPDIR=$D/home/tmp" "FINI_SUPPORT_DIR=$D/home/support" "FINI_STAY=1"; do
  if grep -qxF "$v" <<<"$env"; then ok "started with ${v%%=*}"; else bad "started with ${v%%=*}" "missing"; fi
done
refuses "--fresh beside a running copy" "stop the running copy" drive start --fresh
is "stop names the copy" "$(drive stop)" = "stopped $own"
sleep 0.3
if kill -0 "$own" 2>/dev/null; then bad "stop ends the copy" "still there"; else ok "stop ends the copy"; fi

# The pid file names something else: another program, or no number.
sleep 120 &
other=$!
PIDS+=("$other")
echo "$other" >"$D/pid"
refuses "keys to a reused id" "no copy" drive keys cmd+w
refuses "a click in a reused id" "no copy" drive menu File Close
echo "$other" >"$D/pid"
is "stop leaves a reused id alone" "$(drive stop)" = "not running"
if kill -0 "$other"; then ok "that program still runs"; else bad "that program still runs" "gone"; fi
echo "1; touch $T/ran" >"$D/pid"
refuses "a pid file that is no number" "no copy" drive windows
is "it is not run either" ! -e "$T/ran"
rm -f "$D/pid"

# The helper by itself: any program can call it.
copy good "$C/target/debug/fini-app"
is "the helper knows the copy" "$("$H" check "$good")" = ok
refuses "helper: another program" "not this checkout" "$H" check "$other"
refuses "helper: keys to another program" "not this checkout" "$H" keys "$other" cmd+w
refuses "helper: a click in another program" "not this checkout" "$H" menu "$other" File Close
refuses "helper: no process" "no process" "$H" check 99999999
refuses "helper: no number" "not a process id" "$H" check "-1"
refuses "helper: a script" "unknown command" "$H" run 'tell application "Finder" to quit'
refuses "helper: an unknown key" "unknown key" "$H" keys "$good" cmd+hello
refuses "helper: script in a key" "unknown" "$H" keys "$good" 'a" & (do shell script "x") & "'
refuses "helper: an unknown modifier" "modifier" "$H" keys "$good" fn+a
refuses "helper: a line break in a title" "not a menu title" "$H" menu "$good" File $'Close\nx'
"$C/target/debug/fini-app" &
plain=$!
PIDS+=("$plain")
sleep 0.3
refuses "helper: the debug build started by hand" "not started by drive.sh" "$H" check "$plain"
# Without FINI_STAY the debug build connects real accounts.
FINI_SUPPORT_DIR="$D/home/support" FINI_CAPTURE=x "$C/target/debug/fini-app" &
online=$!
PIDS+=("$online")
sleep 0.3
refuses "helper: a copy that is not offline" "not started by drive.sh" "$H" check "$online"
mkdir -p "$T/elsewhere/target/debug"
cp "$C/target/debug/fini-app" "$T/elsewhere/target/debug/fini-app"
copy far "$T/elsewhere/target/debug/fini-app"
refuses "helper: a Fini from another folder" "not this checkout" "$H" check "$far"
mv "$C/target/debug/fini-app" "$T/first"
cp "$T/first" "$C/target/debug/fini-app"
codesign --force --sign - --identifier com.example.other "$C/target/debug/fini-app" 2>/dev/null
copy posing "$C/target/debug/fini-app"
refuses "helper: another app in the build's place" "not signed as a debug build" "$H" check "$posing"

# Nothing can be loaded into the helper; the same library does load elsewhere.
cat >"$T/in.c" <<'C'
#include <stdio.h>
#include <stdlib.h>
__attribute__((constructor)) static void in(void) { FILE *f = fopen(getenv("MARK"), "w"); if (f) fclose(f); }
C
cc -dynamiclib -o "$T/in.dylib" "$T/in.c"
cc -o "$T/plain" -x c - <<<'int main(void) { return 0; }'
MARK="$T/in-plain" DYLD_INSERT_LIBRARIES="$T/in.dylib" "$T/plain"
MARK="$T/in-helper" DYLD_INSERT_LIBRARIES="$T/in.dylib" "$H" check "$good" >/dev/null 2>&1
is "the test library loads in a plain program" -e "$T/in-plain"
is "the test library does not load in the helper" ! -e "$T/in-helper"

# Links and other folders
mkdir -p "$T/precious"
touch "$T/precious/mail"
mv "$D/home" "$D/home.old"
ln -s "$T/precious" "$D/home"
refuses "a link in the place of the copy's folder" "is a link" drive start --fresh
is "what it points to is untouched" -e "$T/precious/mail"
rm "$D/home"
mkdir -p "$T/not-fini/scripts"
cp "$C/scripts/drive.sh" "$T/not-fini/scripts/"
refuses "a folder that is no checkout" "not in a Fini checkout" "$T/not-fini/scripts/drive.sh" start
is "it writes nothing there" ! -e "$T/not-fini/target"

[[ $failed -eq 0 ]] && echo "PASS" || echo "FAIL"
exit $failed

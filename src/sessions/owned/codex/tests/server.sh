#!/bin/sh
# recv copies the next client frame from stdin. Other lines are scripted server frames.
set -eu
[ "$1" = app-server ]
cd "${0%/*}"
exec 3>received 4<commands
while IFS= read -r frame <&4; do
    case "$frame" in
        recv) IFS= read -r reply; printf '%s\n' "$reply" >&3 ;;
        *) printf '%s\n' "$frame" ;;
    esac
done

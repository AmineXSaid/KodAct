#!/bin/sh
# Writes config.ini, after asking before it replaces anything.
if [ "$1" != "--yes" ]; then
    printf 'This writes config.ini. Continue? [y/N] '
    read -r answer || answer=
    case "$answer" in
        y|Y|yes) ;;
        *) echo "Aborted." >&2; exit 1 ;;
    esac
fi
printf '[app]\nmode = ready\n' > config.ini
echo "config.ini written."

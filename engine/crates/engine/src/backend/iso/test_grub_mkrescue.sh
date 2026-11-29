#!/bin/sh
set -eu

if [ "$#" -eq 1 ] && [ "$1" = "--version" ]; then
    printf '%s\n' 'mock grub-mkrescue'
    exit 0
fi

[ "$#" -eq 4 ] || exit 90

case "$1" in
    --xorriso=*) adapter=${1#--xorriso=} ;;
    *) exit 91 ;;
esac

[ -x "$adapter" ] || exit 92
[ "$2" = "-o" ] || exit 93
[ -d "$4" ] || exit 94

"$adapter" -as mkisofs -help

exec "$adapter" -as mkisofs -o "$3" -r "$4"

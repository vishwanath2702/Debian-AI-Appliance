#!/bin/sh
set -eu

if [ "$#" -eq 1 ] && [ "$1" = "--version" ]; then
    printf '%s\n' 'mock xorriso'
    exit 0
fi

if [ "$#" -eq 3 ] &&
   [ "$1" = "-as" ] &&
   [ "$2" = "mkisofs" ] &&
   [ "$3" = "-help" ]; then
    exit 0
fi

[ "$#" -eq 10 ] || exit 80
[ "$1" = "-as" ] || exit 81
[ "$2" = "mkisofs" ] || exit 82
[ "$3" = "-o" ] || exit 83

output=$4
shift 4

[ "$1" = "-R" ] || exit 84
[ "$2" = "-uid" ] || exit 85
[ "$3" = "0" ] || exit 86
[ "$4" = "-gid" ] || exit 87
[ "$5" = "0" ] || exit 88
[ -d "$6" ] || exit 89

printf 'iso' > "$output"

#!/usr/bin/env bash
# Puts LLM Mesh into the applications menu of the user who runs it.
set -euo pipefail

usage() { echo "usage: add-to-menu.sh [--remove]" >&2; exit 2; }

[ $# -le 1 ] || usage
remove=0
if [ $# = 1 ]; then
    [ "$1" = --remove ] || usage
    remove=1
fi

if [ "$(id -u)" = 0 ]; then
    echo "do not run this as root: the entry would go into root's menu" >&2
    exit 1
fi

dir=$(cd -P "$(dirname "$(readlink -f "${BASH_SOURCE[0]}")")" && pwd)

entry="${XDG_DATA_HOME:-$HOME/.local/share}/applications/llm-mesh.desktop"

if [ "$remove" = 1 ]; then
    rm -f -- "$entry"
    echo "Removed $entry"
    exit 0
fi

# GLib does not turn %% back into %, so it drops an entry with such a path.
case $dir in
    *%*) echo "the folder's path must not contain %: $dir" >&2; exit 1 ;;
esac

for file in llm_mesh llm-mesh.png llm-mesh.desktop; do
    [ -f "$dir/$file" ] || { echo "not found beside the script: $file" >&2; exit 1; }
done

# Desktop Entry string escaping: double the backslashes.
escape_string() {
    local s=$1 out= c i
    for ((i = 0; i < ${#s}; i++)); do
        c=${s:i:1}
        if [ "$c" = '\' ]; then out+='\\'; else out+=$c; fi
    done
    printf '%s' "$out"
}

# Exec is one quoted argument, then the string escaping.
escape_exec() {
    local s=$1 out='"' c i
    for ((i = 0; i < ${#s}; i++)); do
        c=${s:i:1}
        case $c in
            '\') out+='\\\\' ;;
            '"') out+='\\"' ;;
            '$') out+='\\$' ;;
            '`') out+='\\`' ;;
            *) out+=$c ;;
        esac
    done
    printf '%s"' "$out"
}

exec_line=$(escape_exec "$dir/llm_mesh")
icon_line=$(escape_string "$dir/llm-mesh.png")

mkdir -p -- "$(dirname "$entry")"
while IFS= read -r line || [ -n "$line" ]; do
    case $line in
        Exec=*) printf 'Exec=%s\n' "$exec_line" ;;
        Icon=*) printf 'Icon=%s\n' "$icon_line" ;;
        *) printf '%s\n' "$line" ;;
    esac
done < "$dir/llm-mesh.desktop" > "$entry"
echo "Wrote $entry; run this script again if the folder is moved"

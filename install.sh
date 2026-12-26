#!/usr/bin/env bash
# PDFTrans Pro installer (macOS / Linux / WSL)
# ./install.sh                      # install into detected clients
# ./install.sh codex                # codex, claude, opencode or dsh
# ./install.sh dsh /path/to/checkout
set -euo pipefail

tool="${1:-all}"
case "$tool" in
    all|codex|claude|opencode|dsh) ;;
    *) echo "Usage: ./install.sh [all|codex|claude|opencode|dsh [checkout]]" >&2; exit 1 ;;
esac

dsh_root="${DSH_HOME:-}"
if [[ ! "$dsh_root" =~ [^[:space:]] ]]; then dsh_root="$HOME/.dsh"; fi
case "$dsh_root" in
    '~') dsh_root="$HOME" ;;
    '~/'*) dsh_root="$HOME/${dsh_root:2}" ;;
esac
dsh_skills="$dsh_root/skills"
if [[ "$tool" == dsh && -n "${2:-}" ]]; then
    dsh_skills="${2%/}/.agents/skills"
fi

if [[ -n "${BASH_SOURCE[0]:-}" && -f "${BASH_SOURCE[0]}" ]]; then
    repo="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
else
    tmp="$(mktemp -d)"
    trap 'rm -rf -- "$tmp"' EXIT
    curl -fsSL https://github.com/palelunar/pdftrans-pro/archive/refs/heads/main.tar.gz -o "$tmp/repo.tar.gz"
    tar -xzf "$tmp/repo.tar.gz" -C "$tmp"
    repo="$tmp/pdftrans-pro-main"
fi
src="$repo/pdftrans-pro"
files=(SKILL.md LICENSE references/format.md scripts/pdftrans.py scripts/verify.py scripts/pdfguard.py)
for file in "${files[@]}"; do
    [[ -f "$src/$file" ]] || { echo "Incomplete skill: missing $file in $src" >&2; exit 1; }
done

installed=0
install_into() {
    local dst="$2/pdftrans-pro" file
    mkdir -p "$dst/references" "$dst/scripts"
    for file in "${files[@]}"; do
        cp "$src/$file" "$dst/$file"
    done
    printf '[install] %s -> %s\n' "$1" "$dst"
    installed=1
}

if [[ "$tool" == codex || ( "$tool" == all && ( -d "$HOME/.codex" || -d "$HOME/.agents" ) ) ]]; then
    install_into codex "$HOME/.agents/skills"
fi
if [[ "$tool" == claude || ( "$tool" == all && -d "$HOME/.claude" ) ]]; then
    install_into claude "$HOME/.claude/skills"
fi
if [[ "$tool" == opencode || ( "$tool" == all && -d "$HOME/.config/opencode" ) ]]; then
    install_into opencode "$HOME/.config/opencode/skill"
fi
if [[ "$tool" == dsh || ( "$tool" == all && -d "$dsh_root" ) ]]; then
    install_into dsh "$dsh_skills"
fi
if [[ "$installed" == 1 ]]; then
    echo '[install] Done. Restart the client session to load the skill.'
else
    echo 'No clients detected. Use codex, claude, opencode or dsh.' >&2
fi

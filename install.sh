#!/usr/bin/env bash
# pdftrans-pro v2.0.0. Preserve files outside the release manifest.
set -euo pipefail
name=pdftrans-pro
tool="${1:-all}"
case "$tool" in
  all|codex|claude|opencode|dsh) ;;
  *) echo 'Usage: install.sh [all|codex|claude|opencode|dsh [checkout]]' >&2; exit 1 ;;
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
elif [[ -f "$dsh_root/.agents/skills/$name/SKILL.md" && ! -f "$dsh_skills/$name/SKILL.md" ]]; then
    dsh_skills="$dsh_root/.agents/skills"
fi
src='' native='' stage='' bin=''
if [[ -n "${BASH_SOURCE[0]:-}" && -f "${BASH_SOURCE[0]}" ]]; then
    root="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
    src="$root/$name"
fi
bin=pdftrans-pro
case "$(uname -s)-$(uname -m)" in
    Linux-x86_64) asset=pdftrans-pro-v2.0.0-linux-x86_64.tar.gz; expected=89c61340974b839f87c30eb0cf2bce09f1ab4e5830c97050c42a97296d53fb8f ;;
    Darwin-arm64) asset=pdftrans-pro-v2.0.0-macos-arm64.tar.gz; expected=8b4bd8609f295e3bd9e9daa9da95d9fcd19e57da39cac1774f4252e3bc680519 ;;
    Darwin-x86_64) asset=pdftrans-pro-v2.0.0-macos-x86_64.tar.gz; expected=ba117ca4672d4c5d9f9e500aa8612671a82367976c7df60efd76d5ea410d42c2 ;;
    MINGW*-x86_64|MSYS*-x86_64) asset=pdftrans-pro-v2.0.0-windows-x86_64.zip; expected=d70ef40aa380b2831cd2c256f215776852b4246ddb855d7e69fafc8b80d0a5ee; bin=pdftrans-pro.exe ;;
    *) asset=''; expected='' ;;
esac
if [[ -n "$src" ]]; then
    native="$root/engine/target/release/$bin"
    if [[ ! -f "$native" ]]; then src=''; fi
fi
if [[ -z "$asset" && -z "$src" ]]; then
    echo 'No prebuilt binary for this platform. Build engine/Cargo.toml with cargo build --release --locked and run the local installer.' >&2
    exit 1
fi
if [[ -z "$src" ]]; then
    stage="$(mktemp -d)"
    trap 'rm -rf -- "$stage"' EXIT
    curl -fsSL --retry 3 "https://github.com/palelunar/pdftrans-pro/releases/download/v2.0.0/$asset" -o "$stage/$asset"
    if command -v sha256sum >/dev/null; then
        actual=$(sha256sum "$stage/$asset")
    else
        actual=$(shasum -a 256 "$stage/$asset")
    fi
    [[ "${actual%% *}" == "$expected" ]] || { echo 'Release checksum mismatch' >&2; exit 1; }
    case "$asset" in
        *.zip) unzip -q "$stage/$asset" -d "$stage" ;;
        *) tar -xzf "$stage/$asset" -C "$stage" ;;
    esac
    src="$stage/$name"
    native=''
fi
files=(LICENSE references/format.md THIRD_PARTY_LICENSES.md NOTICES.txt "$bin" VERSION SKILL.md)
for f in "${files[@]}"; do
    if [[ "$f" == "$bin" && -n "$native" ]]; then continue; fi
    [[ -f "$src/$f" ]] || { echo "Missing release file $f" >&2; exit 1; }
done
[[ "$(tr -d '\r\n' < "$src/VERSION")" == 2.0.0 ]] || { echo 'Wrong release version' >&2; exit 1; }
installed=0
install_into() {
    local client="$1" dst="$2/$name" f old input tmp backup=''
    local -a changed=()
    for f in "${files[@]}"; do
        input="$src/$f"
        if [[ "$f" == "$bin" && -n "$native" ]]; then input="$native"; fi
        old="$dst/$f"
        if [[ -L "$old" || -d "$old" ]]; then echo "Unsafe target $old" >&2; exit 1; fi
        if [[ -f "$old" ]]; then
            if cmp -s "$input" "$old"; then continue; fi
            if [[ -z "$backup" ]]; then
                mkdir -p "$HOME/.pdftrans/backups/$name"
                backup=$(mktemp -d "$HOME/.pdftrans/backups/$name/$client-XXXXXXXX")
                printf '[backup] %s\n' "$backup"
            fi
            mkdir -p "$backup/$(dirname "$f")"
            cp -p "$old" "$backup/$f"
        fi
        changed+=("$f")
    done
    if (( ${#changed[@]} )); then
        for f in "${changed[@]}"; do
            input="$src/$f"
            if [[ "$f" == "$bin" && -n "$native" ]]; then input="$native"; fi
            mkdir -p "$dst/$(dirname "$f")"
            tmp=$(mktemp "$dst/$f.XXXXXXXX")
            cp "$input" "$tmp"
            if [[ "$f" == "$bin" ]]; then chmod 755 "$tmp"; fi
            mv -f "$tmp" "$dst/$f"
        done
    fi
    if [[ -n "$bin" ]]; then chmod +x "$dst/$bin"; fi
    printf '[install] %s -> %s (2.0.0)\n' "$client" "$dst"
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
    echo 'Restart the client session to load the skill.'
else
    echo 'No clients detected. Use codex, claude, opencode or dsh.' >&2
fi

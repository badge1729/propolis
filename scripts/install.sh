#!/bin/sh
# Linux and macOS. Only the absolute executable path goes to stdout.
set -eu

fail() { printf '%s\n' "$*" >&2; exit 1; }
version=${PROPOLIS_VERSION:-latest}
directory=${PROPOLIS_INSTALL_DIR:-"$HOME/.local/bin"}
while [ "$#" -gt 0 ]; do
    case "$1" in
        --version) version=${2:?Missing release version} ;;
        --install-dir) directory=${2:?Missing install directory} ;;
        *) fail "Usage: sh install.sh [--version v0.5.0] [--install-dir DIR]" ;;
    esac
    shift 2
done

case "$(uname -s)" in
    Darwin) os=macos ;;
    Linux) os=linux ;;
    *) fail "Propolis requires Linux or macOS on this platform." ;;
esac
case "$(uname -m)" in
    arm64|aarch64) arch=aarch64 ;;
    amd64|x86_64) arch=x86_64 ;;
    *) fail "Propolis requires x86_64 or ARM64." ;;
esac
asset=propolis-$os-$arch
releases=https://github.com/badge1729/propolis/releases
fetch() { curl -q -fsSL --proto '=https' --max-time 180 --retry 2 "$@"; }
channel=${version#v}
if [ "$version" = latest ]; then
    location=$(fetch --head -o /dev/null -w '%{url_effective}' "$releases/latest")
    version=${location##*/}
fi
version=${version#v}
case "$version" in *[!0-9.]*) fail 'Expected a release version such as v0.5.0.' ;; esac
printf '%s\n' "$version" | grep -Eq '^[0-9]+\.[0-9]+\.[0-9]+$' || fail 'Expected a release version such as v0.5.0.'
if [ "${PROPOLIS_RESOLVE_ONLY:-}" = 1 ]; then printf '%s\n' "$version"; exit 0; fi
url=$releases/download/v$version

checksum() {
    if command -v sha256sum >/dev/null; then
        sum=$(sha256sum < "$1") || return 1
    else
        sum=$(shasum -a 256 < "$1") || return 1
    fi
    printf '%s\n' "${sum%% *}"
}

case "$directory" in /*) ;; *) directory=$PWD/$directory ;; esac
mkdir -p "$directory"
directory=$(CDPATH='' cd "$directory" && pwd -P)
exe=$directory/propolis
if [ -L "$exe" ] || { [ -e "$exe" ] && [ ! -f "$exe" ]; }; then
    fail "Refusing to replace a link or directory at $exe."
fi
stage=$(mktemp -d "$directory/.propolis.XXXXXXXX")
staged=$stage/propolis
trap 'rm -f "$staged"; rmdir "$stage"' EXIT
trap 'exit 1' INT TERM HUP
fetch -o "$staged" "$url/SHA256SUMS"
expected=$(awk -v name="$asset" 'substr($0,65)=="  "name {print substr($0,1,64)}' "$staged")
[ "${#expected}" = 64 ] || fail "Expected one SHA256SUMS entry for $asset."
if [ ! -L "$exe" ] && [ -f "$exe" ]; then
    [ "$(checksum "$exe")" = "$expected" ] ||
        fail "A different executable exists at $exe. For v0.5.0 or newer, run propolis update. For older versions use --install-dir with an empty directory."
    if [ ! -x "$exe" ]; then chmod 755 "$exe"; fi
else
    fetch -o "$staged" "$url/$asset"
    [ "$(checksum "$staged")" = "$expected" ] || fail "SHA-256 mismatch for $asset. Installation cancelled."
    chmod 755 "$staged"
    [ "$("$staged" --version)" = "propolis $version" ] || fail "Expected Propolis $version. Installation cancelled."
    # Link by basename so a concurrent directory named propolis cannot become the destination.
    ln "$staged" "$directory/" || fail "Cannot install at $exe. Check for a concurrent installation."
fi
case "$version" in
    0.5.0|0.5.1) ;;
    *) "$exe" install-channel "$channel" >/dev/null ;;
esac
printf '%s\n' "$exe"

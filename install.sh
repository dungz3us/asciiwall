#!/bin/sh
# Installs (or updates) asciiwall from the latest GitHub release:
#
#   curl -fsSL https://raw.githubusercontent.com/dungz3us/asciiwall/stable/install.sh | sh
#   curl -fsSL .../install.sh | sh -s -- --beta     # latest beta build instead
#
# Downloads the tarball for this computer (x86_64 Linux or Apple silicon
# macOS), checks its SHA-256, and runs
# `asciiwall install` from it, which copies the programs to ~/.local/bin,
# adds the app to the menu and sets the wallpaper up for this desktop.
# Nothing needs root.
set -eu

repo=dungz3us/asciiwall
which=latest
case "${1:-}" in
    --beta) which=tags/latest-beta ;;
    "") ;;
    *) echo "usage: install.sh [--beta]" >&2; exit 2 ;;
esac

case "$(uname -s)-$(uname -m)" in
    Linux-x86_64) platform=x86_64-linux; sha256=sha256sum ;;
    Darwin-arm64) platform=aarch64-macos; sha256=shasum ;;
    *)
        echo "asciiwall releases are built for x86_64 Linux and Apple silicon Macs only." >&2
        exit 1
        ;;
esac
for tool in curl tar "$sha256"; do
    command -v "$tool" >/dev/null || { echo "install.sh needs $tool" >&2; exit 1; }
done

tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT INT TERM

echo "looking up the $( [ "$which" = latest ] && echo latest release || echo latest beta )..."
urls=$(curl -fsSL "https://api.github.com/repos/$repo/releases/$which" |
    sed -n 's/.*"browser_download_url": *"\([^"]*-'"$platform"'\.tar\.gz[^"]*\)".*/\1/p')
tarball=$(printf '%s\n' "$urls" | grep '\.tar\.gz$' | head -n1)
if [ -z "$tarball" ]; then
    echo "no $platform build found in that release" >&2
    exit 1
fi
name=$(basename "$tarball" .tar.gz)

echo "downloading $name..."
curl -fsSL --retry 2 -o "$tmp/$name.tar.gz" "$tarball"
curl -fsSL --retry 2 -o "$tmp/$name.tar.gz.sha256" "$tarball.sha256"
(cd "$tmp" && "$sha256" --quiet -c "$name.tar.gz.sha256")
tar -C "$tmp" -xzf "$tmp/$name.tar.gz"

"$tmp/$name/asciiwall" install

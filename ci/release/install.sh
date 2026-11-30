#!/bin/sh
# Installs the OdHive CLI and service (`odhive`) from GitHub Releases.
#
#   curl -fsSL https://github.com/sidc11/odhive/releases/latest/download/install.sh | sh
#
# Linux (static musl build) and macOS, x86_64 and arm64. Installs into
# ~/.local/bin (or $ODHIVE_INSTALL_DIR) for the current user; never uses sudo.
# The archive's SHA-256 is checked against the one published with it. For
# a check against the build itself, see `gh attestation verify` in the
# release notes.
#
#   ODHIVE_VERSION=0.1.0      a given release instead of the latest
#   ODHIVE_INSTALL_DIR=DIR    where `odhive` goes
#   ODHIVE_DOWNLOAD_URL=URL   a mirror of the release's files (https:// or file://)
set -eu

say() { printf 'odhive-install: %s\n' "$*" >&2; }
fail() { say "$*"; exit 1; }

if [ "$(id -u)" = 0 ]; then
	fail "run this as your own user, not root: OdHive runs as you and refuses to run as root"
fi

case "$(uname -s)" in
	Linux) os=unknown-linux-musl ;;
	Darwin) os=apple-darwin ;;
	*) fail "unsupported system $(uname -s): OdHive runs on Linux and macOS" ;;
esac
case "$(uname -m)" in
	x86_64 | amd64) arch=x86_64 ;;
	aarch64 | arm64) arch=aarch64 ;;
	*) fail "unsupported processor $(uname -m): x86_64 and arm64 only" ;;
esac
target="$arch-$os"

if [ -n "${ODHIVE_DOWNLOAD_URL:-}" ]; then
	base=$ODHIVE_DOWNLOAD_URL
elif [ -n "${ODHIVE_VERSION:-}" ]; then
	version=${ODHIVE_VERSION#v}
	case "$version" in
		*[!0-9A-Za-z.-]* | '' | -*) fail "not a version: $ODHIVE_VERSION" ;;
	esac
	base="https://github.com/sidc11/odhive/releases/download/v$version"
else
	base="https://github.com/sidc11/odhive/releases/latest/download"
fi
case "$base" in
	https://* | file://*) ;;
	*) fail "download URL must start with https:// or file://: $base" ;;
esac
base=${base%/}

dest=${ODHIVE_INSTALL_DIR:-${HOME:?HOME is not set}/.local/bin}
archive="odhive-$target.tar.gz"

download() { # url file
	if command -v curl >/dev/null 2>&1; then
		curl --proto '=https,file' --tlsv1.2 -fsSL -o "$2" "$1"
	elif command -v wget >/dev/null 2>&1 && [ "${1#https://}" != "$1" ]; then
		wget --https-only -q -O "$2" "$1"
	else
		fail "curl is needed to download OdHive"
	fi
}

sha256() {
	if command -v sha256sum >/dev/null 2>&1; then
		sha256sum "$1" | cut -d ' ' -f 1
	elif command -v shasum >/dev/null 2>&1; then
		shasum -a 256 "$1" | cut -d ' ' -f 1
	else
		fail "sha256sum or shasum is needed to check the download"
	fi
}

tmp=$(mktemp -d 2>/dev/null || mktemp -d -t odhive)
trap 'rm -rf "$tmp"' EXIT INT TERM

say "downloading $archive"
download "$base/$archive" "$tmp/$archive" || fail "could not download $base/$archive"
download "$base/$archive.sha256" "$tmp/$archive.sha256" || fail "could not download $base/$archive.sha256"

expected=$(cut -d ' ' -f 1 <"$tmp/$archive.sha256")
actual=$(sha256 "$tmp/$archive")
case "$expected" in
	*[!0-9a-f]* | '') fail "the published checksum of $archive is not a SHA-256" ;;
esac
[ ${#expected} -eq 64 ] || fail "the published checksum of $archive is not a SHA-256"
[ "$expected" = "$actual" ] || fail "checksum mismatch for $archive (expected $expected, got $actual): not installed"

mkdir "$tmp/x"
tar -xzf "$tmp/$archive" -C "$tmp/x" odhive || fail "$archive holds no odhive program"
[ -f "$tmp/x/odhive" ] && [ ! -L "$tmp/x/odhive" ] || fail "$archive holds no odhive program"

mkdir -p "$dest"
# Into place in one step, so a running `odhive` is never half-written.
cp "$tmp/x/odhive" "$dest/.odhive.new.$$"
chmod 0755 "$dest/.odhive.new.$$"
mv -f "$dest/.odhive.new.$$" "$dest/odhive"

say "installed $("$dest/odhive" --version 2>/dev/null || echo odhive) to $dest/odhive"
case ":${PATH:-}:" in
	*":$dest:"*) ;;
	*) say "add $dest to your PATH to run it as \`odhive\`" ;;
esac
say "next: run \`odhive\` to open OdHive in your browser"

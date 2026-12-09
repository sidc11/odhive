#!/bin/sh
# Installs OdHive from GitHub Releases: the CLI and service (`odhive`) and,
# on x86_64, the desktop app (the release's AppImage, which updates itself).
#
#   curl -fsSL https://github.com/sidc11/odhive/releases/latest/download/install.sh | sh
#
# Linux (static musl build), x86_64 and arm64. Installs into
# ~/.local/bin (or $ODHIVE_INSTALL_DIR) for the current user; never uses sudo.
# The desktop app goes there as OdHive.AppImage, with a menu entry in
# ~/.local/share/applications. Every download's SHA-256 is checked against
# the one published with it. For a check against the build itself, see
# `gh attestation verify` in the release notes.
#
#   ODHIVE_VERSION=0.1.0      a given release instead of the latest
#   ODHIVE_INSTALL_DIR=DIR    where `odhive` and the AppImage go
#   ODHIVE_DOWNLOAD_URL=URL   a mirror of the release's files (https:// or file://)
#   ODHIVE_NO_DESKTOP=1       the CLI and service only, no desktop app
set -eu

say() { printf 'odhive-install: %s\n' "$*" >&2; }
fail() { say "$*"; exit 1; }

if [ "$(id -u)" = 0 ]; then
	fail "run this as your own user, not root: OdHive runs as you and refuses to run as root"
fi

case "$(uname -s)" in
	Linux) os=unknown-linux-musl ;;
	*) fail "unsupported system $(uname -s): OdHive runs on Linux only" ;;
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

# The desktop app: the one AppImage named in the release's SHA256SUMS,
# checked against it. Built for x86_64 only.
desktop=
if [ -n "${ODHIVE_NO_DESKTOP:-}" ] && [ "$ODHIVE_NO_DESKTOP" != 0 ]; then
	:
elif [ "$arch" != x86_64 ]; then
	say "the desktop app is built for x86_64 only: installed the CLI and service"
else
	download "$base/SHA256SUMS" "$tmp/SHA256SUMS" ||
		fail "could not download $base/SHA256SUMS: the desktop app is not installed (ODHIVE_NO_DESKTOP=1 skips it)"
	# `<sha256>  odhive_<version>_amd64.AppImage`
	grep -E '^[0-9a-f]{64}  odhive_[0-9A-Za-z.-]+_amd64\.AppImage$' "$tmp/SHA256SUMS" >"$tmp/image" || true
	[ "$(wc -l <"$tmp/image")" -eq 1 ] ||
		fail "SHA256SUMS names no single desktop AppImage: the desktop app is not installed"
	line=$(cat "$tmp/image")
	image=${line#*  }
	image_sum=${line%%  *}

	say "downloading $image"
	download "$base/$image" "$tmp/app.AppImage" || fail "could not download $base/$image"
	[ "$(sha256 "$tmp/app.AppImage")" = "$image_sum" ] ||
		fail "checksum mismatch for $image: the desktop app is not installed"

	# The name must end in .AppImage: only then does the app update itself.
	desktop="$dest/OdHive.AppImage"
	cp "$tmp/app.AppImage" "$dest/.OdHive.new.$$"
	chmod 0755 "$dest/.OdHive.new.$$"
	mv -f "$dest/.OdHive.new.$$" "$desktop"
	say "installed the desktop app to $desktop"

	share=${XDG_DATA_HOME:-$HOME/.local/share}
	case "$share" in /*) ;; *) share=$HOME/.local/share ;; esac

	# The icon, if the release has one (0.2.0 has none), checked like the rest.
	icon_sum=$(grep -E '^[0-9a-f]{64}  odhive\.png$' "$tmp/SHA256SUMS" | cut -d ' ' -f 1 || true)
	if [ -n "$icon_sum" ] && download "$base/odhive.png" "$tmp/odhive.png" 2>/dev/null &&
		[ "$(sha256 "$tmp/odhive.png")" = "$icon_sum" ]; then
		icons="$share/icons/hicolor/512x512/apps"
		mkdir -p "$icons"
		cp "$tmp/odhive.png" "$icons/.odhive.new.$$"
		chmod 0644 "$icons/.odhive.new.$$"
		mv -f "$icons/.odhive.new.$$" "$icons/odhive.png"
	fi

	# The menu entry. A path the entry would have to escape gets none.
	case "$desktop" in
		*[\"\`\$\\%]* | *"
"*)
			say "no menu entry: $desktop has characters a menu entry cannot hold; run the AppImage directly"
			;;
		*)
			apps="$share/applications"
			mkdir -p "$apps"
			printf '%s\n' '[Desktop Entry]' 'Type=Application' 'Name=OdHive' \
				'Comment=The daily driver for Odoo developers' "Exec=\"$desktop\"" 'Icon=odhive' \
				'Categories=Development;' 'StartupWMClass=odhive' 'Terminal=false' \
				>"$apps/.odhive.new.$$"
			chmod 0644 "$apps/.odhive.new.$$"
			mv -f "$apps/.odhive.new.$$" "$apps/odhive.desktop"
			if command -v update-desktop-database >/dev/null 2>&1; then
				update-desktop-database -q "$apps" 2>/dev/null || true
			fi
			say "added OdHive to the applications menu ($apps/odhive.desktop)"
			;;
	esac

	if ! command -v fusermount >/dev/null 2>&1 && ! command -v fusermount3 >/dev/null 2>&1; then
		say "the AppImage needs FUSE to start: install libfuse2 (Ubuntu 24.04: sudo apt install libfuse2t64, 22.04: libfuse2, Fedora: sudo dnf install fuse-libs)"
	fi
fi

case ":${PATH:-}:" in
	*":$dest:"*) ;;
	*) say "add $dest to your PATH to run it as \`odhive\`" ;;
esac
if [ -n "$desktop" ]; then
	say "next: open OdHive from your applications menu, or run \`odhive\` to open it in your browser"
else
	say "next: run \`odhive\` to open OdHive in your browser"
fi

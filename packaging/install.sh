#!/bin/sh
# Installs Poe Traderr for the current user: binary, icon and a desktop entry.
#
#   packaging/install.sh              # ~/.local (binary in ~/.local/bin)
#   PREFIX=/usr/local sudo packaging/install.sh
#   packaging/install.sh --link       # symlink game data instead of copying it
#
# The binary is not self-contained: it reads the game data from
# `$XDG_DATA_HOME/poe-tradderr/data` (or `<prefix>/share/poe-tradderr/data` for a
# system-wide install). `--link` points that at the checkout, which is what you
# want while the data is still being re-synced with `cargo data-sync`.

set -eu

link_data=0
for arg in "$@"; do
	case "$arg" in
	--link) link_data=1 ;;
	-h | --help)
		sed -n '2,12p' "$0" | sed 's/^# \{0,1\}//'
		exit 0
		;;
	*)
		echo "unknown argument: $arg" >&2
		exit 2
		;;
	esac
done

root=$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd)
prefix=${PREFIX:-$HOME/.local}
bindir=$prefix/bin

if [ -n "${PREFIX:-}" ]; then
	datadir=$prefix/share/poe-tradderr
	appdir=$prefix/share/applications
	icondir=$prefix/share/icons/hicolor
else
	datadir=${XDG_DATA_HOME:-$HOME/.local/share}/poe-tradderr
	appdir=${XDG_DATA_HOME:-$HOME/.local/share}/applications
	icondir=${XDG_DATA_HOME:-$HOME/.local/share}/icons/hicolor
fi

echo "building the release binary"
cargo build --release -p poetradderr --manifest-path "$root/Cargo.toml"

install -Dm755 "$root/target/release/poetradderr" "$bindir/poetradderr"

echo "installing game data into $datadir/data"
rm -rf "$datadir/data"
if [ "$link_data" = 1 ]; then
	mkdir -p "$datadir"
	ln -s "$root/data" "$datadir/data"
else
	mkdir -p "$datadir"
	cp -R "$root/data" "$datadir/data"
fi

echo "installing icon and desktop entry"
install -Dm644 "$root/packaging/poetradderr.svg" "$icondir/scalable/apps/poetradderr.svg"
if command -v rsvg-convert >/dev/null 2>&1; then
	for size in 16 24 32 48 64 128 256; do
		install -d "$icondir/${size}x${size}/apps"
		rsvg-convert -w "$size" -h "$size" \
			"$root/packaging/poetradderr.svg" \
			-o "$icondir/${size}x${size}/apps/poetradderr.png"
	done
fi

install -Dm644 "$root/packaging/poetradderr.desktop" "$appdir/poetradderr.desktop"
# The plain `poetradderr` in Exec relies on the binary being on PATH; spell the
# absolute path out so a launcher works even when ~/.local/bin is not on it.
sed -i "s|^Exec=poetradderr$|Exec=$bindir/poetradderr|" "$appdir/poetradderr.desktop"

command -v desktop-file-validate >/dev/null 2>&1 && desktop-file-validate "$appdir/poetradderr.desktop"
command -v update-desktop-database >/dev/null 2>&1 && update-desktop-database "$appdir" >/dev/null 2>&1 || true
command -v gtk-update-icon-cache >/dev/null 2>&1 && gtk-update-icon-cache -f -t "$icondir" >/dev/null 2>&1 || true

echo "installed $bindir/poetradderr"
echo "look for \"Poe Traderr\" in your launcher, or run: poetradderr"

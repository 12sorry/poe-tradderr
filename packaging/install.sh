#!/bin/sh
# Installs Poe Traderr for the current user: binary, icon and a desktop entry.
#
#   packaging/install.sh              # ~/.local (binary in ~/.local/bin/poetradderr)
#   cargo build --release -p poetradderr
#   sudo PREFIX=/usr/local packaging/install.sh --no-build   # system-wide
#   packaging/install.sh --link       # symlink game data instead of copying it
#   packaging/install.sh --dev        # symlink the binary to this checkout too: a launcher click
#                                     # then always runs the newest `cargo build --release`
#   packaging/install.sh --uninstall  # remove installed binary, data, icon and desktop entry
#
# The binary is not self-contained: it reads the game data from
# `$XDG_DATA_HOME/poe-tradderr/data` (or `<prefix>/share/poe-tradderr/data` for a
# system-wide install). `--link` points that at the checkout, which is what you
# want while the data is still being re-synced with `cargo data-sync`.

set -eu

link_data=0
link_binary=0
no_build=0
uninstall=0
package="poetradderr"
for arg in "$@"; do
	case "$arg" in
	--link) link_data=1 ;;
	--no-build) no_build=1 ;;
	--uninstall) uninstall=1 ;;
	--dev)
		link_binary=1
		# A dev install always reads the checkout's data, otherwise `cargo data-sync` would need a
		# reinstall to take effect.
		link_data=1
		;;
	-h | --help)
		sed -n '2,15p' "$0" | sed 's/^# \{0,1\}//'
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

if [ "$uninstall" = 1 ]; then
	echo "removing Poe Traderr from $prefix"
	rm -f "$bindir/poetradderr" "$appdir/poetradderr.desktop"
	rm -rf "$datadir"
	rm -f "$icondir/scalable/apps/poetradderr.svg"
	for size in 16 24 32 48 64 128 256; do
		rm -f "$icondir/${size}x${size}/apps/poetradderr.png"
	done
	command -v update-desktop-database >/dev/null 2>&1 && update-desktop-database "$appdir" >/dev/null 2>&1 || true
	command -v gtk-update-icon-cache >/dev/null 2>&1 && gtk-update-icon-cache -f -t "$icondir" >/dev/null 2>&1 || true
	echo "uninstalled"
	exit 0
fi

if [ ! -d "$root/data/poe1" ] && [ ! -d "$root/data/poe2" ]; then
	echo "error: game data not found in $root/data" >&2
	echo "       run 'cargo data-sync' first before running packaging/install.sh" >&2
	exit 1
fi

if [ "$no_build" = 0 ]; then
	if [ "$(id -u)" = 0 ] && [ -n "${SUDO_USER:-}" ]; then
		echo "warning: building as root leaves root-owned files in target/" >&2
		echo "         build as $SUDO_USER first, then re-run with --no-build" >&2
	fi
	echo "building the release binary ($package)"
	cargo build --release -p "$package" --manifest-path "$root/Cargo.toml"
fi

if [ "$link_binary" = 1 ]; then
	mkdir -p "$bindir"
	ln -sfn "$root/target/release/$package" "$bindir/poetradderr"
else
	if [ -x "$root/target/release/$package" ]; then
		src_bin="$root/target/release/$package"
	elif [ -x "$root/$package" ]; then
		src_bin="$root/$package"
	else
		echo "error: release binary not found ($root/target/release/$package or $root/$package)" >&2
		exit 1
	fi
	# A copy, not a link: the binary keeps working if the checkout is moved or cleaned.
	install -Dm755 "$src_bin" "$bindir/poetradderr"
fi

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

if command -v desktop-file-validate >/dev/null 2>&1; then
	desktop-file-validate "$appdir/poetradderr.desktop"
fi
if command -v update-desktop-database >/dev/null 2>&1; then
	update-desktop-database "$appdir" >/dev/null 2>&1 || true
fi
if command -v gtk-update-icon-cache >/dev/null 2>&1; then
	gtk-update-icon-cache -f -t "$icondir" >/dev/null 2>&1 || true
fi

echo "installed $bindir/poetradderr"
if [ "$link_binary" = 1 ]; then
	echo "dev install: it is a link to $root/target/release/$package"
	echo "  cargo xt dev        rebuild and restart the overlay"
	echo "  cargo xt preview item.txt [lang]   draw the panel in this terminal"
else
	echo "look for \"Poe Traderr\" in your launcher, or run: poetradderr"
fi

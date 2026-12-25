#!/bin/sh
# Downloads, verifies (SHA-256), and installs a prebuilt Poe Traderr release tarball.
#
#   install-release.sh                      # latest release into ~/.local
#   install-release.sh --version v0.1.0     # pin a specific tag
#   install-release.sh --prefix /usr/local  # system-wide prefix
#   install-release.sh --uninstall          # remove installed binary, data, icon, desktop entry
#
# Environment overrides:
#   PT_VERSION   release tag (same as --version)
#   PREFIX       install prefix (same as --prefix; default: ~/.local)

set -eu

REPO="12sorry/poe-tradderr"
VERSION="${PT_VERSION:-}"
INSTALL_PREFIX="${PREFIX:-}"
UNINSTALL=0

usage() {
	sed -n '2,12p' "$0" | sed 's/^# \{0,1\}//'
}

while [ "$#" -gt 0 ]; do
	case "$1" in
	--version)
		[ "$#" -ge 2 ] || { echo "error: --version requires a value" >&2; exit 2; }
		VERSION="$2"
		shift 2
		;;
	--prefix)
		[ "$#" -ge 2 ] || { echo "error: --prefix requires a value" >&2; exit 2; }
		INSTALL_PREFIX="$2"
		shift 2
		;;
	--uninstall)
		UNINSTALL=1
		shift
		;;
	-h | --help)
		usage
		exit 0
		;;
	*)
		echo "error: unknown argument: $1" >&2
		exit 2
		;;
	esac
done

prefix="${INSTALL_PREFIX:-$HOME/.local}"
if [ "$UNINSTALL" = 1 ]; then
	bindir="$prefix/bin"
	if [ -n "$INSTALL_PREFIX" ]; then
		datadir="$prefix/share/poe-tradderr"
		appdir="$prefix/share/applications"
		icondir="$prefix/share/icons/hicolor"
	else
		datadir="${XDG_DATA_HOME:-$HOME/.local/share}/poe-tradderr"
		appdir="${XDG_DATA_HOME:-$HOME/.local/share}/applications"
		icondir="${XDG_DATA_HOME:-$HOME/.local/share}/icons/hicolor"
	fi
	echo "removing Poe Traderr from $prefix"
	rm -f "$bindir/poetradderr" "$appdir/poetradderr.desktop"
	rm -rf "$datadir"
	rm -f "$icondir/scalable/apps/poetradderr.svg"
	for size in 16 24 32 48 64 128 256; do
		rm -f "$icondir/${size}x${size}/apps/poetradderr.png"
	done
	if command -v update-desktop-database >/dev/null 2>&1; then
		update-desktop-database "$appdir" >/dev/null 2>&1 || true
	fi
	if command -v gtk-update-icon-cache >/dev/null 2>&1; then
		gtk-update-icon-cache -f -t "$icondir" >/dev/null 2>&1 || true
	fi
	echo "uninstalled"
	exit 0
fi

os=$(uname -s)
arch=$(uname -m)
if [ "$os" != "Linux" ] || [ "$arch" != "x86_64" ]; then
	echo "error: prebuilt releases are only published for Linux x86_64 (got $os $arch)" >&2
	exit 1
fi

for tool in tar sha256sum; do
	if ! command -v "$tool" >/dev/null 2>&1; then
		echo "error: required command not found: $tool" >&2
		exit 1
	fi
done

if command -v curl >/dev/null 2>&1; then
	fetch() { curl -fsSL "$1" -o "$2"; }
	fetch_stdout() { curl -fsSL "$1"; }
elif command -v wget >/dev/null 2>&1; then
	fetch() { wget -qO "$2" "$1"; }
	fetch_stdout() { wget -qO- "$1"; }
else
	echo "error: curl or wget is required" >&2
	exit 1
fi

if [ -z "$VERSION" ]; then
	VERSION=$(fetch_stdout "https://api.github.com/repos/${REPO}/releases/latest" \
		| sed -n 's/.*"tag_name"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' \
		| head -n 1)
	if [ -z "$VERSION" ]; then
		echo "error: failed to resolve latest release tag from GitHub" >&2
		exit 1
	fi
fi

pkg="poetradderr-${VERSION}-linux-x86_64"
tarball="${pkg}.tar.gz"
base_url="https://github.com/${REPO}/releases/download/${VERSION}"

tmpdir=$(mktemp -d)
trap 'rm -rf "$tmpdir"' EXIT INT TERM

echo "downloading ${tarball} (${VERSION})"
fetch "${base_url}/${tarball}" "${tmpdir}/${tarball}"
fetch "${base_url}/SHA256SUMS" "${tmpdir}/SHA256SUMS"

echo "verifying checksum"
(
	cd "$tmpdir"
	grep "  ${tarball}\$" SHA256SUMS | sha256sum -c -
)

tar -xzf "${tmpdir}/${tarball}" -C "$tmpdir"
if [ -n "$INSTALL_PREFIX" ]; then
	PREFIX="$INSTALL_PREFIX" sh "${tmpdir}/${pkg}/packaging/install.sh" --no-build
else
	sh "${tmpdir}/${pkg}/packaging/install.sh" --no-build
fi

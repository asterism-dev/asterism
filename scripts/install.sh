#!/bin/sh
# Usage: curl -fsSL https://github.com/asterism-dev/asterism/releases/latest/download/install.sh | sh [-s -- <server setup args>]
set -eu

# Everything runs from main, so `curl | sh` never executes a partially downloaded script.
main() {
	uname_sm=$(uname -sm)
	case $uname_sm in
	"Linux x86_64") platform=linux-x86_64 ;;
	"Linux aarch64" | "Linux arm64") platform=linux-aarch64 ;;
	"Darwin aarch64" | "Darwin arm64") platform=darwin-aarch64 ;;
	"Darwin x86_64") platform=darwin-x86_64 ;;
	*)
		echo "unsupported platform $uname_sm" >&2
		exit 1
		;;
	esac

	base=${ASTERISM_RELEASE_URL:-https://github.com/asterism-dev/asterism/releases}
	base=${base%/}
	if [ -n "${ASTERISM_VERSION:-}" ]; then
		release=$base/download/v${ASTERISM_VERSION#v}
	else
		release=$base/latest/download
	fi
	tarball=asterism-server-$platform.tar.gz
	bin=${ASTERISM_HOME:-$HOME/.asterism}/bin
	staging=$bin/.staging

	tmp=$(mktemp -d)
	trap 'rm -rf "$tmp" "$staging"' EXIT
	fetch "$release/SHA256SUMS" "$tmp/SHA256SUMS"
	fetch "$release/$tarball" "$tmp/$tarball"

	expected=$(awk -v f="$tarball" '{ n = $2; sub(/^\*/, "", n) } n == f { print tolower($1); exit }' "$tmp/SHA256SUMS")
	if command -v sha256sum >/dev/null 2>&1; then
		actual=$(sha256sum "$tmp/$tarball")
	else
		actual=$(shasum -a 256 "$tmp/$tarball")
	fi
	if [ -z "$expected" ] || [ "$expected" != "${actual%% *}" ]; then
		echo "checksum mismatch" >&2
		exit 1
	fi

	rm -rf "$staging"
	mkdir -p "$staging"
	tar -xzf "$tmp/$tarball" -C "$staging"
	key=$("$staging/asterism" server key "$staging/asterismd" "$staging/asterism")
	# A complete install of this key may be the one running; keep it.
	if [ ! -f "$bin/$key/ok" ]; then
		rm -rf "${bin:?}/${key:?}"
		mv "$staging" "$bin/${key:?}"
	fi

	"$bin/$key/asterism" server setup "$@"
}

fetch() {
	if command -v curl >/dev/null 2>&1; then
		curl -fsSL -o "$2" "$1"
	elif command -v wget >/dev/null 2>&1; then
		wget -q -O "$2" "$1"
	else
		echo "curl or wget is required" >&2
		exit 1
	fi
}

main "$@"

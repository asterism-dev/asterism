#!/bin/sh
# Runs scripts/install.sh against a local fake release built from the debug binaries (Linux only).
set -eu
cd "$(dirname "$0")/.."

cargo build -q -p asterism --bin asterismd --bin asterism
bins=${CARGO_TARGET_DIR:-target}/debug
platform=linux-$(uname -m)
work=$(mktemp -d)
H=$work/home
mkdir -p "$H" "$work/web"
echo '<html>asterism</html>' >"$work/web/mobile.html"

release=$work/release
scripts/package-server.sh "$platform" "$bins" "$work/web" "$release/download/v99.0.0"
(cd "$release/download/v99.0.0" && sha256sum ./*.tar.gz | sed 's| \./| |' >SHA256SUMS)
mkdir -p "$release/latest"
ln -s ../download/v99.0.0 "$release/latest/download"
# A release whose tarball no longer matches its SHA256SUMS.
cp -R "$release/download/v99.0.0" "$release/download/v99.0.1"
printf x >>"$release/download/v99.0.1/asterism-server-$platform.tar.gz"
cp scripts/install.sh "$release/install.sh"

python3 -u -m http.server 0 --bind 127.0.0.1 --directory "$release" >"$work/http.log" 2>&1 &
http_pid=$!
cleanup() {
	[ -x "$H/.asterism/bin/current/asterism" ] && HOME=$H "$H/.asterism/bin/current/asterism" daemon stop >/dev/null 2>&1 || true
	kill "$http_pid" 2>/dev/null || true
	rm -rf "$work"
}
trap cleanup EXIT
i=0
until port=$(sed -n 's/.* port \([0-9]*\) .*/\1/p' "$work/http.log") && [ -n "$port" ]; do
	i=$((i + 1))
	[ "$i" -lt 50 ] || { echo "http server did not start" >&2; exit 1; }
	sleep 0.1
done
remote_port=$(python3 -c 'import socket; s = socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1])')

# Pipes install.sh into sh like `curl … | sh -s -- <args>` does.
run_installer() {
	curl -fsSL "http://127.0.0.1:$port/install.sh" |
		env -u ASTERISM_HOME -u ASTERISM_SOCKET HOME="$H" ASTERISM_RELEASE_URL="http://127.0.0.1:$port" \
			ASTERISM_TEST_REMOTE_PORT="$remote_port" sh -s -- "$@"
}

failures=0
check() {
	name=$1
	shift
	if "$@"; then echo "ok - $name"; else echo "FAIL - $name"; failures=$((failures + 1)); fi
}

installs_and_prints_pairing_url() {
	out=$(run_installer --no-service) || return 1
	[ -x "$H/.asterism/bin/current/asterismd" ] || return 1
	case $out in *'#token='*) ;; *) return 1 ;; esac
}

is_idempotent() {
	before=$(ls -i "$H/.asterism/state.db") || return 1
	out=$(run_installer --no-service) || return 1
	[ "$(ls -i "$H/.asterism/state.db")" = "$before" ] || return 1
	case $out in *'#token='*) ;; *) return 1 ;; esac
}

refuses_bad_checksum() {
	before=$(ls -lR "$H/.asterism/bin")
	if out=$(ASTERISM_VERSION=99.0.1 run_installer --no-service 2>&1); then return 1; fi
	case $out in *'checksum mismatch'*) ;; *) return 1 ;; esac
	[ "$(ls -lR "$H/.asterism/bin")" = "$before" ]
}

rejects_unsupported_platforms() {
	shims=$work/shims
	mkdir -p "$shims"
	printf '#!/bin/sh\necho "Linux armv7l"\n' >"$shims/uname"
	printf '#!/bin/sh\necho "$0 $*" >>"%s/downloads.log"\nexit 1\n' "$work" >"$shims/curl"
	cp "$shims/curl" "$shims/wget"
	chmod +x "$shims/uname" "$shims/curl" "$shims/wget"
	if out=$(PATH="$shims:$PATH" HOME="$H" sh scripts/install.sh 2>&1); then return 1; fi
	case $out in *'unsupported platform Linux armv7l'*) ;; *) return 1 ;; esac
	[ ! -e "$work/downloads.log" ]
}

check "install.sh installs and prints a pairing URL" installs_and_prints_pairing_url
check "install.sh is idempotent" is_idempotent
check "install.sh refuses a bad checksum" refuses_bad_checksum
check "install.sh rejects unsupported platforms" rejects_unsupported_platforms
[ "$failures" = 0 ]

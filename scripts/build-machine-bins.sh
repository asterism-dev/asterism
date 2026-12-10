#!/bin/sh
# Builds target/machine/linux-<arch>/{asterismd,asterism} for Linux machines; a machine of the daemon's own platform gets the daemon's own build.
set -eu
cd "$(dirname "$0")/.."

RUST_IMAGE=rust:1.99.1-alpine
BINS="asterismd asterism"

# ponytail: amd64 builds run emulated on Apple silicon and are slow; switch to cargo-zigbuild if this gets in the way.
linux_pairs="amd64:x86_64 arm64:aarch64"
for pair in $linux_pairs; do
	docker_arch=${pair%%:*}
	arch=${pair#*:}
	docker run --rm --platform "linux/$docker_arch" \
		-v "$PWD":/src -v "asterism-machine-cargo-$arch":/usr/local/cargo/registry -w /src \
		"$RUST_IMAGE" sh -c "apk add --no-cache build-base && cargo build -p asterism --bin asterismd --bin asterism --release --target-dir target/linux-$arch"
	mkdir -p "target/machine/linux-$arch"
	for bin in $BINS; do cp "target/linux-$arch/release/$bin" "target/machine/linux-$arch/"; done
done

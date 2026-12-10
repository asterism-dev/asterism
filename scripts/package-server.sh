#!/bin/sh
# Writes <out_dir>/asterism-server-<platform>.tar.gz with asterismd, asterism and web/ at its root.
set -eu
[ $# = 4 ] || { echo "usage: $0 <platform> <bin_dir> <web_dir> <out_dir>" >&2; exit 2; }
platform=$1 bin_dir=$2 web_dir=$3 out_dir=$4

stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT
cp "$bin_dir/asterismd" "$bin_dir/asterism" "$stage/"
chmod 755 "$stage/asterismd" "$stage/asterism"
cp -R "$web_dir" "$stage/web"
mkdir -p "$out_dir"
# Keeps macOS tar from adding ._ metadata files.
COPYFILE_DISABLE=1 tar -czf "$out_dir/asterism-server-$platform.tar.gz" -C "$stage" asterismd asterism web

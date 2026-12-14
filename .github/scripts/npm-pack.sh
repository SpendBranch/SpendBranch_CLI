#!/bin/sh
# Builds the npm package of one release: npm-pack.sh <dist> <version> <out-dir>
# (dist: the release's files, with install.sh, install.ps1 and SHA256SUMS). Used by the release and
# by npm-test.mjs, so what is tested is what is published.
set -eu

dist=$1 version=$2 out=$3
root=$(cd "$(dirname "$0")/../.." && pwd)

mkdir -p "$out"
out=$(cd "$out" && pwd)
cp -R "$root/npm/." "$out/"
cp "$dist/install.sh" "$dist/install.ps1" "$dist/SHA256SUMS" "$out/"
cd "$out"
sed "s/\"version\": \"0.0.0\"/\"version\": \"$version\"/" package.json > package.json.new
mv package.json.new package.json
grep -qF "\"version\": \"$version\"" package.json
npm pack --silent > /dev/null
ls "$out/spendbranch-$version.tgz"

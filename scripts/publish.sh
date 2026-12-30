#!/usr/bin/env bash
# Publish every crate to crates.io, dependencies first. Needs `cargo login`.
# Can be stopped and run again: versions that are already there are skipped.
# crates.io accepts five new names at once and then one every ten minutes, so
# the very first release takes about two hours.
# usage: publish.sh [--list]
set -euo pipefail
cd "$(dirname "$0")/.."
crates=$(cargo metadata --no-deps --format-version 1 | node -e '
  const all = JSON.parse(require("fs").readFileSync(0)).packages.filter(p => p.publish === null)
  const names = new Set(all.map(p => p.name)), done = new Set()
  while (done.size < all.length) {
    const ready = all.filter(p => !done.has(p.name) && p.dependencies.every(d => !names.has(d.name) || done.has(d.name)))
    if (!ready.length) throw new Error("the crates depend on each other in a circle")
    for (const p of ready) { done.add(p.name); console.log(p.name, p.version) }
  }')
[ "${1:-}" = --list ] && { echo "$crates"; exit; }
[ -z "$(git status --porcelain)" ] || { echo "error: commit your changes first" >&2; exit 1; }
log=$(mktemp); trap 'rm -f "$log"' EXIT
while read -r name version <&3; do
  if curl -sf "https://index.crates.io/${name:0:2}/${name:2:2}/$name" | grep -q "\"vers\":\"$version\""; then
    echo "$name $version: already published"; continue
  fi
  until cargo publish --locked -p "$name" >"$log" 2>&1; do
    grep -qE "429|Too Many Requests" "$log" || { cat "$log" >&2; echo "error: $name was not published" >&2; exit 1; }
    echo "$name $version: waiting for the crates.io limit on new names ($(date +%H:%M))"; sleep 300
  done
  echo "$name $version: published"
done 3<<<"$crates"

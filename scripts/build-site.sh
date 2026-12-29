#!/bin/sh
# Put the home page together: site/ and the files of the repository that it links to.
#
#   scripts/build-site.sh <folder>              everything, with the videos from the release "site-assets" (needs gh)
#   scripts/build-site.sh --no-video <folder>   without the videos
set -eu

# The wide one, and the one for phones.
VIDEOS="circuitry-in-90-seconds.mp4:441e05aa023e16bdba2ac388250d68599fe4da53dbc3485d02ec5e0fabf68f6e
circuitry-in-90-seconds-vertical.mp4:fef31f0867045be1c2a9967ff6ea8b2152a91aecd9c9311dbcb5020b1d6e667f"

video=yes
if [ "${1:-}" = "--no-video" ]; then video=no; shift; fi
out=${1:?usage: scripts/build-site.sh [--no-video] <folder>}
root=$(cd "$(dirname "$0")/.." && pwd)

if [ -e "$out" ] && [ -n "$(ls -A "$out" 2>/dev/null)" ] && [ ! -f "$out/.circuitry-site" ]; then
  echo "build-site: $out isn't empty and wasn't made by this script; choose another folder" >&2
  exit 1
fi
rm -rf "$out"
mkdir -p "$out"
: > "$out/.circuitry-site"

cp -R "$root/site/." "$out/"
rm -f "$out/README.md"
cp "$root/scripts/install.sh" "$out/install.sh"
cp "$root/docs/guidebook/circuitry-guidebook.pdf" "$root/docs/guidebook/circuitry-guidebook.epub" "$out/"
for icon in favicon.ico favicon.svg apple-touch-icon.png; do cp "$root/docs/assets/brand/favicon/$icon" "$out/"; done
cp "$root/docs/assets/brand/social/circuitry-social-preview.png" "$out/social.png"

if [ "$video" = yes ]; then
  for entry in $VIDEOS; do
    name=${entry%%:*} expected=${entry#*:}
    gh release download site-assets --repo KenanKStipek/circuitry --pattern "$name" --dir "$out" --clobber
    sum=$( (sha256sum "$out/$name" 2>/dev/null || shasum -a 256 "$out/$name") | cut -d' ' -f1)
    if [ "$sum" != "$expected" ]; then
      echo "build-site: $name has the checksum $sum, not $expected" >&2
      exit 1
    fi
  done
fi
echo "build-site: wrote $out"

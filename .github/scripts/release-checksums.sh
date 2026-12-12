#!/usr/bin/env bash
# Writes SHA256SUMS.txt for every Donut* asset of release TAG and uploads it,
# replacing an older one. The app updater refuses a release it cannot verify
# against this file, so release.yml runs it as soon as the builds are up, and
# again once the Flatpak and the Snap are attached.
#
#   bash .github/scripts/release-checksums.sh TAG [COPY_TO]
#
# COPY_TO gets a copy of the file, for the attestation step.
#
# Needs GH_TOKEN and GITHUB_REPOSITORY.
set -euo pipefail

if [ "$#" -lt 1 ] || [ "$#" -gt 2 ] || [ -z "$1" ]; then
  printf 'Usage: %s TAG [COPY_TO]\n' "$0" >&2
  exit 2
fi

tag=$1
copy_to=${2:-}
: "${GITHUB_REPOSITORY:?GITHUB_REPOSITORY must identify the release repository}"
assets_dir=$(mktemp -d)
trap 'rm -rf -- "$assets_dir"' EXIT

gh release download --repo "$GITHUB_REPOSITORY" --dir "$assets_dir" --pattern 'Donut*' -- "$tag"
(
  cd -- "$assets_dir"
  # Produce the same manifest order regardless of the runner's locale.
  export LC_ALL=C
  unset GLOBSORT
  shopt -s nullglob
  assets=(Donut*)
  if [ "${#assets[@]}" -eq 0 ]; then
    printf 'No Donut release assets were downloaded for %s.\n' "$tag" >&2
    exit 1
  fi
  for asset in "${assets[@]}"; do
    if [ ! -f "$asset" ] || [ -L "$asset" ]; then
      printf 'Expected a regular release asset: %s\n' "$asset" >&2
      exit 1
    fi
  done
  sha256sum -- "${assets[@]}" > SHA256SUMS.txt
)

manifest=$assets_dir/SHA256SUMS.txt
# Resolve relative copy paths from the caller, not the download directory;
# do not touch the published manifest if the requested local copy fails.
if [ -n "$copy_to" ]; then
  cp -- "$manifest" "$copy_to"
fi
cat -- "$manifest"
gh release upload --clobber --repo "$GITHUB_REPOSITORY" -- "$tag" "$manifest"

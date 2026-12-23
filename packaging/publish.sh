#!/usr/bin/env bash
# Publishes the packages in the current folder as the release of the tag
# GITHUB_REF_NAME, or adds them to it when it is already out (a macOS build
# that passed on a second run). Called by .github/workflows/release.yml.
set -euo pipefail
shopt -s nullglob

tag=$GITHUB_REF_NAME
linux=(relay-*.tar.gz)
macos=(relay-*.dmg)
no_mac="The macOS build of this release failed. It is added here once it passes."

if [ ${#linux[@]} -eq 0 ]; then
  echo "::error::no Linux package to publish"
  exit 1
fi

if gh release view "$tag" > /dev/null 2>&1; then
  if [ ${#macos[@]} -gt 0 ]; then
    gh release upload "$tag" "${macos[@]}" --clobber
    notes=$(gh release view "$tag" --json body --jq .body)
    gh release edit "$tag" --notes "${notes//"$no_mac"/}"
  fi
  exit 0
fi

if [ ${#macos[@]} -eq 0 ]; then
  echo "::warning::publishing $tag without the macOS build"
  gh release create "$tag" "${linux[@]}" --generate-notes --notes "$no_mac"
else
  gh release create "$tag" "${linux[@]}" "${macos[@]}" --generate-notes
fi

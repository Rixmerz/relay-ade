#!/usr/bin/env bash
# Runs publish.sh against a stand-in for gh and checks what it asks for.
set -euo pipefail

script=$(cd "$(dirname "$0")" && pwd)/publish.sh
dir=$(mktemp -d)
trap 'rm -rf "$dir"' EXIT
cd "$dir"
mkdir bin
cat > bin/gh <<'GH'
#!/usr/bin/env bash
if [ "$2" = view ]; then
  [ -e published ] || exit 1
  [ $# -gt 3 ] && cat published
  exit 0
fi
echo "$*" >> calls
GH
chmod +x bin/gh
export PATH="$dir/bin:$PATH" GITHUB_REF_NAME=v9.9.9

check() {
  if ! grep -qF -- "$2" <<< "$1"; then
    echo "expected '$2' in: $1"
    exit 1
  fi
}

if bash "$script" > /dev/null; then
  echo "published with no package"
  exit 1
fi

touch relay-v9-x86_64-linux.tar.gz
out=$(bash "$script")
check "$out" "::warning::"
check "$(cat calls)" "release create v9.9.9 relay-v9-x86_64-linux.tar.gz --generate-notes --notes The macOS build"

# The macOS job passed on a second run: the release is already out.
sed 's/.*--notes //' calls > published
echo "What's Changed" >> published
rm calls
touch relay-v9-arm64-macos.dmg
bash "$script"
check "$(cat calls)" "release upload v9.9.9 relay-v9-arm64-macos.dmg --clobber"
check "$(cat calls)" "What's Changed"
if grep -q "build of this release failed" calls; then
  echo "the note about macOS stayed"
  exit 1
fi

rm calls published
bash "$script"
check "$(cat calls)" "release create v9.9.9 relay-v9-x86_64-linux.tar.gz relay-v9-arm64-macos.dmg --generate-notes"
echo "publish.sh: ok"

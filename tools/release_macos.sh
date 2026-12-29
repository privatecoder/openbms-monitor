#!/usr/bin/env bash
# The macOS half of a release, run locally on Apple silicon. The Windows installers are built by
# .github/workflows/release.yml when the tag arrives; its jobs create the prerelease, and its last job writes
# latest.json once all three signed update packages are on it.
#
#   tools/release_macos.sh 0.4.7-beta            # build, sign, push main + tag atomically, wait for the release, upload
#   tools/release_macos.sh 0.4.7-beta --resume   # the tag is pushed already (e.g. the upload failed): build and upload
#
# Signing key: TAURI_SIGNING_PRIVATE_KEY (path or content), default ~/.tauri/openbms-monitor-updater.key. Its password:
# TAURI_SIGNING_PRIVATE_KEY_PASSWORD, else asked for on the terminal. Neither is printed, exported to npm or git, or
# stored; only the bundling step gets them.
set -euo pipefail
set +x
version="${1:?version, e.g. 0.4.7-beta}"
resume="${2:-}"
tag="v$version"
root="$(cd "$(dirname "$0")/.." && pwd)"
cd "$root"

# the signing inputs, taken out of the environment at once
key="${TAURI_SIGNING_PRIVATE_KEY:-$HOME/.tauri/openbms-monitor-updater.key}"
pass="${TAURI_SIGNING_PRIVATE_KEY_PASSWORD-}"
pass_set="${TAURI_SIGNING_PRIVATE_KEY_PASSWORD+x}"
unset TAURI_SIGNING_PRIVATE_KEY TAURI_SIGNING_PRIVATE_KEY_PASSWORD

fail() { echo "$*" >&2; exit 1; }
[ "$(uname -s)-$(uname -m)" = "Darwin-arm64" ] || fail "needs macOS on Apple silicon"
# the bundle takes its version from tauri.conf.json, the notes from package.json, the crates from Cargo.toml
[ "$(node -p "require('./app/package.json').version")" = "$version" ] || fail "app/package.json is not $version"
[ "$(node -p "require('./app/src-tauri/tauri.conf.json').version")" = "$version" ] || fail "tauri.conf.json is not $version"
grep -q "^version = \"$version\"$" Cargo.toml || fail "Cargo.toml is not $version"
tools/release_notes.sh "$version" > /dev/null
[ "$(git rev-parse --abbrev-ref HEAD)" = "main" ] || fail "not on main"
# nothing uncommitted and nothing untracked among the build inputs: the signed app is exactly the tagged commit
git diff --quiet && git diff --cached --quiet || fail "uncommitted changes in tracked files"
[ -z "$(git status --porcelain --untracked-files=all -- app crates data help tools Cargo.toml Cargo.lock)" ] || fail "untracked files among the build inputs"
gh auth status > /dev/null 2>&1 || fail "gh is not logged in"
head="$(git rev-parse HEAD)"
if [ "$resume" = "--resume" ]; then
  [ "$(git ls-remote origin "refs/tags/$tag" | cut -f1)" = "$head" ] || fail "remote tag $tag is not HEAD"
else
  [ -z "$resume" ] || fail "unknown option $resume"
  git rev-parse -q --verify "refs/tags/$tag" > /dev/null && fail "tag $tag exists already (use --resume)"
  [ -z "$(git ls-remote origin "refs/tags/$tag")" ] || fail "remote tag $tag exists already (use --resume)"
fi
[ -r "$key" ] || [ "${key#untrusted}" != "$key" ] || fail "no updater key"
if [ -z "$pass_set" ]; then
  read -rsp "Password of the updater key: " pass < /dev/tty
  echo
fi

target=aarch64-apple-darwin
config=src-tauri/tauri.release.conf.json
# install and compile without the signing inputs; only the bundling step gets them
(cd app && npm ci && npx tauri build --target "$target" --config "$config" --no-bundle)
(cd app && TAURI_SIGNING_PRIVATE_KEY="$key" TAURI_SIGNING_PRIVATE_KEY_PASSWORD="$pass" npx tauri bundle --target "$target" --bundles app,dmg --config "$config")
pass=""
[ "$(git rev-parse HEAD)" = "$head" ] && git diff --quiet || fail "the tree changed during the build"
bundle="target/$target/release/bundle"
dmg="$(ls "$bundle"/dmg/*_"$version"_aarch64.dmg)"
app_tgz="$bundle/macos/OpenBMS Monitor.app.tar.gz"
[ -f "$app_tgz" ] && [ -s "$app_tgz.sig" ] || fail "no signed update package in $bundle/macos"
python3 -I tools/check_update_sig.py "$app_tgz.sig" || fail "the update package is not signed with the app's updater key"
# the names the earlier releases used and latest.json looks for (GitHub turns the space into a dot)
out="$(mktemp -d)"
trap 'rm -rf "$out"' EXIT
cp "$app_tgz" "$out/OpenBMS Monitor_aarch64.app.tar.gz"
cp "$app_tgz.sig" "$out/OpenBMS Monitor_aarch64.app.tar.gz.sig"

if [ "$resume" != "--resume" ]; then
  git tag "$tag"
  # one atomic push: either main and the tag arrive, or neither (no Windows build for a tag without main)
  git push --atomic origin main "refs/tags/$tag"
fi
# the Windows jobs own the release: wait for it (at most 30 minutes), then add the macOS files
for _ in $(seq 60); do gh release view "$tag" > /dev/null 2>&1 && break; sleep 30; done
gh release view "$tag" > /dev/null 2>&1 || fail "no release $tag after 30 minutes; rerun with --resume once it exists"
# the archive before its signature: latest.json waits for the signature, so the archive is complete by then
gh release upload "$tag" "$dmg" "$out/OpenBMS Monitor_aarch64.app.tar.gz" --clobber
gh release upload "$tag" "$out/OpenBMS Monitor_aarch64.app.tar.gz.sig" --clobber
echo "macOS files uploaded to $tag; the Release workflow adds the Windows installers and latest.json"

#!/usr/bin/env bash
# The macOS half of a release, run locally on Apple silicon. The tag starts .github/workflows/release.yml: a prepare
# job checks the versions and creates the prerelease, the Windows jobs add their installers, and the last job writes
# latest.json once all three signed update packages are on the release.
#
#   tools/release_macos.sh 0.4.7-beta            # build, sign, push main + tag atomically, wait for the release, upload
#   tools/release_macos.sh 0.4.7-beta --resume   # the tag is on GitHub already: upload the files signed before
#
# The signed files are kept in target/release-macos/<version>/; --resume uploads exactly those (never a new build), and
# refuses when GitHub has different ones. Signing key: TAURI_SIGNING_PRIVATE_KEY (path or content), default
# ~/.tauri/openbms-monitor-updater.key. Its password: TAURI_SIGNING_PRIVATE_KEY_PASSWORD, else asked on the terminal,
# or in a hidden macOS dialog when there is no terminal.
# Neither is printed, given to npm or git, or stored; only the bundler gets them.
set -euo pipefail
set +x
version="${1:?version, e.g. 0.4.7-beta}"
resume="${2:-}"
tag="v$version"
root="$(cd "$(dirname "$0")/.." && pwd)"
cd "$root"

# the signing inputs, taken out of the environment at once
default_key="$HOME/.tauri/openbms-monitor-updater.key"
key="${TAURI_SIGNING_PRIVATE_KEY:-$default_key}"
pass="${TAURI_SIGNING_PRIVATE_KEY_PASSWORD-}"
pass_set="${TAURI_SIGNING_PRIVATE_KEY_PASSWORD+x}"
unset TAURI_SIGNING_PRIVATE_KEY TAURI_SIGNING_PRIVATE_KEY_PASSWORD

fail() { echo "$*" >&2; exit 1; }
inputs="app crates data help tools Cargo.toml Cargo.lock CHANGELOG.md"
# nothing changed, staged or untracked among the listed build inputs (CHANGELOG.md is bundled into the About view)
clean() {
  local changes
  # shellcheck disable=SC2086
  git diff --quiet -- $inputs && git diff --cached --quiet -- $inputs || fail "uncommitted or staged changes among the build inputs"
  # shellcheck disable=SC2086
  changes="$(git status --porcelain --untracked-files=all -- $inputs)" || fail "cannot check build inputs"
  [ -z "$changes" ] || fail "untracked files among the build inputs"
}
# the remote tag's commit, "" when absent; a failed lookup stops (it never counts as absent)
remote_tag() {
  local out rc=0 ref="refs/tags/$tag"
  out="$(git ls-remote --exit-code origin "$ref" "$ref^{}" 2>/dev/null)" || rc=$?
  case $rc in
    0) awk -v ref="$ref" '$2 == ref { direct = $1 } $2 == ref "^{}" { peeled = $1 }
         END { if (!direct && !peeled) exit 1; print (peeled ? peeled : direct) }' <<<"$out" ;;
    2) ;;
    *) fail "cannot reach origin" ;;
  esac
}
# Recompute the complete list so a missing digest or a renamed file also fails comparison.
kept_record() (
  cd "$keep" || exit 1
  printf '%s\n' "$head"
  shasum -a 256 ./*.dmg "$archive" "$archive.sig"
)

[ "$(uname -s)-$(uname -m)" = "Darwin-arm64" ] || fail "needs macOS on Apple silicon"
# the bundle takes its version from tauri.conf.json, the notes from package.json, the crates from Cargo.toml
[ "$(node -p "require('./app/package.json').version")" = "$version" ] || fail "app/package.json is not $version"
[ "$(node -p "require('./app/src-tauri/tauri.conf.json').version")" = "$version" ] || fail "tauri.conf.json is not $version"
grep -q "^version = \"$version\"$" Cargo.toml || fail "Cargo.toml is not $version"
tools/release_notes.sh "$version" > /dev/null
[ "$(git rev-parse --abbrev-ref HEAD)" = "main" ] || fail "not on main"
clean
gh auth status > /dev/null 2>&1 || fail "gh is not logged in"
head="$(git rev-parse HEAD)"
remote="$(remote_tag)"
local_tag="$(git rev-parse -q --verify "refs/tags/$tag^{commit}" || true)"
keep="target/release-macos/$version"
archive="OpenBMS Monitor_aarch64.app.tar.gz"

if [ "$resume" = "--resume" ]; then
  [ "$remote" = "$head" ] || fail "remote tag $tag is not HEAD"
  [ -s "$keep/verified.sha256" ] || fail "no verified build record in $keep"
  [ -f "$keep/$archive" ] && [ -s "$keep/$archive.sig" ] && ls "$keep"/*.dmg > /dev/null 2>&1 || fail "no signed files kept in $keep"
else
  [ -z "$resume" ] || fail "unknown option $resume"
  [ -z "$remote" ] || fail "remote tag $tag exists already (use --resume)"
  # a local tag from a rejected push is fine when it is this commit
  [ -z "$local_tag" ] || [ "$local_tag" = "$head" ] || fail "local tag $tag points elsewhere"
  if [ "$key" = "$default_key" ]; then [ -r "$key" ] || fail "no updater key at $key"; fi
  if [ -z "$pass_set" ]; then
    if { : < /dev/tty; } 2>/dev/null; then
      read -rsp "Password of the updater key: " pass < /dev/tty
      echo
    else
      # no terminal (e.g. started from an editor or an assistant's shell): a macOS dialog with a hidden answer
      pass="$(osascript -e 'text returned of (display dialog "Password of the OpenBMS Monitor updater key" default answer "" with hidden answer with title "OpenBMS Monitor release")')" || fail "no password given"
    fi
  fi
  target=aarch64-apple-darwin
  config=src-tauri/tauri.release.conf.json
  # install and compile without the signing inputs; only the bundler gets them, called directly (not through npm)
  (cd app && npm ci && ./node_modules/.bin/tauri build --target "$target" --config "$config" --no-bundle)
  (cd app && TAURI_SIGNING_PRIVATE_KEY="$key" TAURI_SIGNING_PRIVATE_KEY_PASSWORD="$pass" ./node_modules/.bin/tauri bundle --target "$target" --bundles app,dmg --config "$config")
  pass=""
  bundle="target/$target/release/bundle"
  dmg="$(ls "$bundle"/dmg/*_"$version"_aarch64.dmg)"
  [ -f "$bundle/macos/OpenBMS Monitor.app.tar.gz" ] && [ -s "$bundle/macos/OpenBMS Monitor.app.tar.gz.sig" ] || fail "no signed update package in $bundle/macos"
  python3 -I tools/check_update_sig.py "$bundle/macos/OpenBMS Monitor.app.tar.gz.sig" || fail "the update package is not signed with the app's updater key"
  # kept for --resume, under the names the earlier releases used (GitHub turns the space into a dot)
  rm -rf "$keep"; mkdir -p "$keep"
  cp "$dmg" "$keep/"
  cp "$bundle/macos/OpenBMS Monitor.app.tar.gz" "$keep/$archive"
  cp "$bundle/macos/OpenBMS Monitor.app.tar.gz.sig" "$keep/$archive.sig"
  # the same checks again right before tagging: nothing may have changed or been staged during the build
  [ "$(git rev-parse HEAD)" = "$head" ] || fail "HEAD moved during the build"
  clean
  kept_record > "$keep/verified.tmp"
  mv "$keep/verified.tmp" "$keep/verified.sha256"
  [ -n "$local_tag" ] || git tag "$tag" "$head"
  # one atomic push: either main and the tag arrive, or neither
  git push --atomic origin main "refs/tags/$tag"
fi

# the workflow's prepare job owns the release: wait for it (at most 30 minutes)
for _ in $(seq 60); do gh release view "$tag" > /dev/null 2>&1 && break; sleep 30; done
gh release view "$tag" > /dev/null 2>&1 || fail "no release $tag after 30 minutes; rerun with --resume once it exists"

# upload only what is missing; a file GitHub already has must be the very same (else stop, never replace)
dl="$(mktemp -d)"; trap 'rm -rf "$dl"' EXIT
names="$(gh release view "$tag" --json assets -q '.assets[].name')"
up() { # local file, published name
  if grep -qxF "$2" <<<"$names"; then
    gh release download "$tag" -p "$2" -D "$dl" --clobber
    cmp -s "$1" "$dl/$2" || fail "$2 on GitHub differs from the signed file kept in $keep; not replaced"
  else
    gh release upload "$tag" "$1"
  fi
}
[ "$(git rev-parse HEAD)" = "$head" ] || fail "HEAD moved before upload"
kept_record | cmp -s - "$keep/verified.sha256" || fail "kept files or commit differ from the verified build in $keep"
dmg="$(ls "$keep"/*.dmg)"
up "$dmg" "$(basename "$dmg" | tr ' ' .)"
# the archive before its signature: latest.json waits for the signature, so the archive is complete by then
up "$keep/$archive" "$(tr ' ' . <<<"$archive")"
up "$keep/$archive.sig" "$(tr ' ' . <<<"$archive").sig"
echo "macOS files on $tag; the Release workflow adds the Windows installers and latest.json"

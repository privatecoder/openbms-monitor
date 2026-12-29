#!/bin/sh
# The CI's macOS check list, run locally before a push (the CI skips it on pushes to main).
# CHROMIUM_PATH: a local Chromium for the walkthroughs (else the installed Google Chrome).
set -eu
cd "$(dirname "$0")/.."
(cd app && npm ci)
python3 tools/gen_help.py
git diff --exit-code -- help app/src/generated
# as in CI: a generated file that is new but untracked would be bundled locally and missing elsewhere
changes="$(git status --porcelain --untracked-files=all -- help app/src/generated)" || { echo "cannot check generated files" >&2; exit 1; }
[ -z "$changes" ] || { echo "untracked generated files" >&2; exit 1; }
python3 -m unittest discover -s tools
(cd app && npx tsc --noEmit -p . && npx tsc --noEmit -p e2e && npm test && npm run build && sh ../tools/check_sim_bundle.sh)
cargo test --workspace
cargo test -p openbms-read --features test-harness
rustup run stable cargo clippy --workspace --all-targets -- -D warnings
rustup run stable cargo clippy -p openbms-read --features test-harness --all-targets -- -D warnings
(cd app && npm run e2e)
echo "all checks passed"

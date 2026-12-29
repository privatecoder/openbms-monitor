#!/bin/sh
# The simulated bank (app/src/sim/) is dev-server only: fail when the production bundle in app/dist holds any of its
# traces, when the bundle is missing, or when a trace string no longer exists in the simulator (positive control).
# Run after `npm run build` in app/.
set -eu
cd "$(dirname "$0")/../app"
test -f dist/index.html || { echo "no app/dist/index.html: build first" >&2; exit 1; }
ls dist/assets/*.js >/dev/null 2>&1 || { echo "no JS assets in app/dist/assets" >&2; exit 1; }
# a string from the boot, one from the start, one only the Rust vectors carry (the unlisted build id)
for trace in OPENBMS_SIM_BUNDLE sim.storage. 0123456789abcdef; do
  grep -rqF -- "$trace" src/sim src/generated/sim.vectors.json || { echo "positive control failed: \"$trace\" not in the simulator" >&2; exit 1; }
  if grep -rqF -- "$trace" dist; then echo "simulator trace \"$trace\" in app/dist" >&2; exit 1; fi
done
echo "bundle has no simulator"

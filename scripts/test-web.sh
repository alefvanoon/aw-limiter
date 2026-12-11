#!/bin/sh
set -eu

repo_root=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
cd "$repo_root"

for test_file in \
  integrations/aw-limiter/dashboard/dashboard-core.test.mjs \
  integrations/aw-limiter/dashboard/timer.test.mjs \
  extensions/brave/content-script.test.mjs \
  extensions/brave/service-worker.test.mjs \
  extensions/gnome/receipt-state.test.mjs \
  extensions/kwin/main.test.mjs
do
  printf 'Running %s\n' "$test_file"
  node --test --test-isolation=none --test-force-exit --test-timeout=30000 "$test_file"
done

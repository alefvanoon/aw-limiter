#!/bin/sh
set -eu

repo_root=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
cd "$repo_root"

for test_file in \
  integrations/aw-limiter/dashboard/dashboard-core.test.mjs \
  integrations/aw-limiter/dashboard/timer.test.mjs \
  extensions/brave/content-script.test.mjs \
  extensions/brave/service-worker.test.mjs \
  extensions/kwin/main.test.mjs
do
  printf 'Running %s\n' "$test_file"
  timeout --signal=TERM --kill-after=5s 30s node --test "$test_file"
done

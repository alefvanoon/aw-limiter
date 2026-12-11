#!/bin/sh
set -eu

repo_root=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
cd "$repo_root"

for timezone in UTC America/New_York Pacific/Kiritimati; do
  printf 'Testing timer and budget dates in %s\n' "$timezone"
  TZ="$timezone" timeout --signal=TERM --kill-after=5s 120s \
    cargo test --locked --all-features --lib timer::tests
  TZ="$timezone" timeout --signal=TERM --kill-after=5s 120s \
    cargo test --locked --all-features --test budget
done

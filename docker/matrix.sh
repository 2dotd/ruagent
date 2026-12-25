#!/bin/bash
# Runs inside the ruagent-test container. Per crate: fmt --check, clippy -D warnings, nextest.
# Per-crate (not --workspace) so one crate that fails to compile does not hide the others.
# Output: reports/matrix/<crate>.{fmt,clippy,test}.log, reports/junit-<crate>.xml, reports/matrix.tsv
set -u
cd /work
mkdir -p reports/matrix
OUT=reports/matrix.tsv
CRATES="${CRATE:-$(for d in crates/*/; do sed -n 's/^name *= *"\(.*\)"/\1/p' "$d/Cargo.toml" | head -1; done)}"
# Partial run (CRATE=…): keep the other crates' previous rows; their rows are re-appended below.
PREV=$(mktemp)
[ -n "${CRATE:-}" ] && [ -f "$OUT" ] && tail -n +2 "$OUT" > "$PREV"
printf 'crate\tfmt_rc\tclippy_rc\ttest_rc\n' > "$OUT"
for c in $CRATES; do grep -v "^$c	" "$PREV" > "$PREV.n"; mv "$PREV.n" "$PREV"; done
cat "$PREV" >> "$OUT"
for c in $CRATES; do
  L=reports/matrix/$c
  cargo fmt -p "$c" -- --check > "$L.fmt.log" 2>&1; f=$?
  cargo clippy -p "$c" --all-targets --color never -- -D warnings > "$L.clippy.log" 2>&1; k=$?
  : > "reports/junit-$c.xml"
  cargo nextest run -p "$c" --config-file docker/nextest.toml --profile ci --no-fail-fast --no-tests=pass --color never \
    > "$L.test.log" 2>&1; t=$?
  # junit only counts when this run produced it (newer than the placeholder).
  J=$(ls -t /cache/target/nextest/ci/junit.xml /work/target/nextest/ci/junit.xml 2>/dev/null | head -1)
  if [ -n "$J" ] && [ "$J" -nt "reports/junit-$c.xml" ]; then cp "$J" "reports/junit-$c.xml"; else : > "reports/junit-$c.xml"; fi
  printf '%s\t%s\t%s\t%s\n' "$c" "$f" "$k" "$t" >> "$OUT"
  echo "$c fmt=$f clippy=$k test=$t"
done
python3 docker/status.py

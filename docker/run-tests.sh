#!/bin/sh
# Usage: docker/run-tests.sh <target> [arg]
#   unit [crate…]        nextest for the workspace or the given crates (junit → reports/junit-unit.xml)
#   quick                unit for crates changed since the last quick run (+ ruagent-itest)
#   matrix [crate…]      per-crate fmt/clippy/nextest → reports/STATUS.md
#   lint                 fmt --check + clippy -D warnings
#   doc | e2e | cov      doctests | cli e2e | llvm-cov (reports/coverage.json, lcov.info)
#   go-ref <pkg> [label] Go reference tests, offline → reports/go-ref-<label>.tsv
#   all                  lint + unit + doc + e2e
set -eu
cd "$(dirname "$0")"
TARGET="${1:-all}"
ARG="${2:-}"
C="docker compose -f compose.test.yaml"
REPORTS=../reports
mkdir -p "$REPORTS"

if [ "$TARGET" = go-ref ]; then
  PKG="${ARG:-./pkg/chat/...}"
  LABEL="${3:-$(echo "$PKG" | sed -e 's#^\./##' -e 's#/\.\.\.$##' -e 's#^pkg/##' -e 's#/#-#g')}"
  $C build -q fetch
  [ -n "${SKIP_GO_FETCH:-}" ] || $C run --rm go-fetch >/dev/null
  rc=0
  PKG="$PKG" LABEL="$LABEL" $C run --rm go-ref || rc=$?
  LABEL="$LABEL" $C run --rm go-ref-tsv
  echo "go-ref $LABEL rc=$rc: $(cut -f1 "$REPORTS/go-ref-$LABEL.tsv" | sort | uniq -c | tr '\n' ' ')"
  exit $rc
fi

$C build -q fetch
$C run --rm fetch >/dev/null
case "$TARGET" in
  unit)   CRATE="$ARG" $C run --rm unit ;;
  quick)  STAMP="$REPORTS/.quick-stamp"
          if [ -f "$STAMP" ]; then
            CRATES=$(for d in ../crates/*/; do
              [ -n "$(find "$d" -newer "$STAMP" -type f \( -name '*.rs' -o -name Cargo.toml -o -path '*/testdata/*' \) | head -1)" ] \
                && sed -n 's/^name *= *"\(.*\)"/\1/p' "$d/Cargo.toml" | head -1
            done | tr '\n' ' ')
          else CRATES=""; fi
          [ -d ../crates/itest ] && CRATES="$CRATES ruagent-itest"
          touch "$STAMP"
          echo "quick: ${CRATES:-<workspace>}"
          CRATE="$CRATES" REPORT=quick $C run --rm unit ;;
  matrix) CRATE="$ARG" $C run --rm matrix ;;
  lint)   $C run --rm lint ;;
  doc)    $C run --rm doc ;;
  e2e)    $C run --rm e2e ;;
  cov)    $C run --rm cov && $C run --rm --entrypoint python3 matrix docker/status.py ;;
  all)    rc=0
          $C run --rm lint || rc=1
          $C run --rm unit || rc=1
          $C run --rm doc  || rc=1
          $C run --rm e2e  || rc=1
          exit $rc ;;
  *) echo "unknown target: $TARGET" >&2; exit 2 ;;
esac

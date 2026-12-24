#!/bin/bash
# Copies the newest nextest junit.xml to $1. nextest writes it under the workspace
# target dir (/work/target) even when CARGO_TARGET_DIR points at /cache/target.
J=$(ls -t /cache/target/nextest/ci/junit.xml /work/target/nextest/ci/junit.xml 2>/dev/null | head -1)
if [ -n "$J" ]; then cp "$J" "$1"; else echo "junit.sh: no junit.xml found" >&2; fi

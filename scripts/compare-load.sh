#!/bin/sh
# Use one harness and worker for both binaries. Never compare across PR jobs.
set -eu
base=${1:?pass the base checkout directory}
(cd "$base" && cargo build --release --locked)
make bench BENCH_DIR=target/bench/base ZATO_BENCH_BIN="$base/target/release/zato"
make bench BENCH_DIR=target/bench/candidate
make bench-compare BASELINE=target/bench/base BENCH_DIR=target/bench/candidate

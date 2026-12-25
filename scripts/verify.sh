#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")/.."
: "${PDD:?Set PDD to pdd-kit 0.0.2 bin/pdd-kit.mjs}"
[[ "$(node "$PDD" --version)" == "pdd-kit 0.0.2" ]]
export CARGO_NET_OFFLINE=true
mkdir -p .build/evidence
logs=.build/evidence
check_model() {
    local model=$1 log=$2
    node "$PDD" tool tla tlc "proof/$model.tla" 2>&1 | tee "$log"
    grep -q 'Model checking completed. No error has been found.' "$log"
    grep -q 'distinct states found, 0 states left on queue' "$log"
    grep -q '^Checking .*temporal properties for the complete state space' "$log"
    grep -q '^Finished checking temporal properties' "$log"
}
check_model Sotto "$logs/tlc.log"
check_model Capture "$logs/capture.log"
mutant=$(mktemp -d "${TMPDIR:-/tmp}/sotto-verify.XXXXXXXX")
trap 'trash "$mutant"' EXIT
cp proof/{Sotto,Capture}.tla "$mutant/"
refute_mutant() {
    local guard=$1 fault=$2 log=$3 model=${4:-Sotto}
    awk -v guard="$guard" '$0 == "CONSTANT " guard " = TRUE" {$4="FALSE"; n++}
        {print} END {if (n != 1) exit 1}' "proof/$model.cfg" > "$mutant/$model.cfg"
    if node "$PDD" tool tla tlc "$mutant/$model.tla" > "$log" 2>&1; then
        echo "Unsafe $fault mutation passed" >&2
        exit 1
    fi
    grep '^COUNTEREXAMPLE: invariant Safe is violated' "$log"
    grep -Fq "bad = \"$fault\"" "$log"
}
refute_mutant Reassert paste "$logs/mutation.log"
refute_mutant GuardDispatch dispatch "$logs/mutation-dispatch.log"
refute_mutant GuardHide hide "$logs/mutation-hide.log"
refute_mutant GuardRetry retry "$logs/mutation-retry.log"
refute_mutant GuardImpact impact "$logs/mutation-impact.log"
refute_mutant GuardAdvance advance "$logs/mutation-advance.log"
refute_mutant GuardPublication publication "$logs/mutation-publication.log"
refute_mutant GuardClose close "$logs/mutation-close.log" Capture
refute_mutant GuardFresh fresh "$logs/mutation-fresh.log" Capture
refute_mutant GuardUI age "$logs/mutation-age.log" Capture
cargo verus verify --frozen -p sotto --lib --tests 2>&1 | tee "$logs/core.log"
# PDD walks every Rust file, including ignored copies in local benchmark folders.
cp -R Cargo.toml Cargo.lock src tests macos "$mutant/"
(cd "$mutant" && node "$PDD" tool verus trust --crate .) 2>&1 | tee "$logs/trust.log"
for rule in step held_ns finish rescue_take may_copy claim owns_overlay impact enqueue post read_index wave_start slot next_chunk; do
    grep -Eq "^src/core/mod.rs:[0-9]+ Exec sotto::core::$rule$" "$logs/trust.log"
done
for example in second_impact second_claim stale_hide false_hold stale_batch wave_overwrite canceled_copy stale_copy changed_copy; do
    grep -Eq "^refuted +$example " "$logs/trust.log"
done
grep -q '^trust account: justified' "$logs/trust.log"
shasum -a 256 proof/{Sotto,Capture}.{cfg,tla} scripts/verify.sh Cargo.{toml,lock} src/lib.rs \
    src/core/mod.rs tests/contracts.rs > "$logs/proved.sha256"

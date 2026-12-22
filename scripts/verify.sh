#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")/.."
: "${PDD:?Set PDD to pdd-kit 0.0.2 bin/pdd-kit.mjs}"
[[ "$(node "$PDD" --version)" == "pdd-kit 0.0.2" ]]
export CARGO_NET_OFFLINE=true
mkdir -p .build/evidence
logs=.build/evidence
node "$PDD" tool tla tlc proof/Sotto.tla 2>&1 | tee "$logs/tlc.log"
grep -q 'Model checking completed. No error has been found.' "$logs/tlc.log"
grep -q 'distinct states found, 0 states left on queue' "$logs/tlc.log"
grep -q '^Checking .*temporal properties for the complete state space' "$logs/tlc.log"
grep -q '^Finished checking temporal properties' "$logs/tlc.log"
mutant=$(mktemp -d .build/mutant.XXXXXXXX)
trap 'trash "$mutant"' EXIT
cp proof/Sotto.tla "$mutant/"
refute_mutant() {
    local guard=$1 fault=$2 log=$3
    awk -v guard="$guard" '$0 == "CONSTANT " guard " = TRUE" {$4="FALSE"; n++}
        {print} END {if (n != 1) exit 1}' proof/Sotto.cfg > "$mutant/Sotto.cfg"
    if node "$PDD" tool tla tlc "$mutant/Sotto.tla" > "$log" 2>&1; then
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
cargo verus verify --frozen -p sotto --lib --tests 2>&1 | tee "$logs/core.log"
node "$PDD" tool verus trust --crate . 2>&1 | tee "$logs/trust.log"
for rule in step finish claim owns_overlay impact enqueue post read_index slot next_chunk; do
    grep -Eq "^src/core/mod.rs:[0-9]+ Exec sotto::core::$rule$" "$logs/trust.log"
done
for example in second_impact second_claim stale_hide; do
    grep -Eq "^refuted +$example " "$logs/trust.log"
done
grep -q '^trust account: justified' "$logs/trust.log"
shasum -a 256 proof/Sotto.{cfg,tla} scripts/verify.sh Cargo.{toml,lock} src/lib.rs \
    src/core/mod.rs tests/contracts.rs > "$logs/proved.sha256"

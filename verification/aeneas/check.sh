#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "$0")/../.."
root=$PWD
tools="$root/target/tools/aeneas"
out="$root/target/aeneas"
proofs="$root/verification/aeneas"
if [[ ! -x "$tools/aeneas" ]]; then
    echo '先に verification/aeneas/setup.sh を実行してください。' >&2
    exit 1
fi

(cd verification/lean && lake build --wfail)
mkdir -p "$out/Refinement"
# 検証する Rust 本体と、その関数が呼び出す処理だけを変換する。
"$tools/charon" cargo --preset aeneas --sysroot default \
    --start-from 'crate::next_generation' \
    --start-from 'crate::slot::lookup' \
    --start-from 'crate::slot::release' \
    --dest-file "$out/luxr_gc.llbc" -- -p luxr-gc --lib --locked
"$tools/aeneas" -backend lean -no-progress-bar -warnings-as-errors \
    -dest "$out" "$out/luxr_gc.llbc"

cd "$tools/backends/lean"
lake env lean -DwarningAsError=true -R "$out" -o "$out/LuxrGc.olean" "$out/LuxrGc.lean"
export LEAN_PATH="$out:$root/verification/lean/.lake/build/lib/lean"
for module in Generation Slot; do
    lake env lean -DwarningAsError=true -R "$proofs" \
        -o "$out/Refinement/$module.olean" "$proofs/Refinement/$module.lean"
done
lake env lean -DwarningAsError=true --stdin <<'LEAN'
import Luxr.Audit
import Refinement.Slot
run_cmd Luxr.auditAxioms `Refinement [``propext, ``Quot.sound, ``Classical.choice]
#print axioms Luxr.Refinement.next_generation_refines
#print axioms Luxr.Refinement.lookup_refines
#print axioms Luxr.Refinement.release_refines
LEAN

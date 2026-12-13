import LuxrGc
import Luxr.Proof.Generation

namespace Luxr.Refinement

open Aeneas.Std

/-- Lean と Aeneas で世代番号の 32 ビットを共有する。 -/
def encode (generation : UInt32) : U32 := ⟨generation.toBitVec⟩

/-- Rust から変換した世代更新は、使用停止を含めて単一スロットの仕様と一致する。 -/
theorem next_generation_refines (current : UInt32) :
    luxr_gc.next_generation (encode current) = Result.ok ((nextGeneration current).map encode) := by
  unfold luxr_gc.next_generation
  apply congrArg Result.ok
  have spec := U32.checked_add_bv_spec (encode current) 1#u32
  rw [U32.max_eq] at spec
  cases h : U32.checked_add (encode current) 1#u32 with
  | none =>
    rw [h] at spec
    change maxGeneration.toNat < current.toNat + 1 at spec
    have atMax : current = maxGeneration := by
      apply UInt32.toNat_inj.mp
      exact Nat.le_antisymm (Nat.le_of_lt_succ current.toNat_lt) (Nat.le_of_lt_succ spec)
    rw [atMax, retire_at_max]
    rfl
  | some value =>
    rw [h] at spec
    have belowMax : current ≠ maxGeneration := by
      intro atMax
      subst current
      exact Nat.not_succ_le_self maxGeneration.toNat spec.1
    rw [advance_before_max belowMax]
    exact congrArg some (U32.bv_eq_imp_eq value (encode (current + 1)) spec.2.2)

end Luxr.Refinement

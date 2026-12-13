import Refinement.Generation
import Luxr.Model.Handle

namespace Luxr.Refinement

open Aeneas.Std

/-- モデルに含めない空きリストのリンクは任意の値を受け取る。 -/
def encodeSlot (slot : Slot) (next : luxr_gc.slot.SlotIndex) : luxr_gc.slot.Slot :=
  match slot with
  | .vacant generation => .Vacant (encode generation) next
  | .occupied generation location kind =>
    .Occupied (encode generation) (encode location) ⟨kind.toBitVec⟩
  | .retired => .Retired

private theorem encode_eq {a b : UInt32} : encode a = encode b ↔ a = b := by
  constructor
  · exact fun h => congrArg (fun x : U32 => (⟨x.bv⟩ : UInt32)) h
  · exact congrArg encode

/-- どのスロットでも、Rust とモデルで世代照合の成否と返す位置・種別が一致する。 -/
theorem lookup_refines (slot : Slot) (generation : UInt32) (next : luxr_gc.slot.SlotIndex) :
    luxr_gc.slot.lookup (encodeSlot slot next) (encode generation) =
      Result.ok ((slot.lookup generation).map fun (location, kind) =>
        (encode location, ⟨kind.toBitVec⟩)) := by
  cases slot with
  | vacant | retired => rfl
  | occupied current location kind =>
    simp only [luxr_gc.slot.lookup, encodeSlot, Slot.lookup, encode_eq]
    split <;> rfl

/-- Rust の解放は上限で使用停止し、再利用できるときは指定されたリンクを格納する。 -/
theorem release_refines (generation : UInt32) (next : luxr_gc.slot.SlotIndex) :
    luxr_gc.slot.release (encode generation) next =
      Result.ok (encodeSlot (Slot.release generation) next) := by
  unfold luxr_gc.slot.release Slot.release
  rw [next_generation_refines, bind_ok]
  cases nextGeneration generation <;> rfl

end Luxr.Refinement

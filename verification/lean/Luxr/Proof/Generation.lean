import Luxr.Model.Generation

namespace Luxr

theorem retire_at_max : nextGeneration maxGeneration = none := by
  rfl

theorem advance_before_max {current : UInt32} (h : current ≠ maxGeneration) :
    nextGeneration current = some (current + 1) := by
  exact ite_eq_right h

theorem next_generation_gt {current next : UInt32} (h : nextGeneration current = some next) :
    current < next := by
  by_cases atMax : current = maxGeneration
  · rw [atMax, retire_at_max] at h
    contradiction
  · rw [advance_before_max atMax] at h
    rw [← Option.some.inj h]
    exact UInt32.lt_add_one atMax

/-- 1 回以上の再割り当てに成功した場合、発行した世代は必ず元の世代より大きい。 -/
theorem reissued_generation_gt {initial next : UInt32} (n : Nat)
    (h : generationAfter initial (n + 1) = some next) : initial < next := by
  induction n generalizing next with
  | zero => exact next_generation_gt h
  | succ n ih =>
    obtain ⟨_, previous, step⟩ := Option.bind_eq_some_iff.mp h
    exact UInt32.lt_trans (ih previous) (next_generation_gt step)

end Luxr

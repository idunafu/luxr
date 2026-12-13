import Luxr.Model.Table
import Luxr.Proof.Generation

namespace Luxr.Table

variable {t : Table} {h : Handle} {i location : UInt32} {kind : UInt16}

theorem lookup_iff :
    t.lookup h = some (location, kind) ↔
      t.heap = h.heap ∧ t.slots h.index = .occupied h.generation location kind := by
  cases slot : t.slots h.index <;> simp [lookup, slot, Slot.lookup]

theorem resolve_iff :
    t.resolve h kind = some location ↔ t.lookup h = some (location, kind) := by
  cases found : t.lookup h with
  | none => simp [resolve, found]
  | some data =>
    obtain ⟨p, k⟩ := data
    by_cases matchesKind : k = kind <;> simp [resolve, found, matchesKind]

theorem heap_isolation (foreign : t.heap ≠ h.heap) : t.lookup h = none := by
  simp [lookup, foreign]

theorem type_safety (valid : t.lookup h = some (location, kind))
    {expected : UInt16} (wrong : kind ≠ expected) : t.resolve h expected = none := by
  simp [resolve, valid, wrong]

theorem first_allocation (heap index location : UInt32) (kind : UInt16) :
    ((empty heap).allocate index location kind).2 = some ⟨heap, index, 0⟩ := by
  rfl

theorem alloc_valid (issued : (t.allocate i location kind).2 = some h) :
    (t.allocate i location kind).1.resolve h kind = some location := by
  cases slot : t.slots i <;> simp [allocate, slot] at issued
  subst h
  simp [allocate, slot, write, resolve, lookup, Slot.lookup]

theorem move_preserves_identity (valid : t.resolve h kind = some location) (dest : UInt32) :
    (t.relocate h kind dest).2 = some location ∧
    (t.relocate h kind dest).1.lookup h = some (dest, kind) ∧
    (t.relocate h kind dest).1.resolve h kind = some dest := by
  have sameHeap := (lookup_iff.mp (resolve_iff.mp valid)).1
  rw [relocate, valid]
  simp [write, resolve, lookup, sameHeap, Slot.lookup]

theorem allocation_failure (failed : (t.allocate i location kind).2 = none) :
    (t.allocate i location kind).1 = t := by
  cases slot : t.slots i <;> simp [allocate, slot] at failed ⊢

theorem rejected_handle (invalid : t.resolve h kind = none) (dest : UInt32) :
    t.free h kind = (t, none) ∧ t.relocate h kind dest = (t, none) := by
  simp [free, relocate, invalid]

theorem wrong_type_unchanged (valid : t.lookup h = some (location, kind))
    {expected : UInt16} (wrong : kind ≠ expected) (dest : UInt32) :
    t.free h expected = (t, none) ∧ t.relocate h expected dest = (t, none) :=
  rejected_handle (type_safety valid wrong) dest

theorem step_preserves_heap (t : Table) (op : Operation) : (t.step op).heap = t.heap := by
  cases op <;> simp only [step, allocate, free, relocate] <;> split <;> rfl

theorem other_slot_unchanged {op : Operation} (other : i ≠ op.index) :
    (t.step op).slots i = t.slots i := by
  cases op <;> simp only [Operation.index, step, allocate, free, relocate] at * <;>
    split <;> simp [write, other]

theorem noninterference {op : Operation} (other : h.index ≠ op.index) :
    (t.step op).lookup h = t.lookup h := by
  simp only [lookup, step_preserves_heap, other_slot_unchanged other]

/-- 空きと使用中では現在の世代、永久停止では最大世代の一つ先を用いる。
証明用の自然数なので 32 ビットの上限でも周回しない。 -/
private def rank : Slot → Nat
  | .vacant g | .occupied g _ _ => g.toNat
  | .retired => 2 ^ 32

private theorem release_advances (g : UInt32) : g.toNat < rank (.release g) := by
  unfold Slot.release
  cases next : nextGeneration g with
  | none => exact g.toNat_lt
  | some _ => exact UInt32.lt_iff_toNat_lt.mp (next_generation_gt next)

private theorem step_monotone (t : Table) (op : Operation) (i : UInt32) :
    rank (t.slots i) ≤ rank ((t.step op).slots i) := by
  by_cases same : i = op.index
  · subst i
    cases op with
    | allocate index p k =>
      cases slot : t.slots index <;> simp [Operation.index, step, allocate, slot, write, rank]
    | free handle expected =>
      cases valid : t.resolve handle expected with
      | none => simp [Operation.index, step, free, valid]
      | some old =>
        have occupied := (lookup_iff.mp (resolve_iff.mp valid)).2
        simp only [Operation.index, step, free, valid, write, occupied, ite_true]
        exact Nat.le_of_lt (release_advances _)
    | relocate handle expected p =>
      cases valid : t.resolve handle expected with
      | none => simp [Operation.index, step, relocate, valid]
      | some old =>
        have occupied := (lookup_iff.mp (resolve_iff.mp valid)).2
        simp [Operation.index, step, relocate, valid, write, occupied, rank]
  · simp [other_slot_unchanged same]

private theorem run_monotone (t : Table) (ops : List Operation) (i : UInt32) :
    rank (t.slots i) ≤ rank ((t.run ops).slots i) := by
  induction ops generalizing t with
  | nil => exact Nat.le_refl _
  | cons op ops ih => exact Nat.le_trans (step_monotone t op i) (ih (t.step op))

/-- 使用停止を表す順位に達したスロットには有効な世代番号が残らない。 -/
theorem retired_forever (retired : t.slots i = .retired) (ops : List Operation) :
    (t.run ops).slots i = .retired := by
  have later := run_monotone t ops i
  rw [retired] at later
  cases slot : (t.run ops).slots i with
  | retired => rfl
  | vacant g | occupied g _ _ =>
    rw [slot] at later
    exact False.elim (Nat.not_le.mpr g.toNat_lt later)

theorem max_generation_retires (valid : t.resolve h kind = some location)
    (atMax : h.generation = maxGeneration) (ops : List Operation) :
    ((t.free h kind).1.run ops).slots h.index = .retired := by
  apply retired_forever
  simp [free, valid, write, atMax, Slot.release, retire_at_max]

/-- 解放済みのハンドルは、失敗を含む任意の有限操作列の後でも解決できない。 -/
theorem no_resurrection (valid : t.resolve h kind = some location) (ops : List Operation) :
    ((t.free h kind).1.run ops).lookup h = none := by
  have advanced : h.generation.toNat < rank ((t.free h kind).1.slots h.index) := by
    simp [free, valid, write, release_advances]
  have later := Nat.lt_of_lt_of_le advanced (run_monotone _ ops _)
  cases found : ((t.free h kind).1.run ops).lookup h with
  | none => rfl
  | some data =>
    obtain ⟨p, k⟩ := data
    rw [(lookup_iff.mp found).2] at later
    exact False.elim (Nat.lt_irrefl _ later)

theorem free_invalidates (valid : t.resolve h kind = some location) :
    (t.free h kind).2 = some location ∧ (t.free h kind).1.lookup h = none := by
  exact ⟨by simp [free, valid], no_resurrection valid []⟩

end Luxr.Table

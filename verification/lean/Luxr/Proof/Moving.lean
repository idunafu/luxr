import Luxr.Algorithm.Moving
import Luxr.Proof.Table

namespace Luxr.Heap

variable {p : Heap} {h q : Handle} {kind : UInt16} {src dest : UInt32}

private theorem swap_twice (pos : Position) :
    swapPos src dest kind (swapPos src dest kind pos) = pos := by
  by_cases same : src = dest
  · subst dest
    by_cases here : pos = (src, kind) <;> simp [swapPos, here]
  by_cases old : pos = (src, kind)
  · simp [swapPos, old, Ne.symm same]
  by_cases new : pos = (dest, kind) <;> simp [swapPos, old, new, Ne.symm same]

private theorem swap_kind (pos : Position) :
    (swapPos src dest kind pos).2 = pos.2 := by
  unfold swapPos
  split
  · subst pos
    rfl
  split
  · subst pos
    rfl
  · rfl

/-- 同一添字で世代やヒープの違うハンドルも、移動前後のどちらでも解決できない。 -/
private theorem other_lookup {t : Table} (valid : t.resolve h kind = some src)
    (other : q ≠ h) :
    (t.relocate h kind dest).1.lookup q = t.lookup q := by
  by_cases same : q.index = h.index
  · obtain ⟨heap, slot⟩ := Table.lookup_iff.mp (Table.resolve_iff.mp valid)
    have different : t.heap = q.heap → h.generation ≠ q.generation := by
      intro heap' gen
      apply other
      cases q
      cases h
      simp_all
    simp only [Table.relocate, valid, Table.lookup, Table.write, same, ite_true, slot, Slot.lookup]
    split
    · rename_i heap'
      simp [different heap']
    · rfl
  · exact Table.noninterference (op := .relocate h kind dest) same

private theorem move_to_vacant (valid : p.table.resolve h kind = some src)
    (vacant : p.cells (dest, kind) = none) :
    p.move h kind dest = ⟨(p.table.relocate h kind dest).1, p.cells ∘ swapPos src dest kind⟩ := by
  simp [move, vacant, Table.relocate, valid]

/-- 他のハンドルは移動元も移動先も指さない。表全体の更新をセルと同じ入れ替えで表せる。 -/
private theorem move_lookup (wf : p.WellFormed) (valid : p.table.resolve h kind = some src)
    (vacant : p.cells (dest, kind) = none) (q : Handle) :
    (p.move h kind dest).table.lookup q =
      (p.table.lookup q).map (swapPos src dest kind) := by
  rw [move_to_vacant valid vacant]
  have old := Table.resolve_iff.mp valid
  by_cases same : q = h
  · subst q
    simp only [(Table.move_preserves_identity valid dest).2.1, old, Option.map_some]
    simp [swapPos]
  rw [other_lookup valid same]
  cases found : p.table.lookup q with
  | none => rfl
  | some pos =>
    obtain ⟨_, cell, _⟩ := wf.forward found
    have avoidSrc : pos ≠ (src, kind) := by
      intro eq
      rw [eq] at cell
      obtain ⟨_, original, _⟩ := wf.forward old
      exact same (Prod.mk.inj (Option.some.inj (cell.symm.trans original))).1
    have avoidDest : pos ≠ (dest, kind) := by
      intro eq
      rw [eq, vacant] at cell
      contradiction
    simp [swapPos, avoidSrc, avoidDest]

/-- 論理ヒープが等しいだけでは分からない、実際の移動と移動元の解放。 -/
theorem move_changes_location (wf : p.WellFormed) (valid : p.table.resolve h kind = some src)
    (vacant : p.cells (dest, kind) = none) :
    src ≠ dest ∧ (p.move h kind dest).table.resolve h kind = some dest ∧
    (p.move h kind dest).cells (dest, kind) = p.cells (src, kind) ∧
    (p.move h kind dest).cells (src, kind) = none := by
  obtain ⟨_, cell, _⟩ := wf.forward (Table.resolve_iff.mp valid)
  have changed : src ≠ dest := by
    intro eq
    rw [eq, vacant] at cell
    contradiction
  rw [move_to_vacant valid vacant]
  refine ⟨changed, (Table.move_preserves_identity valid dest).2.2, ?_, ?_⟩ <;>
    simp [swapPos, Ne.symm changed, vacant]

theorem move_preserves_identity (wf : p.WellFormed) (h : Handle) (kind : UInt16)
    (dest : UInt32) :
    (p.move h kind dest).WellFormed ∧ (p.move h kind dest).alpha = p.alpha := by
  by_cases vacant : p.cells (dest, kind) = none
  · cases valid : p.table.resolve h kind with
    | none => simp [move, vacant, Table.relocate, valid, wf]
    | some src =>
      have lookup := move_lookup wf valid vacant
      have cell (pos : Position) :
          (p.move h kind dest).cells pos = p.cells (swapPos src dest kind pos) := by
        rw [move_to_vacant valid vacant]
        rfl
      refine ⟨⟨?_, ?_⟩, ?_⟩
      · intro q pos found
        rw [lookup] at found
        obtain ⟨prev, before, rfl⟩ := Option.map_eq_some_iff.mp found
        rw [cell, swap_twice, swap_kind]
        exact wf.forward before
      · intro pos q b stored
        rw [cell] at stored
        rw [lookup, wf.backward stored, Option.map_some, swap_twice]
      · funext q
        unfold alpha
        rw [lookup]
        cases p.table.lookup q with
        | none => rfl
        | some pos => simp only [Option.map_some, Option.bind_some, cell, swap_twice]
  · simp [move, vacant, wf]

/-- 一部だけの移動、同じ対象の複数回の移動、失敗を含む任意の有限列を扱う。 -/
theorem relocate_preserves_identity (wf : p.WellFormed) (moves : List Move) :
    (p.relocate moves).WellFormed ∧ (p.relocate moves).alpha = p.alpha := by
  induction moves generalizing p with
  | nil => exact ⟨wf, rfl⟩
  | cons m ms ih =>
    obtain ⟨valid, same⟩ := move_preserves_identity wf m.handle m.kind m.dest
    obtain ⟨later, equal⟩ := ih valid
    exact ⟨later, equal.trans same⟩

/-- 使用中の移動先を指定した操作を除けば、表の変化は Phase 1 の操作列で表せる。 -/
theorem relocate_table (p : Heap) (moves : List Move) :
    ∃ ops, (p.relocate moves).table = p.table.run ops := by
  induction moves generalizing p with
  | nil => exact ⟨[], rfl⟩
  | cons m ms ih =>
    obtain ⟨ops, later⟩ := ih (p.move m.handle m.kind m.dest)
    by_cases vacant : p.cells (m.dest, m.kind) = none
    · have step : (p.move m.handle m.kind m.dest).table =
          p.table.step (.relocate m.handle m.kind m.dest) := by
        cases valid : p.table.resolve m.handle m.kind <;>
          simp [move, vacant, Table.step, Table.relocate, valid]
      rw [step] at later
      exact ⟨.relocate m.handle m.kind m.dest :: ops, later⟩
    · exact ⟨ops, later.trans (by simp [move, vacant])⟩

/-- 解放後、任意の表操作の間に本体の移動を挟んでも、古い世代は復活しない。 -/
theorem no_resurrection {t : Table} (valid : t.resolve h kind = some src)
    (before after : List Operation) (freed : p.table = (t.free h kind).1.run before)
    (moves : List Move) :
    ((p.relocate moves).table.run after).lookup h = none := by
  obtain ⟨ops, run⟩ := relocate_table p moves
  rw [run, freed]
  simpa only [Table.run, List.foldl_append] using
    Table.no_resurrection valid (before ++ ops ++ after)

end Luxr.Heap

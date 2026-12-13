import Luxr.Algorithm.Sweep
import Luxr.Proof.Table

namespace Luxr.Heap

variable {p : Heap} {h q : Handle} {pos : Position} {b : Body} {all marked : List Handle}

/-- 同じ添字の古い世代や別ヒープのハンドルは解放の前後とも無効なまま。 -/
private theorem free_other {t : Table} {kind : UInt16} {src : UInt32}
    (valid : t.resolve h kind = some src) (other : q ≠ h) :
    (t.free h kind).1.lookup q = t.lookup q := by
  by_cases same : q.index = h.index
  · obtain ⟨heap, slot⟩ := Table.lookup_iff.mp (Table.resolve_iff.mp valid)
    have different : t.heap = q.heap → h.generation ≠ q.generation := by
      intro heap' gen
      apply other
      cases q
      cases h
      simp_all
    have cleared : (Slot.release h.generation).lookup q.generation = none := by
      unfold Slot.release
      split <;> rfl
    simp only [Table.free, valid, Table.lookup, Table.write, same, ite_true, cleared, slot]
    split
    · rename_i heap'
      simp [Slot.lookup, different heap']
    · rfl
  · exact Table.noninterference (op := .free h kind) same

private theorem release_lookup (p : Heap) (h q : Handle) :
    (p.release h).table.lookup q = if q = h then none else p.table.lookup q := by
  cases found : p.table.lookup h with
  | none =>
    by_cases same : q = h <;> simp [release, found, same]
  | some pos =>
    have valid := Table.resolve_iff.mpr found
    by_cases same : q = h
    · simp [release, found, same, (Table.free_invalidates valid).2]
    · simp [release, found, same, free_other valid same]

private theorem release_cells (wf : p.WellFormed) (h : Handle) :
    (p.release h).cells pos = some (q, b) ↔ p.cells pos = some (q, b) ∧ q ≠ h := by
  cases found : p.table.lookup h with
  | none =>
    simp only [release, found, iff_self_and]
    intro cell same
    subst q
    rw [wf.backward cell] at found
    contradiction
  | some src =>
    by_cases same : pos = src
    · subst pos
      obtain ⟨_, cell, _⟩ := wf.forward found
      simp [release, found, cell]
      exact fun eq _ => eq.symm
    · simp only [release, found, ite_eq_right same, iff_self_and]
      intro cell eq
      subst q
      exact same (Option.some.inj ((wf.backward cell).symm.trans found))

private theorem release_wellFormed (wf : p.WellFormed) (h : Handle) :
    (p.release h).WellFormed := by
  constructor
  · intro q pos lookup
    rw [release_lookup] at lookup
    split at lookup
    · contradiction
    · obtain ⟨b, cell, kind⟩ := wf.forward lookup
      exact ⟨b, (release_cells wf h).mpr ⟨cell, by assumption⟩, kind⟩
  · intro pos q b cell
    obtain ⟨old, other⟩ := (release_cells wf h).mp cell
    rw [release_lookup, ite_eq_right other, wf.backward old]

private theorem releases_lookup (p : Heap) (dead : List Handle) (q : Handle) :
    (dead.foldl release p).table.lookup q = if q ∈ dead then none else p.table.lookup q := by
  induction dead generalizing p with
  | nil => simp
  | cons h dead ih =>
    by_cases listed : q ∈ dead <;> simp [ih, release_lookup, listed]

private theorem releases (wf : p.WellFormed) (dead : List Handle) :
    (dead.foldl release p).WellFormed ∧
    ∀ {pos q b}, (dead.foldl release p).cells pos = some (q, b) ↔
      p.cells pos = some (q, b) ∧ q ∉ dead := by
  induction dead generalizing p with
  | nil => exact ⟨wf, by simp⟩
  | cons h dead ih =>
    obtain ⟨valid, cells⟩ := ih (release_wellFormed wf h)
    exact ⟨valid, by simp [cells, release_cells wf, and_assoc]⟩

theorem sweep_wellFormed (wf : p.WellFormed) (all marked : List Handle) :
    (p.sweep all marked).WellFormed :=
  (releases wf _).1

theorem sweep_lookup (p : Heap) (all marked : List Handle) (h : Handle) :
    (p.sweep all marked).table.lookup h =
      if h ∈ all ∧ h ∉ marked then none else p.table.lookup h := by
  simp [sweep, releases_lookup]

theorem sweep_invalidates (listed : h ∈ all) (unmarked : h ∉ marked) :
    (p.sweep all marked).table.lookup h = none := by
  rw [sweep_lookup, ite_eq_left ⟨listed, unmarked⟩]

theorem sweep_cells (wf : p.WellFormed) (all marked : List Handle) :
    (p.sweep all marked).cells pos = some (h, b) ↔
      p.cells pos = some (h, b) ∧ (h ∈ all → h ∈ marked) := by
  simp [sweep, (releases wf _).2]

/-- 表の失効に加えて、解放前の位置から本体も逆引きも消える。 -/
theorem sweep_frees (wf : p.WellFormed) (cell : p.cells pos = some (h, b))
    (listed : h ∈ all) (unmarked : h ∉ marked) :
    (p.sweep all marked).cells pos = none := by
  cases stored : (p.sweep all marked).cells pos with
  | none => rfl
  | some entry =>
    obtain ⟨q, body⟩ := entry
    obtain ⟨old, kept⟩ := (sweep_cells wf all marked).mp stored
    rw [cell] at old
    obtain ⟨rfl, rfl⟩ := Prod.mk.inj (Option.some.inj old)
    exact False.elim (unmarked (kept listed))

/-- 使用中のハンドルがすべて走査列に含まれれば、マークされた写像だけが残る。
列の重複や無効なハンドルの混在は許す。 -/
theorem sweep_alpha (wf : p.WellFormed) (complete : ∀ {h b}, p.alpha h = some b → h ∈ all)
    (marked : List Handle) : (p.sweep all marked).alpha = p.alpha.restrict marked := by
  funext h
  cases found : p.table.lookup h with
  | none => simp [alpha, LogicalHeap.restrict, sweep_lookup, found]
  | some pos =>
    obtain ⟨b, cell, _⟩ := wf.forward found
    by_cases live : h ∈ marked
    · have stored := (sweep_cells wf all marked).mpr ⟨cell, fun _ => live⟩
      simp [alpha, LogicalHeap.restrict, sweep_lookup, found, live, stored, cell]
    · have listed := complete (h := h) (b := b) (by simp [alpha, found, cell])
      simp [alpha, LogicalHeap.restrict, sweep_invalidates listed live, live]

private theorem releases_table (p : Heap) (dead : List Handle) :
    ∃ ops, (dead.foldl release p).table = p.table.run ops := by
  induction dead generalizing p with
  | nil => exact ⟨[], rfl⟩
  | cons h dead ih =>
    obtain ⟨ops, run⟩ := ih (p.release h)
    cases found : p.table.lookup h with
    | none => exact ⟨ops, run.trans (by simp [release, found])⟩
    | some pos =>
      exact ⟨.free h pos.2 :: ops, run.trans (by simp [release, found, Table.run, Table.step])⟩

/-- 以前の解放履歴にスイープを組み込めるよう、表の変化を Phase 1 の操作列で表す。 -/
theorem sweep_table (p : Heap) (all marked : List Handle) :
    ∃ ops, (p.sweep all marked).table = p.table.run ops :=
  releases_table p _

private theorem releases_no_resurrection {dead : List Handle} (valid : p.table.lookup h = some pos)
    (listed : h ∈ dead) (after : List Operation) :
    ((dead.foldl release p).table.run after).lookup h = none := by
  induction dead generalizing p with
  | nil => contradiction
  | cons q dead ih =>
    by_cases same : h = q
    · subst q
      obtain ⟨ops, run⟩ := releases_table (p.release h) dead
      rw [List.foldl_cons, run]
      simp only [release, valid]
      simpa only [Table.run, List.foldl_append] using
        Table.no_resurrection (Table.resolve_iff.mpr valid) (ops ++ after)
    · have stillValid : (p.release q).table.lookup h = some pos := by
        rw [release_lookup, ite_eq_right same, valid]
      exact ih stillValid (by simpa [same] using listed)

/-- 今回のスイープで解放したハンドルは、任意の有限操作列の後も解決できない。 -/
theorem sweep_no_resurrection (valid : p.table.lookup h = some pos)
    (listed : h ∈ all) (unmarked : h ∉ marked) (after : List Operation) :
    ((p.sweep all marked).table.run after).lookup h = none :=
  releases_no_resurrection valid (by simp [listed, unmarked]) after

end Luxr.Heap

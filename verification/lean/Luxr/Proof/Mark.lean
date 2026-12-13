import Luxr.Algorithm.Mark
import Luxr.Model.Reachability

namespace Luxr

variable {H : LogicalHeap} {all roots : List Handle} {h : Handle}

theorem Reachable.valid (r : Reachable H roots h) (valid : ValidGraph H roots) :
    ∃ b, H h = some b := by
  cases r with
  | root member => exact valid.root member
  | step _ found member => exact valid.edge found member

namespace Mark

private theorem discover_scanned (s : State) (xs : List Handle) :
    (discover s xs).scanned = s.scanned := by
  induction xs generalizing s with
  | nil => rfl
  | cons x xs ih =>
    rw [discover]
    split <;> exact ih _

/-- 参照列に重複があっても、新たに発見した対象だけを 1 回ずつ追加する。 -/
private theorem discover_spec (s : State) (xs : List Handle) (unique : s.marked.Nodup) :
    (discover s xs).marked.Nodup ∧
    ∀ {q}, q ∈ (discover s xs).marked ↔ q ∈ s.marked ∨ q ∈ xs := by
  induction xs generalizing s with
  | nil => simp [discover, unique]
  | cons x xs ih =>
    rw [discover]
    split
    · rename_i old
      obtain ⟨nodup, mem⟩ := ih s unique
      refine ⟨nodup, ?_⟩
      intro q
      have marked : x ∈ s.marked := List.mem_append.mpr old
      by_cases eq : q = x <;> simp [mem, eq, marked]
    · rename_i fresh
      have new : x ∉ s.marked := fun mem => fresh (List.mem_append.mp mem)
      obtain ⟨nodup, mem⟩ := ih { s with pending := x :: s.pending }
        (List.nodup_cons.mpr ⟨new, unique⟩)
      refine ⟨nodup, ?_⟩
      intro q
      rw [mem]
      change q ∈ x :: s.marked ∨ q ∈ xs ↔ _
      simp only [List.mem_cons, or_assoc, or_left_comm]

/-- 走査済みの本体から出る辺はすべてマーク済みの対象を指す。
走査待ちと走査済みを合わせても重複はない。 -/
private structure Invariant (H : LogicalHeap) (roots : List Handle) (s : State) : Prop where
  unique : s.marked.Nodup
  sound : ∀ {q}, q ∈ s.marked → Reachable H roots q
  seeded : roots ⊆ s.marked
  closed : ∀ {q}, q ∈ s.scanned → refs H q ⊆ s.marked

private theorem initial (H : LogicalHeap) (roots : List Handle) :
    Invariant H roots (discover ⟨[], []⟩ roots) := by
  obtain ⟨nodup, mem⟩ := discover_spec ⟨[], []⟩ roots (by simp [State.marked])
  refine ⟨nodup, ?_, ?_, ?_⟩
  · intro q marked
    exact .root (by simpa [State.marked] using mem.mp marked)
  · exact fun _ member => mem.mpr (.inr member)
  · simp [discover_scanned]

private theorem advance {scanned pending : List Handle}
    (inv : Invariant H roots ⟨scanned, h :: pending⟩) :
    Invariant H roots (discover ⟨h :: scanned, pending⟩ (refs H h)) := by
  have moved : (pending ++ h :: scanned).Perm ((h :: pending) ++ scanned) :=
    List.perm_middle
  obtain ⟨nodup, mem⟩ := discover_spec ⟨h :: scanned, pending⟩ (refs H h)
    (moved.nodup_iff.mpr inv.unique)
  have keep : (h :: pending) ++ scanned ⊆ (discover ⟨h :: scanned, pending⟩ (refs H h)).marked :=
    fun _ old => mem.mpr (.inl (moved.mem_iff.mpr old))
  refine ⟨nodup, ?_, inv.seeded.trans keep, ?_⟩
  · intro q marked
    rcases mem.mp marked with old | child
    · exact inv.sound (moved.mem_iff.mp old)
    · have live : Reachable H roots h := inv.sound List.mem_cons_self
      cases found : H h with
      | none => simp [refs, found] at child
      | some b => exact .step live found (by simpa [refs, found] using child)
  · rw [discover_scanned]
    intro q visited
    rcases List.mem_cons.mp visited with rfl | old
    · exact fun _ child => mem.mpr (.inr child)
    · exact (inv.closed old).trans keep

/-- 作業が残っている間は、1 ステップごとに走査済みの件数が 1 増える。 -/
private theorem run_spec (fuel : Nat) {s : State} (inv : Invariant H roots s) :
    Invariant H roots (run H fuel s) ∧
    ((run H fuel s).pending = [] ∨ (run H fuel s).scanned.length = s.scanned.length + fuel) := by
  induction fuel generalizing s with
  | zero => exact ⟨inv, .inr rfl⟩
  | succ fuel ih =>
    obtain ⟨scanned, _ | ⟨h, pending⟩⟩ := s
    · exact ⟨inv, .inl rfl⟩
    rw [run]
    obtain ⟨later, empty | count⟩ := ih (advance inv)
    · exact ⟨later, .inl empty⟩
    refine ⟨later, .inr ?_⟩
    rw [count, discover_scanned]
    exact Nat.add_right_comm scanned.length 1 fuel

private theorem trace_spec (H : LogicalHeap) (all roots : List Handle) :
    Invariant H roots (trace H all roots) ∧
    ((trace H all roots).pending = [] ∨ (trace H all roots).scanned.length = all.length) := by
  simpa [trace, discover_scanned] using run_spec all.length (initial H roots)

/-- 標準の `List.Nodup.length_le_of_subset` は選択公理に依存するので、
各要素を含む位置で一覧を分割して長さを比較する。 -/
private theorem length_bound {xs : List Handle} (unique : xs.Nodup) (cover : xs ⊆ all) :
    xs.length ≤ all.length := by
  induction xs generalizing all with
  | nil => exact Nat.zero_le _
  | cons x xs ih =>
    obtain ⟨left, right, rfl⟩ := List.append_of_mem (cover List.mem_cons_self)
    obtain ⟨fresh, nodup⟩ := List.nodup_cons.mp unique
    have rest : xs ⊆ left ++ right := by
      intro q member
      have found := List.perm_middle.mem_iff.mp (cover (List.mem_cons_of_mem x member))
      exact (List.mem_cons.mp found).resolve_left fun eq => fresh (eq ▸ member)
    simpa only [List.length_append, List.length_cons, Nat.succ_eq_add_one, Nat.add_assoc]
      using Nat.succ_le_succ (ih nodup rest)

end Mark

/-- 走査済みと走査待ちのいずれにも同じハンドルは 2 回現れない。 -/
theorem mark_nodup (H : LogicalHeap) (all roots : List Handle) :
    (mark H all roots).Nodup :=
  (Mark.trace_spec H all roots).1.unique

theorem mark_sound (marked : h ∈ mark H all roots) : Reachable H roots h :=
  (Mark.trace_spec H all roots).1.sound marked

/-- 有効なハンドルを網羅すれば、一覧の長さを上限として作業リストが空になる。
一覧やルートの重複も、本体間の循環も許す。 -/
theorem mark_terminates (valid : ValidGraph H roots)
    (cover : ∀ {h b}, H h = some b → h ∈ all) :
    (Mark.trace H all roots).pending = [] := by
  rcases (Mark.trace_spec H all roots).2 with empty | count
  · exact empty
  have subset : mark H all roots ⊆ all := by
    intro q marked
    obtain ⟨_, found⟩ := (mark_sound marked).valid valid
    exact cover found
  have bound := Mark.length_bound (mark_nodup H all roots) subset
  rw [mark, Mark.State.marked, List.length_append, count] at bound
  apply List.length_eq_zero_iff.mp
  apply Nat.le_zero.mp
  exact (Nat.add_le_add_iff_right (n := all.length)).mp (by simpa only [Nat.zero_add] using bound)

theorem mark_complete (valid : ValidGraph H roots)
    (cover : ∀ {h b}, H h = some b → h ∈ all) (live : Reachable H roots h) :
    h ∈ mark H all roots := by
  have inv := (Mark.trace_spec H all roots).1
  induction live with
  | root member => exact inv.seeded member
  | step _ found child ih =>
    rw [mark, Mark.State.marked, mark_terminates valid cover, List.nil_append] at ih
    exact inv.closed ih (by simpa [Mark.refs, found] using child)

theorem mem_mark_iff (valid : ValidGraph H roots)
    (cover : ∀ {h b}, H h = some b → h ∈ all) :
    h ∈ mark H all roots ↔ Reachable H roots h :=
  ⟨mark_sound, mark_complete valid cover⟩

end Luxr

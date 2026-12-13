import Luxr.Algorithm.Collection
import Luxr.Proof.Mark
import Luxr.Proof.Sweep

namespace Luxr.Heap

variable {p : Heap} {all roots : List Handle} {h : Handle} {b : Body}

/-- 回収前と同じ本体が残ることと、回収前にその本体に到達できることの同値。 -/
theorem markSweep_exact (wf : p.WellFormed) (valid : ValidGraph p.alpha roots)
    (cover : ∀ {q c}, p.alpha q = some c → q ∈ all) :
    (p.markSweep all roots).alpha h = some b ↔
      Reachable p.alpha roots h ∧ p.alpha h = some b := by
  unfold markSweep
  rw [sweep_alpha wf cover]
  unfold LogicalHeap.restrict
  split
  · rename_i marked
    exact ⟨fun same => ⟨mark_sound marked, same⟩, And.right⟩
  · rename_i missed
    exact ⟨fun eq => by contradiction,
      fun both => False.elim (missed (mark_complete valid cover both.1))⟩

/-- 回収の結果を次の回収や移動にそのまま使える。 -/
theorem markSweep_valid (wf : p.WellFormed) (valid : ValidGraph p.alpha roots)
    (cover : ∀ {q c}, p.alpha q = some c → q ∈ all) :
    (p.markSweep all roots).WellFormed ∧ ValidGraph (p.markSweep all roots).alpha roots := by
  refine ⟨sweep_wellFormed wf all _, ⟨?_, ?_⟩⟩
  · intro q root
    obtain ⟨c, found⟩ := valid.root root
    exact ⟨c, (markSweep_exact wf valid cover).mpr ⟨.root root, found⟩⟩
  · intro q c r found edge
    obtain ⟨path, before⟩ := (markSweep_exact wf valid cover).mp found
    obtain ⟨d, child⟩ := valid.edge before edge
    exact ⟨d, (markSweep_exact wf valid cover).mpr ⟨.step path before edge, child⟩⟩

/-- 到達不能な本体へのハンドルは解決できなくなる。 -/
theorem markSweep_invalidates (cover : ∀ {q c}, p.alpha q = some c → q ∈ all)
    (existsBefore : p.alpha h = some b) (dead : ¬Reachable p.alpha roots h) :
    (p.markSweep all roots).table.lookup h = none :=
  sweep_invalidates (cover existsBefore) (fun marked => dead (mark_sound marked))

/-- 到達不能な本体のセルは空になり、その後の表操作でも旧ハンドルは失効したまま。 -/
theorem markSweep_frees {pos : Position} (wf : p.WellFormed)
    (cover : ∀ {q c}, p.alpha q = some c → q ∈ all)
    (cell : p.cells pos = some (h, b)) (dead : ¬Reachable p.alpha roots h)
    (after : List Operation) :
    (p.markSweep all roots).cells pos = none ∧
    ((p.markSweep all roots).table.run after).lookup h = none := by
  have listed := cover (q := h) (c := b) (by simp [alpha, wf.backward cell, cell])
  have unmarked : h ∉ mark p.alpha all roots := fun marked => dead (mark_sound marked)
  exact ⟨sweep_frees wf cell listed unmarked,
    sweep_no_resurrection (wf.backward cell) listed unmarked after⟩

end Luxr.Heap

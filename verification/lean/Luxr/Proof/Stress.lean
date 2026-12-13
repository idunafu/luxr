import Luxr.Algorithm.Stress
import Luxr.Proof.Collection
import Luxr.Proof.Moving

namespace Luxr.Heap

variable {p : Heap} {all roots : List Handle} {h : Handle} {b : Body}

/-- スイープ後も表とセルが対応するので、任意の移動列を追加しても論理ヒープは変わらない。 -/
theorem stress_eq_markSweep (wf : p.WellFormed) (all roots : List Handle) (moves : List Move) :
    (p.stress all roots moves).alpha = (p.markSweep all roots).alpha :=
  (relocate_preserves_identity (sweep_wellFormed wf all (mark p.alpha all roots)) moves).2

/-- 回収前に到達可能だった本体だけが、識別子・型・データ・参照列を保って残る。 -/
theorem stress_exact (wf : p.WellFormed) (valid : ValidGraph p.alpha roots)
    (cover : ∀ {q c}, p.alpha q = some c → q ∈ all) (moves : List Move) :
    (p.stress all roots moves).alpha h = some b ↔
      Reachable p.alpha roots h ∧ p.alpha h = some b := by
  rw [stress_eq_markSweep wf]
  exact markSweep_exact wf valid cover

/-- 移動後も全ルートと残った本体の参照先は有効で、次の回収を開始できる。 -/
theorem stress_valid (wf : p.WellFormed) (valid : ValidGraph p.alpha roots)
    (cover : ∀ {q c}, p.alpha q = some c → q ∈ all) (moves : List Move) :
    (p.stress all roots moves).WellFormed ∧ ValidGraph (p.stress all roots moves).alpha roots := by
  obtain ⟨swept, graph⟩ := markSweep_valid wf valid cover
  obtain ⟨moved, same⟩ := relocate_preserves_identity swept moves
  exact ⟨moved, same.symm ▸ graph⟩

/-- 解放したセルが移動先に使われても、旧ハンドルは後続の表操作で復活しない。 -/
theorem stress_no_resurrection {pos : Position} (wf : p.WellFormed)
    (cover : ∀ {q c}, p.alpha q = some c → q ∈ all)
    (cell : p.cells pos = some (h, b)) (dead : ¬Reachable p.alpha roots h)
    (moves : List Move) (after : List Operation) :
    ((p.stress all roots moves).table.run after).lookup h = none := by
  obtain ⟨ops, run⟩ := relocate_table (p.markSweep all roots) moves
  rw [stress, run]
  simpa only [Table.run, List.foldl_append] using
    (markSweep_frees wf cover cell dead (ops ++ after)).2

/-- 割り当てを挟まなければ、最初の一覧で毎回の生存ハンドルを網羅できる。
各回でルートと移動列を変えても、通常回収を繰り返した結果と論理ヒープが一致する。 -/
theorem stress_rounds_eq_markSweep {q : Heap} (wf : p.WellFormed) (wf' : q.WellFormed)
    (same : p.alpha = q.alpha) (cover : ∀ {h b}, p.alpha h = some b → h ∈ all)
    (rounds : List (List Handle × List Move)) :
    (rounds.foldl (fun s r => s.stress all r.1 r.2) p).alpha =
      (rounds.foldl (fun s r => s.markSweep all r.1) q).alpha := by
  induction rounds generalizing p q with
  | nil => exact same
  | cons r rounds ih =>
    obtain ⟨roots, moves⟩ := r
    have swept := sweep_wellFormed wf all (mark p.alpha all roots)
    obtain ⟨moved, equal⟩ := relocate_preserves_identity swept moves
    have cover' : ∀ {h b}, q.alpha h = some b → h ∈ all := same ▸ cover
    apply ih moved (sweep_wellFormed wf' all (mark q.alpha all roots))
    · rw [equal, sweep_alpha wf cover, sweep_alpha wf' cover', same]
    · intro h b found
      rw [equal, sweep_alpha wf cover, LogicalHeap.restrict] at found
      split at found
      · exact cover found
      · contradiction

end Luxr.Heap

import Luxr.Model.Heap

namespace Luxr

/-- ルートから強参照を有限回辿れること。走査の順序やヒープの列挙には依存しない。 -/
inductive Reachable (H : LogicalHeap) (roots : List Handle) : Handle → Prop where
  | root {h : Handle} : h ∈ roots → Reachable H roots h
  | step {h q : Handle} {b : Body} :
      Reachable H roots h → H h = some b → q ∈ b.refs → Reachable H roots q

/-- 回収の開始時と完了時には、全ルートと残存する全本体の参照先を解決できる。 -/
structure ValidGraph (H : LogicalHeap) (roots : List Handle) : Prop where
  root : ∀ {h}, h ∈ roots → ∃ b, H h = some b
  edge : ∀ {h b q}, H h = some b → q ∈ b.refs → ∃ c, H q = some c

end Luxr

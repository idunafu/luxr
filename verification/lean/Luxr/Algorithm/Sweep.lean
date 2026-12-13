import Luxr.Model.Heap

namespace Luxr

/-- 論理ヒープのうちマークされたハンドルの写像だけを残す。 -/
def LogicalHeap.restrict (heap : LogicalHeap) (marked : List Handle) : LogicalHeap :=
  fun h => if h ∈ marked then heap h else none

namespace Heap

/-- 表から型と位置を引き、世代を更新すると同時に本体と逆引きを取り除く。
すでに無効なハンドルでは何も変更しない。 -/
def release (p : Heap) (h : Handle) : Heap :=
  match p.table.lookup h with
  | none => p
  | some pos =>
    ⟨(p.table.free h pos.2).1, fun q => if q = pos then none else p.cells q⟩

/-- 使用中のハンドルの有限列を走査し、マークされなかったものを順に解放する。 -/
def sweep (p : Heap) (all marked : List Handle) : Heap :=
  (all.filter (· ∉ marked)).foldl release p

end Heap
end Luxr

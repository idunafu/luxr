import Luxr.Model.Heap

namespace Luxr

structure Move where
  handle : Handle
  kind : UInt16
  dest : UInt32

namespace Heap

/-- 同じ型の 2 セルだけを入れ替える。 -/
def swapPos (src dest : UInt32) (kind : UInt16) (pos : Position) : Position :=
  if pos = (src, kind) then (dest, kind)
  else if pos = (dest, kind) then (src, kind)
  else pos

/-- 空きセルを指定して 1 件移動する。移動先が使用中の場合と表の照合に失敗した場合は
登録もセルも変えない。 -/
def move (p : Heap) (h : Handle) (kind : UInt16) (dest : UInt32) : Heap :=
  if p.cells (dest, kind) = none then
    match p.table.relocate h kind dest with
    | (table, some src) => ⟨table, p.cells ∘ swapPos src dest kind⟩
    | (_, none) => p
  else p

/-- 各移動の直前に空きを調べるので、先の移動で空いたセルも再利用できる。 -/
def relocate (p : Heap) (moves : List Move) : Heap :=
  moves.foldl (fun q m => q.move m.handle m.kind m.dest) p

end Heap
end Luxr

import Luxr.Model.Heap

namespace Luxr
namespace Mark

structure State where
  scanned : List Handle
  pending : List Handle

/-- 作業リスト上の対象も発見した時点でマーク済みとする。 -/
def State.marked (s : State) : List Handle := s.pending ++ s.scanned

/-- ルートの列挙と本体の参照列の走査に同じ処理を使う。 -/
def discover (s : State) : List Handle → State
  | [] => s
  | h :: rest =>
    if h ∈ s.pending ∨ h ∈ s.scanned then discover s rest
    else discover { s with pending := h :: s.pending } rest

def refs (H : LogicalHeap) (h : Handle) : List Handle :=
  match H h with
  | some b => b.refs
  | none => []

/-- 1 回の走査で先頭を処理済みに移してから参照先を追加する。自己参照でも再投入しない。
上限に達したときも残りの作業リストを返し、空であることを別に証明する。 -/
def run (H : LogicalHeap) : Nat → State → State
  | 0, s => s
  | _ + 1, ⟨scanned, []⟩ => ⟨scanned, []⟩
  | fuel + 1, ⟨scanned, h :: pending⟩ =>
    run H fuel (discover ⟨h :: scanned, pending⟩ (refs H h))

def trace (H : LogicalHeap) (all roots : List Handle) : State :=
  run H all.length (discover ⟨[], []⟩ roots)

end Mark

/-- 有効なハンドルをすべて含む一覧の長さを走査回数の上限とする。 -/
def mark (H : LogicalHeap) (all roots : List Handle) : List Handle :=
  (Mark.trace H all roots).marked

end Luxr

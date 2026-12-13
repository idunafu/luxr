import Luxr.Model.Table

namespace Luxr

/-- 割り当て時に一意に付ける証明用の識別子。 -/
abbrev ObjectId := Nat

structure Body where
  id : ObjectId
  kind : UInt16
  data : List UInt8
  refs : List Handle
  deriving DecidableEq, Repr

/-- `Table.lookup` の返す (型別アリーナ内の位置, 型番号)。 -/
abbrev Position := UInt32 × UInt16

structure Heap where
  table : Table
  cells : Position → Option (Handle × Body)

abbrev LogicalHeap := Handle → Option Body

namespace Heap

/-- 格納位置と逆引きを隠す。参照列の順序や重複はそのまま残す。 -/
def alpha (p : Heap) : LogicalHeap := fun h =>
  (p.table.lookup h).bind fun pos => (p.cells pos).map Prod.snd

/-- 表に登録された本体は一つのセルを占め、使用中の各セルからも同じ登録を引ける。
スイープの途中でも使えるよう、参照先やルートの有効性は別に扱う。 -/
structure WellFormed (p : Heap) : Prop where
  forward : ∀ {h pos}, p.table.lookup h = some pos →
    ∃ b, p.cells pos = some (h, b) ∧ b.kind = pos.2
  backward : ∀ {pos h b}, p.cells pos = some (h, b) → p.table.lookup h = some pos

end Heap
end Luxr

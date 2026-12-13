import Luxr.Model.Handle

namespace Luxr

/-- まだ使っていないインデックスは世代 0 の空きとみなす。
ヒープ ID の一意な発行と、格納位置の重複防止は呼び出し側が担う。
Rust の空きリストやその終端の予約を抽象化し、全 UInt32 の添字で検証する。 -/
structure Table where
  heap : UInt32
  slots : UInt32 → Slot

/-- 表を書き換え得る操作。読み取り専用の照会は表を変えないので含めない。 -/
inductive Operation where
  | allocate (index location : UInt32) (kind : UInt16)
  | free (handle : Handle) (expected : UInt16)
  | relocate (handle : Handle) (expected : UInt16) (location : UInt32)

def Operation.index : Operation → UInt32
  | .allocate i _ _ => i
  | .free h _ | .relocate h _ _ => h.index

namespace Table

def empty (heap : UInt32) : Table := ⟨heap, fun _ => .vacant 0⟩

def write (t : Table) (i : UInt32) (s : Slot) : Table :=
  { t with slots := fun j => if j = i then s else t.slots j }

def lookup (t : Table) (h : Handle) : Option (UInt32 × UInt16) :=
  if t.heap = h.heap then (t.slots h.index).lookup h.generation else none

/-- Rust 側で型ごとに一意に割り当てたキーを照合する。 -/
def resolve (t : Table) (h : Handle) (expected : UInt16) : Option UInt32 := do
  let (location, kind) ← t.lookup h
  if kind = expected then some location else none

/-- 空きスロットの選択を引数にすることで、任意の再利用順を扱う。 -/
def allocate (t : Table) (index location : UInt32) (kind : UInt16) : Table × Option Handle :=
  match t.slots index with
  | .vacant g => (t.write index (.occupied g location kind), some ⟨t.heap, index, g⟩)
  | _ => (t, none)

/-- 解放・移動は型の照合後にだけ表を書き換え、元の位置を返す。
Rust の各エラーはこのモデルでは none にまとめる。 -/
def free (t : Table) (h : Handle) (expected : UInt16) : Table × Option UInt32 :=
  match t.resolve h expected with
  | some old => (t.write h.index (.release h.generation), some old)
  | none => (t, none)

def relocate (t : Table) (h : Handle) (expected : UInt16) (location : UInt32) :
    Table × Option UInt32 :=
  match t.resolve h expected with
  | some old => (t.write h.index (.occupied h.generation location expected), some old)
  | none => (t, none)

def step (t : Table) : Operation → Table
  | .allocate i p k => (t.allocate i p k).1
  | .free h k => (t.free h k).1
  | .relocate h k p => (t.relocate h k p).1

def run (t : Table) (operations : List Operation) : Table :=
  operations.foldl step t

end Table
end Luxr

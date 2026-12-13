import Luxr.Model.Generation

namespace Luxr

structure Handle where
  heap : UInt32
  index : UInt32
  generation : UInt32
  deriving DecidableEq, Repr

inductive Slot where
  | vacant (generation : UInt32)
  | occupied (generation location : UInt32) (kind : UInt16)
  | retired
  deriving DecidableEq, Repr

def Slot.lookup (slot : Slot) (generation : UInt32) : Option (UInt32 × UInt16) :=
  match slot with
  | .occupied current location kind =>
    if current = generation then some (location, kind) else none
  | _ => none

def Slot.release (generation : UInt32) : Slot :=
  match nextGeneration generation with
  | some next => .vacant next
  | none => .retired

end Luxr

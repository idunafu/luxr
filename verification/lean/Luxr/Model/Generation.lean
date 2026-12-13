namespace Luxr

def maxGeneration : UInt32 := 0xffff_ffff

/-- 解放したスロットを次に割り当てるときの世代。上限では永久に使用停止にする。 -/
def nextGeneration (current : UInt32) : Option UInt32 :=
  if current = maxGeneration then none else some (current + 1)

/-- 同じスロットの解放と再割り当てを繰り返す。使用停止後は世代を発行しない。 -/
def generationAfter (initial : UInt32) : Nat → Option UInt32
  | 0 => some initial
  | n + 1 => (generationAfter initial n).bind nextGeneration

end Luxr

import Luxr.Algorithm.Mark
import Luxr.Algorithm.Sweep

namespace Luxr.Heap

/-- all は物理ヒープの使用中スロットを網羅する有限の列。 -/
def markSweep (p : Heap) (all roots : List Handle) : Heap :=
  p.sweep all (mark p.alpha all roots)

end Luxr.Heap

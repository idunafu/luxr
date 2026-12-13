import Luxr.Algorithm.Collection
import Luxr.Algorithm.Moving

namespace Luxr.Heap

/-- 完全回収で空いたセルも移動先に使える。移動列は呼び出し側が指定する。 -/
def stress (p : Heap) (all roots : List Handle) (moves : List Move) : Heap :=
  (p.markSweep all roots).relocate moves

end Luxr.Heap

import Lean.Elab.Command
import Lean.Util.CollectAxioms

open Lean

namespace Luxr

/-- 指定したモジュール群の定理を、非公開の補題や自動生成された定理も含めて監査する。
新しく宣言された公理も、参照される前に検出する。 -/
def auditAxioms (prefixName : Name) (allowed : List Name) : Elab.Command.CommandElabM Unit := do
  let env ← getEnv
  let mut count : Nat := 0
  for mod in env.header.moduleNames, data in env.header.moduleData do
    unless prefixName.isPrefixOf mod do continue
    for decl in data.constants do
      unless decl.isTheorem || decl.isAxiom do continue
      let unexpected := (← collectAxioms decl.name).filter fun ax => !allowed.contains ax
      unless unexpected.isEmpty do
        throwError m!"{mod} の {decl.name} が許可されていない公理 {unexpected} に依存しています"
      count := count + 1
  if count == 0 then
    throwError m!"{prefixName} の監査対象がありません"
  logInfo m!"{prefixName} の公理監査に成功しました（補題・自動生成を含む {count} 件）"

end Luxr

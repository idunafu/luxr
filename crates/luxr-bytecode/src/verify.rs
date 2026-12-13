use crate::{Capture, ConstId, Pc, Proto, ProtoId, Reg, UpvalueId, Vararg};
use std::fmt;
use std::sync::Arc;

mod flow;
mod operands;

/// 検証済みの関数木。複製してもコードは共有し、変更可能な参照を渡さない。
///
/// ```compile_fail
/// use luxr_bytecode::VerifiedChunk;
/// fn change_code(chunk: &mut VerifiedChunk) {
///     chunk.root().code.clear();
/// }
/// ```
#[derive(Clone, Debug)]
pub struct VerifiedChunk(Arc<Proto>);

impl VerifiedChunk {
    pub fn root(&self) -> &Proto {
        &self.0
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifyError {
    /// ルートからの子関数番号の列。ルート自身なら空。
    pub path: Vec<ProtoId>,
    /// 命令に対応しないヘッダなどのエラーでは None。
    pub pc: Option<Pc>,
    pub kind: VerifyErrorKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VerifyErrorKind {
    LimitExceeded(&'static str),
    EmptyCode,
    InvalidParameters,
    InvalidCapture(Capture),
    InvalidSourceMap,
    InvalidLocal,
    RegisterRange { first: Reg, count: u32 },
    InvalidConstant(ConstId),
    ExpectedString(ConstId),
    InvalidChild(ProtoId),
    InvalidUpvalue(UpvalueId),
    InvalidJump(Pc),
    Fallthrough,
    InvalidListIndex,
    UnexpectedVararg,
    OverwriteVararg(Reg),
    MissingOpen,
    UnusedOpen,
    JumpIntoOpen(Pc),
    InvalidPrefix,
    OpenOverlap(Reg),
    InvalidFor,
    JumpIntoFor(Pc),
    ForSlot(Reg),
    ExpectedCell(Reg),
    CellAsValue(Reg),
    ExpiredValue(Reg),
    OverwriteTbc(Reg),
    TbcOrder(Reg),
    TailCallWithTbc,
    IncompatibleSlots(Reg),
}

impl fmt::Display for VerifyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("invalid bytecode in root")?;
        for child in &self.path {
            write!(f, "/{child}")?;
        }
        if let Some(pc) = self.pc {
            write!(f, " at PC {pc}")?;
        }
        write!(f, ": {:?}", self.kind)
    }
}

impl std::error::Error for VerifyError {}

impl VerifyError {
    fn header(kind: VerifyErrorKind) -> Self {
        Self {
            path: Vec::new(),
            pc: None,
            kind,
        }
    }

    fn at(pc: usize, kind: VerifyErrorKind) -> Self {
        Self {
            pc: Some(Pc(pc as u32)),
            ..Self::header(kind)
        }
    }
}

// 検証後の木の Drop も含め、Rust スタックの使用量を制限する。
const MAX_DEPTH: usize = 128;
const MAX_INSTRUCTIONS: usize = 1 << 20;
// 幅の大きいフレームを持つ小さな子関数を大量に並べても、関数木全体で制限する。
const MAX_WORK: usize = 128 << 20;

/// 全命令の静的検査と入口からの制御フロー検査を、未使用の子関数にも適用する。
///
/// 関数の入れ子はルートを含めて 128 段、1 関数の命令・ローカルは各 2^20 件まで。
/// 分岐先に保存するスロットは 1 関数につき 2^24 個まで。
/// 制御フロー検査での命令処理とスロット走査の見積もりは木全体で 2^27 回まで。
pub fn verify(proto: Proto) -> Result<VerifiedChunk, VerifyError> {
    let mut work_left = MAX_WORK;
    if let Err(error) = verify_tree(&proto, None, 1, &mut work_left) {
        // 入力自体が極端に深い場合、エラーを返す前に再帰的な Drop で溢れ得る。
        let mut pending = proto.children;
        while let Some(mut child) = pending.pop() {
            pending.append(&mut child.children);
        }
        return Err(error);
    }
    Ok(VerifiedChunk(Arc::new(proto)))
}

fn verify_tree(
    proto: &Proto,
    parent: Option<&Proto>,
    depth: usize,
    work_left: &mut usize,
) -> Result<(), VerifyError> {
    if depth > MAX_DEPTH {
        return Err(VerifyError::header(VerifyErrorKind::LimitExceeded("depth")));
    }
    header(proto, parent).map_err(VerifyError::header)?;
    for (id, child) in proto.children.iter().enumerate() {
        verify_tree(child, Some(proto), depth + 1, work_left).map_err(|mut error| {
            error.path.insert(0, ProtoId(id as u32));
            error
        })?;
    }
    // 子の捕捉元の境界を確認してから、親の CLOSURE でセルの有無を検査する。
    let accesses = operands::check(proto)?;
    flow::check(proto, &accesses, work_left)
}

fn header(proto: &Proto, parent: Option<&Proto>) -> Result<(), VerifyErrorKind> {
    use VerifyErrorKind::*;
    if proto.code.is_empty() {
        return Err(EmptyCode);
    }
    if proto.code.len() > MAX_INSTRUCTIONS || proto.locals.len() > MAX_INSTRUCTIONS {
        return Err(LimitExceeded("instructions or locals"));
    }
    if u32::try_from(proto.constants.len()).is_err() || u32::try_from(proto.children.len()).is_err()
    {
        return Err(LimitExceeded("constants or children"));
    }
    if proto.captures.len() > usize::from(u16::MAX) + 1 {
        return Err(LimitExceeded("captures"));
    }
    if proto.params > proto.registers
        || matches!(proto.vararg, Vararg::Named(r) if !(proto.params..proto.registers).contains(&r.0))
    {
        return Err(InvalidParameters);
    }
    for (i, &capture) in proto.captures.iter().enumerate() {
        match (parent, capture) {
            (None, Capture::Env) if i == 0 => (),
            (Some(p), Capture::Local(r)) if r.0 < p.registers => (),
            (Some(p), Capture::Upvalue(u)) if u.index() < p.captures.len() => (),
            _ => return Err(InvalidCapture(capture)),
        }
    }
    if !proto.source_map.is_empty()
        && (proto.source_map.len() != proto.code.len()
            || proto.source_map.iter().flatten().any(|s| s.start > s.end))
    {
        return Err(InvalidSourceMap);
    }
    for local in &proto.locals {
        if local.slot.0 >= proto.registers
            || local.start > local.end
            || local.end.index() > proto.code.len()
        {
            return Err(InvalidLocal);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Count, Instruction};

    #[test]
    fn unused_siblings_share_the_control_flow_work_limit() {
        let mut root = Proto::new(0, vec![Instruction::Return(Reg(0), Count::Fixed(0))]);
        root.children = vec![root.clone(), root.clone()];
        let mut work_left = 1;
        let err = verify_tree(&root, None, 1, &mut work_left).unwrap_err();
        assert_eq!(err.path, [ProtoId(1)]);
        assert_eq!(
            err.kind,
            VerifyErrorKind::LimitExceeded("verification work")
        );
    }
}

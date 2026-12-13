use super::{VerifyError, VerifyErrorKind, VerifyErrorKind::*};
use crate::{Constant, Count, Instruction, Instruction::*, Pc, Proto, Reg, Vararg};
use std::collections::{BTreeSet, BinaryHeap};
use std::ops::Range;

/// Lua 値として読む固定部分と、書き換わり得る全範囲。
/// 内部セルの参照やループ更新は通常の Lua 値の読み書きに含めない。
#[derive(Default)]
pub(super) struct Access {
    pub reads: [Range<u16>; 3],
    pub writes: Range<u16>,
}

impl Instruction {
    pub(super) fn target(self) -> Option<Pc> {
        match self {
            Jmp(pc)
            | JmpTrue(_, pc)
            | JmpFalse(_, pc)
            | JmpNil(_, pc)
            | ForPrep(_, pc)
            | ForLoop(_, pc) => Some(pc),
            _ => None,
        }
    }

    pub(super) fn falls_through(self) -> bool {
        !matches!(self, Jmp(_) | Return(..) | TailCall(..))
    }

    pub(super) fn open_output(self) -> Option<Reg> {
        match self {
            Call(a, _, Count::Open) | Vararg(a, Count::Open) => Some(a),
            _ => None,
        }
    }

    fn consumes_open(self) -> bool {
        matches!(
            self,
            Call(_, Count::Open, _)
                | TailCall(_, Count::Open)
                | Return(_, Count::Open)
                | SetList(_, _, _, Count::Open)
        )
    }
}

/// 到達不能な命令も検査する。Open と数値 for は字句上の位置も使って検査できる。
pub(super) fn check(proto: &Proto) -> Result<Vec<Access>, VerifyError> {
    let mut accesses = Vec::with_capacity(proto.code.len());
    let mut loops = Loops::default();
    let mut open = None;
    // Open 出力のたびに全変数を走査せず、有効な最大のレジスタを調べる。
    let mut locals: Vec<_> = proto.locals.iter().collect();
    locals.sort_unstable_by_key(|local| local.start);
    let mut locals = locals.into_iter().peekable();
    let mut active = BinaryHeap::new();
    for (pc, &op) in proto.code.iter().enumerate() {
        let at = |kind| VerifyError::at(pc, kind);
        if let Some(target) = op.target() {
            let Some(dest) = proto.code.get(target.index()) else {
                return Err(at(InvalidJump(target)));
            };
            if dest.consumes_open() {
                return Err(at(JumpIntoOpen(target)));
            }
        }
        match (open, op.consumes_open()) {
            (None, true) => return Err(at(MissingOpen)),
            (Some(_), false) => return Err(at(UnusedOpen)),
            _ => (),
        }
        let access = operands(proto, op, open).map_err(at)?;
        if let Vararg::Named(r) = proto.vararg
            && access.writes.contains(&r.0)
        {
            return Err(at(OverwriteVararg(r)));
        }
        loops.visit(proto, pc, op, &access).map_err(at)?;
        accesses.push(access);
        open = op.open_output();
        if let Some(start) = open {
            while let Some(local) = locals.next_if(|l| l.start.index() <= pc) {
                active.push((local.slot, local.end));
            }
            while active.peek().is_some_and(|&(_, end)| end.index() <= pc) {
                active.pop();
            }
            if let Some(&(r, _)) = active.peek()
                && r >= start
            {
                return Err(at(OpenOverlap(r)));
            }
        }
        if pc + 1 == proto.code.len() && op.falls_through() {
            return Err(at(if open.is_some() {
                UnusedOpen
            } else {
                Fallthrough
            }));
        }
    }
    loops.check_edges(proto)?;
    Ok(accesses)
}

fn operands(proto: &Proto, op: Instruction, open: Option<Reg>) -> Result<Access, VerifyErrorKind> {
    let limit = proto.registers;
    // 空の範囲だけは固定枠の直後から開始できる。引数数 + 1 も u32 で検査する。
    let range = |first: Reg, count: u32| {
        let end = u32::from(first.0) + count;
        if end > u32::from(limit) {
            return Err(RegisterRange { first, count });
        }
        Ok(first.0..end as u16)
    };
    let slot = |r| range(r, 1);
    let inputs = |r: Reg, count: Count, function: bool| match count {
        Count::Fixed(n) => range(r, u32::from(n) + u32::from(function)),
        Count::Open => {
            let end = open.ok_or(MissingOpen)?.0;
            if u32::from(r.0) + u32::from(function) > u32::from(end) {
                return Err(InvalidPrefix);
            }
            Ok(r.0..end)
        }
    };
    let outputs = |r: Reg, count| match count {
        Count::Fixed(n) => range(r, u32::from(n)),
        Count::Open => {
            slot(r)?;
            Ok(r.0..limit)
        }
    };
    let mut access = Access::default();
    let reads = &mut access.reads;
    match op {
        LoadK(a, k) => {
            proto.constants.get(k.index()).ok_or(InvalidConstant(k))?;
            access.writes = slot(a)?;
        }
        Move(a, b) | Unary(_, a, b) | NewCell(a, b) => {
            reads[0] = slot(b)?;
            access.writes = slot(a)?;
        }
        Clear(a, n) => access.writes = range(a, u32::from(n))?,
        Binary(_, a, b, c) | Compare(_, a, b, c) | GetTable(a, b, c) => {
            reads[0] = slot(b)?;
            reads[1] = slot(c)?;
            access.writes = slot(a)?;
        }
        Jmp(_) => (),
        JmpTrue(a, _) | JmpFalse(a, _) | JmpNil(a, _) | Tbc(a) => reads[0] = slot(a)?,
        NewTable(a, _, _) => access.writes = slot(a)?,
        GetField(a, b, k) => {
            field(proto, k)?;
            reads[0] = slot(b)?;
            access.writes = slot(a)?;
        }
        SetTable(a, b, c) => *reads = [slot(a)?, slot(b)?, slot(c)?],
        SetField(a, k, c) => {
            field(proto, k)?;
            reads[0] = slot(a)?;
            reads[1] = slot(c)?;
        }
        SetList(a, index, b, count) => {
            if index == 0 {
                return Err(InvalidListIndex);
            }
            reads[0] = slot(a)?;
            reads[1] = inputs(b, count, false)?;
            if open.is_some_and(|start| a >= start) {
                return Err(OpenOverlap(a));
            }
        }
        CheckNil(a, k) => {
            field(proto, k)?;
            reads[0] = slot(a)?;
        }
        GetCell(a, b) => {
            slot(b)?;
            access.writes = slot(a)?;
        }
        SetCell(a, b) => {
            slot(a)?;
            reads[0] = slot(b)?;
        }
        GetUp(a, u) | SetUp(u, a) => {
            if u.index() >= proto.captures.len() {
                return Err(InvalidUpvalue(u));
            }
            if matches!(op, GetUp(..)) {
                access.writes = slot(a)?;
            } else {
                reads[0] = slot(a)?;
            }
        }
        Closure(a, p) => {
            proto.children.get(p.index()).ok_or(InvalidChild(p))?;
            access.writes = slot(a)?;
        }
        Call(a, n, m) => {
            reads[0] = inputs(a, n, true)?;
            access.writes = outputs(a, m)?;
        }
        Vararg(a, m) => {
            if proto.vararg == Vararg::None {
                return Err(UnexpectedVararg);
            }
            access.writes = outputs(a, m)?;
        }
        Return(a, n) => reads[0] = inputs(a, n, false)?,
        TailCall(a, n) => reads[0] = inputs(a, n, true)?,
        Close(a) => {
            slot(a)?;
        }
        ForPrep(a, _) => {
            reads[0] = range(a, 3)?;
            // VM は反復状態を別に保持し、スキップ時も A..=A+3 を nil で初期化する。
            // 本体では A+3 だけに制御値を置く。break 後も内部値は残らない。
            access.writes = range(a, 4)?;
        }
        ForLoop(a, _) => {
            range(a, 4)?;
        }
    }
    Ok(access)
}

fn field(proto: &Proto, k: crate::ConstId) -> Result<(), VerifyErrorKind> {
    match proto.constants.get(k.index()) {
        Some(Constant::String(_)) => Ok(()),
        Some(_) => Err(ExpectedString(k)),
        None => Err(InvalidConstant(k)),
    }
}

// FORPREP A, exit の次から exit 直前の FORLOOP A, body までが保護範囲。
// ループの外への分岐 (break) は許す。中へ入れるのは FORPREP の直進だけ。
#[derive(Default)]
struct Loops {
    regions: Vec<Range<usize>>,
    stack: Vec<Range<usize>>,
    bases: BTreeSet<u16>,
}

impl Loops {
    fn visit(
        &mut self,
        proto: &Proto,
        pc: usize,
        op: Instruction,
        access: &Access,
    ) -> Result<(), VerifyErrorKind> {
        let current = self.stack.last().cloned().unwrap_or(0..proto.code.len());
        for r in &access.reads {
            self.check_slots(r, 3)?;
        }
        self.check_slots(&access.writes, 4)?;
        if let Tbc(_) = op {
            self.check_slots(&access.reads[0], 4)?;
        }
        match op {
            ForPrep(a, exit) => {
                let end = exit.index();
                if end <= pc + 1
                    || end >= current.end
                    || proto.code[end - 1] != ForLoop(a, Pc((pc + 1) as u32))
                {
                    return Err(InvalidFor);
                }
                self.stack.push(pc + 1..end);
                self.bases.insert(a.0);
            }
            ForLoop(a, _) => {
                if self.stack.pop().is_none() || current.end != pc + 1 {
                    return Err(InvalidFor);
                }
                self.bases.remove(&a.0);
            }
            _ => (),
        }
        self.regions.push(current);
        Ok(())
    }

    fn check_slots(&self, range: &Range<u16>, width: u16) -> Result<(), VerifyErrorKind> {
        if !range.is_empty()
            && let Some(&base) = self.bases.range(..range.end).next_back()
            && base + width > range.start
        {
            return Err(ForSlot(Reg(base.max(range.start))));
        }
        Ok(())
    }

    fn check_edges(&self, proto: &Proto) -> Result<(), VerifyError> {
        for (pc, op) in proto.code.iter().enumerate() {
            if let Some(target) = op.target()
                && !self.regions[target.index()].contains(&pc)
            {
                return Err(VerifyError::at(pc, JumpIntoFor(target)));
            }
        }
        Ok(())
    }
}

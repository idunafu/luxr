use super::{VerifyError, VerifyErrorKind, VerifyErrorKind::*, operands::Access};
use crate::{Capture, Instruction::*, Proto, Reg};
use std::ops::Range;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Slot {
    Value,
    Cell,
    Tbc,
    // Open の個数にかかわらず、消費後に古い値を再利用してはならない。
    Expired,
}

// 入り口とジャンプ先だけに状態を保存し、直線部分は同じ配列上で検査する。
// 多数の合流やループによる再検査でも、固定枠に比例する作業に上限を設ける。
const MAX_SAVED_SLOTS: usize = 16 << 20;

pub(super) fn check(
    proto: &Proto,
    accesses: &[Access],
    work_left: &mut usize,
) -> Result<(), VerifyError> {
    let mut target = vec![false; proto.code.len()];
    target[0] = true;
    for op in &proto.code {
        if let Some(dest) = op.target() {
            target[dest.index()] = true;
        }
    }

    let registers = usize::from(proto.registers);
    let mut entries = Entries {
        saved: vec![None; proto.code.len()],
        todo: Vec::new(),
        slots_left: MAX_SAVED_SLOTS,
        work_left,
    };
    entries.merge(0, &vec![Slot::Value; registers])?;
    while let Some(start) = entries.todo.pop() {
        let mut slots = entries.saved[start].clone().expect("queued entry");
        for (pc, access) in accesses.iter().enumerate().skip(start) {
            let op = proto.code[pc];
            let extra = match op {
                Closure(_, p) => proto.children[p.index()].captures.len(),
                Tbc(_) | Close(_) | TailCall(..) => registers,
                _ => 0,
            };
            let reads: usize = access.reads.iter().map(|r| r.len()).sum();
            entries.charge(pc, 1 + extra + reads + access.writes.len())?;
            step(proto, pc, access, &mut slots).map_err(|kind| VerifyError::at(pc, kind))?;
            if let Some(dest) = op.target() {
                entries.merge(dest.index(), &slots)?;
            }
            if !op.falls_through() {
                break;
            }
            if target[pc + 1] {
                entries.merge(pc + 1, &slots)?;
                break;
            }
        }
    }
    Ok(())
}

struct Entries<'a> {
    saved: Vec<Option<Box<[Slot]>>>,
    todo: Vec<usize>,
    slots_left: usize,
    work_left: &'a mut usize,
}

impl Entries<'_> {
    fn charge(&mut self, pc: usize, amount: usize) -> Result<(), VerifyError> {
        *self.work_left = self
            .work_left
            .checked_sub(amount)
            .ok_or_else(|| VerifyError::at(pc, LimitExceeded("verification work")))?;
        Ok(())
    }

    fn merge(&mut self, pc: usize, incoming: &[Slot]) -> Result<(), VerifyError> {
        self.charge(pc, incoming.len())?;
        let Some(saved) = &mut self.saved[pc] else {
            self.slots_left = self
                .slots_left
                .checked_sub(incoming.len())
                .ok_or_else(|| VerifyError::at(pc, LimitExceeded("saved slots")))?;
            self.saved[pc] = Some(incoming.into());
            self.todo.push(pc);
            return Ok(());
        };
        let mut changed = false;
        for (i, (old, &new)) in saved.iter_mut().zip(incoming).enumerate() {
            match (*old, new) {
                (Slot::Value, Slot::Expired) => {
                    *old = Slot::Expired;
                    changed = true;
                }
                (Slot::Expired, Slot::Value) => (),
                (left, right) if left == right => (),
                _ => return Err(VerifyError::at(pc, IncompatibleSlots(Reg(i as u16)))),
            }
        }
        if changed {
            self.todo.push(pc);
        }
        Ok(())
    }
}

fn step(
    proto: &Proto,
    pc: usize,
    access: &Access,
    slots: &mut [Slot],
) -> Result<(), VerifyErrorKind> {
    let cell = |r: Reg| match slots[r.index()] {
        Slot::Cell => Ok(()),
        _ => Err(ExpectedCell(r)),
    };
    for read in &access.reads {
        for r in read.clone() {
            match slots[usize::from(r)] {
                Slot::Cell => return Err(CellAsValue(Reg(r))),
                Slot::Expired => return Err(ExpiredValue(Reg(r))),
                Slot::Value | Slot::Tbc => (),
            }
        }
    }
    let op = proto.code[pc];
    match op {
        GetCell(_, r) | SetCell(r, _) => cell(r)?,
        Closure(_, p) => {
            for &capture in &proto.children[p.index()].captures {
                if let Capture::Local(r) = capture {
                    cell(r)?;
                }
            }
        }
        Tbc(r) => {
            if slots[r.index()..].contains(&Slot::Tbc) {
                return Err(TbcOrder(r));
            }
            slots[r.index()] = Slot::Tbc;
        }
        Close(r) => {
            for slot in &mut slots[r.index()..] {
                if *slot == Slot::Tbc {
                    *slot = Slot::Value;
                }
            }
        }
        TailCall(..) if slots.contains(&Slot::Tbc) => return Err(TailCallWithTbc),
        _ => (),
    }
    write(slots, &access.writes, op)
}

fn write(
    slots: &mut [Slot],
    range: &Range<u16>,
    op: crate::Instruction,
) -> Result<(), VerifyErrorKind> {
    let open = op.open_output().is_some();
    for r in range.clone() {
        let slot = &mut slots[usize::from(r)];
        match *slot {
            Slot::Tbc => return Err(OverwriteTbc(Reg(r))),
            Slot::Cell if open => return Err(OpenOverlap(Reg(r))),
            _ => (),
        }
        *slot = if open {
            Slot::Expired
        } else if matches!(op, NewCell(..)) {
            Slot::Cell
        } else {
            Slot::Value
        };
    }
    Ok(())
}

//! 命令フェッチと、Lua の子フレームから戻った後の処理。

use crate::code::Code;
use crate::frame::LuaFrame;
use crate::machine::{Exit, Task};
use crate::ops::{Conversion, Eval, Ops};
use crate::{VmError, VmResult, table_handle};
use luxr_bytecode::{Count, Instruction::*, Reg};
use luxr_gc::{Collector, GcRef, Trace};
use luxr_runtime::{LuaString, SharedCell, Table, Value};

pub(crate) struct Lua {
    pub frame: LuaFrame,
    pub guards: Vec<usize>,
    pub pending: Pending,
}

pub(crate) enum Pending {
    None,
    Call(Reg, Count),
    Eval(usize, Conversion),
    Closing(Exit),
}

impl Trace for Lua {
    fn trace(&self, visit: &mut dyn FnMut(GcRef)) {
        self.frame.trace(visit);
        if let Pending::Closing(reason) = &self.pending {
            reason.trace(visit);
        }
    }

    fn external_bytes(&self) -> usize {
        self.frame.external_bytes()
            + self.guards.capacity() * size_of::<usize>()
            + if let Pending::Closing(reason) = &self.pending {
                reason.external_bytes()
            } else {
                0
            }
    }
}

impl Lua {
    pub fn new(frame: LuaFrame) -> Self {
        Self {
            frame,
            guards: Vec::new(),
            pending: Pending::None,
        }
    }

    pub fn deliver(
        &mut self,
        stack: &mut Vec<Value>,
        values: Vec<Value>,
        max: usize,
    ) -> VmResult<Task> {
        match std::mem::replace(&mut self.pending, Pending::None) {
            Pending::None => return Err(VmError::message("missing Lua continuation")),
            Pending::Call(dst, count) => self.frame.put(stack, dst, count, values, max)?,
            Pending::Eval(i, conversion) => {
                let value = values.first().copied().unwrap_or_default();
                match conversion {
                    Conversion::First => stack[i] = value,
                    Conversion::Boolean(invert) => {
                        stack[i] = Value::Boolean(value.truthy() ^ invert)
                    }
                    Conversion::Discard => {}
                }
            }
            Pending::Closing(reason) => return Ok(Task::Close(reason)),
        }
        Ok(Task::Run)
    }

    pub fn dispatch<C: Collector>(
        &mut self,
        stack: &mut Vec<Value>,
        ops: &mut Ops<C>,
    ) -> VmResult<Task> {
        let f = &mut self.frame;
        let code = ops.scope.read::<Code>(f.code)?;
        let instruction = code.instructions[f.pc];
        f.pc += 1;
        let reg = |r: Reg| f.base + r.index();
        let get = |r: Reg| stack[reg(r)];
        let cell = |r| match get(r) {
            Value::Cell(h) => Ok(h),
            _ => Err(VmError::message("expected an internal cell")),
        };
        // Eval::Done は即時完了、Eval::Call は結果を使用する位置だけを保存する。
        let mut eval = |dst: Reg, result: Eval, stack: &mut [Value]| match result {
            Eval::Done(value) => {
                if !matches!(instruction, SetField(..) | SetTable(..)) {
                    stack[reg(dst)] = value;
                }
                Task::Run
            }
            Eval::Call(fun, args, conversion) => {
                self.pending = Pending::Eval(reg(dst), conversion);
                Task::Call(fun, args)
            }
        };
        match instruction {
            LoadK(a, k) => stack[reg(a)] = code.constants[k.index()],
            Move(a, b) => stack[reg(a)] = get(b),
            Clear(a, n) => stack[reg(a)..reg(a) + usize::from(n)].fill(Value::Nil),
            Unary(op, a, b) => return Ok(eval(a, ops.unary(op, get(b))?, stack)),
            Binary(op, a, b, c) => return Ok(eval(a, ops.binary(op, get(b), get(c))?, stack)),
            Compare(op, a, b, c) => return Ok(eval(a, ops.compare(op, get(b), get(c))?, stack)),
            Jmp(target) => f.jump(target),
            JmpTrue(a, target) if get(a).truthy() => f.jump(target),
            JmpFalse(a, target) if !get(a).truthy() => f.jump(target),
            JmpNil(a, target) if get(a) == Value::Nil => f.jump(target),
            JmpTrue(..) | JmpFalse(..) | JmpNil(..) => {}
            NewTable(a, seq, rec) => {
                let table = Table::new(seq as usize, rec as usize)?;
                stack[reg(a)] = Value::Table(ops.scope.alloc(table)?.handle());
            }
            GetTable(a, b, c) => return Ok(eval(a, ops.get(get(b), get(c))?, stack)),
            GetField(a, b, k) => {
                let key = code.constants[k.index()];
                return Ok(eval(a, ops.get(get(b), key)?, stack));
            }
            SetTable(a, b, c) => return Ok(eval(a, ops.set(get(a), get(b), get(c))?, stack)),
            SetField(a, k, c) => {
                let key = code.constants[k.index()];
                return Ok(eval(a, ops.set(get(a), key, get(c))?, stack));
            }
            SetList(a, i, b, n) => {
                let table = table_handle(get(a))?;
                let values = f.take(stack, b, n, false)?;
                Table::set_list(ops.scope, table, i.into(), &values)?;
            }
            CheckNil(a, k) => {
                if get(a) != Value::Nil {
                    let Value::String(name) = code.constants[k.index()] else {
                        unreachable!("verified name")
                    };
                    let bytes = ops.scope.read::<LuaString>(name)?.bytes();
                    return Err(VmError::global(bytes));
                }
            }
            NewCell(a, b) => stack[reg(a)] = Value::Cell(SharedCell::alloc(ops.scope, get(b))?),
            GetCell(a, b) => stack[reg(a)] = ops.scope.read::<SharedCell>(cell(b)?)?.get(),
            SetCell(a, b) => SharedCell::set(ops.scope, cell(a)?, get(b))?,
            GetUp(a, u) => {
                stack[reg(a)] = ops
                    .scope
                    .read::<SharedCell>(f.upvalue(ops.scope, u)?)?
                    .get()
            }
            SetUp(u, a) => SharedCell::set(ops.scope, f.upvalue(ops.scope, u)?, get(a))?,
            Closure(a, p) => stack[reg(a)] = f.closure(ops.scope, stack, p)?,
            Call(a, n, m) => {
                let function = get(a);
                let args = f.take(stack, a, n, true)?;
                self.pending = Pending::Call(a, m);
                return Ok(Task::Call(function, args));
            }
            Vararg(a, n) => f.vararg(ops.scope, stack, a, n, ops.value_limit)?,
            Return(a, n) => return Ok(Task::Close(Exit::Return(f.take(stack, a, n, false)?))),
            TailCall(a, n) => {
                let function = get(a);
                return Ok(Task::Tail(function, f.take(stack, a, n, true)?));
            }
            Tbc(a) if get(a).truthy() => {
                if ops.metas.method(ops.scope, get(a), b"__close")? == Value::Nil {
                    return Err(VmError::message("variable got a non-closable value"));
                }
                self.guards.push(reg(a));
            }
            Tbc(_) => {}
            Close(a) => return Ok(Task::Close(Exit::Continue(reg(a)))),
            ForPrep(a, target) => f.for_prep(ops.scope, stack, a, target)?,
            ForLoop(a, body) => f.for_loop(stack, a, body)?,
        }
        Ok(Task::Run)
    }
}

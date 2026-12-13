//! Lua の固定枠、可変個の入出力、数値 for の反復状態。

use crate::code::{Code, Function};
use crate::{VmError, VmResult};
use luxr_bytecode::{Capture, Count, Pc, ProtoId, Reg, UpvalueId, Vararg};
use luxr_gc::{Collector, GcRef, Scope, Trace};
use luxr_runtime::{LuaString, NumericFor, RuntimeError, Table, Value, parse_number};
use std::ops::Range;

// Lua 5.5.1 の可変長引数テーブルが受け入れる n の上限。固定個数の展開でも検査する。
const MAX_VARARG_N: i64 = i32::MAX as i64 / 2;

#[derive(Debug)]
pub(crate) struct LuaFrame {
    pub function: GcRef,
    pub code: GcRef,
    pub pc: usize,
    // 匿名の余分な引数 [bottom, base)、固定枠 [base, limit)。
    bottom: usize,
    pub base: usize,
    pub limit: usize,
    vararg: Vararg,
    open: Option<Range<usize>>,
    loops: Vec<ForLoop>,
}

#[derive(Debug)]
struct ForLoop {
    body: Range<usize>,
    values: NumericFor,
}

impl Trace for LuaFrame {
    fn trace(&self, visit: &mut dyn FnMut(GcRef)) {
        // 引数と Open の結果はコルーチンのスタックに含まれる。
        visit(self.function);
        visit(self.code);
    }

    fn external_bytes(&self) -> usize {
        self.loops.capacity() * size_of::<ForLoop>()
    }
}

fn stack_end(start: usize, count: usize, max_stack: usize) -> VmResult<usize> {
    start
        .checked_add(count)
        .filter(|&end| end <= max_stack)
        .ok_or_else(|| VmError::limit("stack"))
}

impl LuaFrame {
    /// 呼び出し先と引数は実行ループが保護済み。名前付き引数の構築中は GC が起こり得る。
    pub fn push<C: Collector>(
        s: &mut Scope<'_, C>,
        stack: &mut Vec<Value>,
        function: GcRef,
        args: Vec<Value>,
        max_stack: usize,
    ) -> VmResult<Self> {
        if args.len() > max_stack {
            return Err(VmError::limit("arguments"));
        }
        let Function::Lua { code, .. } = *s.read::<Function>(function)? else {
            return Err(VmError::message("expected a Lua function"));
        };
        let proto = s.read::<Code>(code)?;
        let vararg = proto.vararg;
        let fixed = proto.params.min(args.len());
        let extra = &args[fixed..];
        let bottom = stack.len();
        let base = match vararg {
            Vararg::Anonymous => stack_end(bottom, extra.len(), max_stack)?,
            _ => bottom,
        };
        let limit = stack_end(base, proto.registers, max_stack)?;
        stack
            .try_reserve(limit - bottom)
            .map_err(|_| RuntimeError::AllocationFailed)?;

        // ヒープの割り当てが失敗しても、呼び出し元のスタック長を保つ。
        let named = if let Vararg::Named(reg) = vararg {
            let mut table = Table::from_list(s, extra)?;
            let key = Value::String(s.alloc(LuaString::new(b"n"))?.handle());
            table.init(s, key, Value::Integer(extra.len() as i64))?;
            Some((reg, Value::Table(s.alloc(table)?.handle())))
        } else {
            None
        };
        if vararg == Vararg::Anonymous {
            stack.extend_from_slice(extra);
        }
        stack.extend_from_slice(&args[..fixed]);
        stack.resize(limit, Value::Nil);
        if let Some((reg, table)) = named {
            stack[base + reg.index()] = table;
        }
        Ok(Self {
            function,
            code,
            pc: 0,
            bottom,
            base,
            limit,
            vararg,
            open: None,
            loops: Vec::new(),
        })
    }

    pub fn bottom(&self) -> usize {
        self.bottom
    }

    pub fn reg(&self, r: Reg) -> usize {
        self.base + r.index()
    }

    /// 固定部分は呼び出しの後も読める。Open の出力位置以降だけが失効する。
    pub fn take(
        &mut self,
        stack: &mut Vec<Value>,
        start: Reg,
        count: Count,
        skip_function: bool,
    ) -> VmResult<Vec<Value>> {
        let first = self.reg(start) + usize::from(skip_function);
        let end = match count {
            Count::Fixed(n) => first + usize::from(n),
            Count::Open => {
                self.open
                    .as_ref()
                    .ok_or_else(|| VmError::message("missing open results"))?
                    .end
            }
        };
        let mut values = Vec::new();
        values
            .try_reserve_exact(end - first)
            .map_err(|_| RuntimeError::AllocationFailed)?;
        values.extend_from_slice(&stack[first..end]);
        if let Some(open) = self.open.take() {
            stack.truncate(self.limit);
            stack[open.start..].fill(Value::Nil);
        }
        Ok(values)
    }

    /// Open の個数は固定枠の残りやレジスタ番号の幅からは求められない。
    fn output(
        &mut self,
        stack: &mut Vec<Value>,
        dst: Reg,
        count: Count,
        available: usize,
        max_stack: usize,
    ) -> VmResult<Range<usize>> {
        let start = self.reg(dst);
        let end = match count {
            Count::Fixed(n) => start + usize::from(n),
            Count::Open => {
                let end = stack_end(start, available, max_stack)?;
                if end > self.limit {
                    stack
                        .try_reserve(end - self.limit)
                        .map_err(|_| RuntimeError::AllocationFailed)?;
                    stack.resize(end, Value::Nil);
                }
                self.open = Some(start..end);
                end
            }
        };
        let written = available.min(end - start);
        stack[start + written..end].fill(Value::Nil);
        Ok(start..start + written)
    }

    pub fn put(
        &mut self,
        stack: &mut Vec<Value>,
        dst: Reg,
        count: Count,
        values: Vec<Value>,
        max_stack: usize,
    ) -> VmResult<()> {
        if values.len() > max_stack {
            return Err(VmError::limit("results"));
        }
        let range = self.output(stack, dst, count, values.len(), max_stack)?;
        let written = range.len();
        stack[range].copy_from_slice(&values[..written]);
        Ok(())
    }

    pub fn vararg<C: Collector>(
        &mut self,
        s: &Scope<'_, C>,
        stack: &mut Vec<Value>,
        dst: Reg,
        count: Count,
        max_stack: usize,
    ) -> VmResult<()> {
        match self.vararg {
            Vararg::Anonymous => {
                let range = self.output(stack, dst, count, self.base - self.bottom, max_stack)?;
                stack.copy_within(self.bottom..self.bottom + range.len(), range.start);
            }
            Vararg::Named(r) => {
                let Value::Table(table) = stack[self.reg(r)] else {
                    return Err(VmError::message("expected a vararg table"));
                };
                let table = s.read::<Table>(table)?;
                // n と要素は毎回テーブルから直接読む。__index は呼ばない。
                let n = match table.get_bytes(b"n") {
                    Value::Integer(n @ 0..=MAX_VARARG_N) => n as usize,
                    _ => return Err(VmError::message("vararg table has no proper 'n'")),
                };
                let range = self.output(stack, dst, count, n, max_stack)?;
                for (i, slot) in stack[range].iter_mut().enumerate() {
                    *slot = table.get(s, Value::Integer(i as i64 + 1))?;
                }
            }
            Vararg::None => return Err(VmError::message("unexpected vararg")),
        }
        Ok(())
    }

    pub fn upvalue<C: Collector>(&self, s: &Scope<'_, C>, id: UpvalueId) -> VmResult<GcRef> {
        let Function::Lua { upvalues, .. } = s.read::<Function>(self.function)? else {
            return Err(VmError::message("expected a Lua function"));
        };
        Ok(upvalues[id.index()])
    }

    pub fn closure<C: Collector>(
        &self,
        s: &mut Scope<'_, C>,
        stack: &[Value],
        child: ProtoId,
    ) -> VmResult<Value> {
        let code = s.read::<Code>(self.code)?.children[child.index()];
        let captures = &s.read::<Code>(code)?.captures;
        let mut upvalues = Vec::new();
        upvalues
            .try_reserve_exact(captures.len())
            .map_err(|_| RuntimeError::AllocationFailed)?;
        for &capture in captures {
            upvalues.push(match capture {
                Capture::Local(r) => {
                    let Value::Cell(cell) = stack[self.reg(r)] else {
                        return Err(VmError::message("expected a captured cell"));
                    };
                    cell
                }
                Capture::Upvalue(id) => self.upvalue(s, id)?,
                Capture::Env => return Err(VmError::message("unexpected environment capture")),
            });
        }
        Ok(Value::Function(
            s.alloc(Function::Lua { code, upvalues })?.handle(),
        ))
    }

    pub fn for_prep<C: Collector>(
        &mut self,
        s: &Scope<'_, C>,
        stack: &mut [Value],
        a: Reg,
        exit: Pc,
    ) -> VmResult<()> {
        let i = self.reg(a);
        let mut values = NumericFor::new(stack[i], stack[i + 1], stack[i + 2], |h| {
            parse_number(s.read::<LuaString>(h).ok()?.bytes())
        })?;
        // 本体に入らない場合も、以前の A+3 のセルを Lua に露出させない。
        stack[i..i + 4].fill(Value::Nil);
        if let Some(first) = values.next() {
            self.loops
                .try_reserve(1)
                .map_err(|_| RuntimeError::AllocationFailed)?;
            stack[i + 3] = first;
            self.loops.push(ForLoop {
                body: self.pc..exit.index(),
                values,
            });
        } else {
            self.pc = exit.index();
        }
        Ok(())
    }

    pub fn for_loop(&mut self, stack: &mut [Value], a: Reg, body: Pc) -> VmResult<()> {
        let state = self
            .loops
            .last_mut()
            .ok_or_else(|| VmError::message("missing numeric for"))?;
        if let Some(value) = state.values.next() {
            stack[self.reg(a) + 3] = value;
            self.pc = body.index();
        } else {
            self.loops.pop();
        }
        Ok(())
    }

    pub fn jump(&mut self, target: Pc) {
        self.pc = target.index();
        // 検証器はループ外からの飛び込みを拒否する。break や同じ FORPREP への
        // 再入では、抜けた内側のループだけを破棄する。
        while self
            .loops
            .last()
            .is_some_and(|state| !state.body.contains(&self.pc))
        {
            self.loops.pop();
        }
    }
}

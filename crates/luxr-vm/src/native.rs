//! ホストの呼び出し中だけ有効なスロットを、VM が所有する値列へ変換する。

use crate::{Limits, Session, VmError, VmResult};
use luxr_gc::{Collector, Scope};
use luxr_host::{Context, HostResult, Native, Outcome, Slot, Value as View};
use luxr_runtime::{LuaString, RuntimeError, Value};
use std::ops::Range;

impl<C: Collector> luxr_host::Registry for Session<'_, '_, C> {
    type Error = VmError;

    fn register(&mut self, name: &[u8], callback: Native) -> VmResult<()> {
        let value = self.native(callback)?;
        self.set_global(name, value)
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Continuation {
    pub callback: Native,
    pub saved: Vec<Value>,
}

#[derive(Debug)]
pub(crate) enum Action {
    Return(Vec<Value>),
    Raise(Value),
    Yield(Vec<Value>, Option<Continuation>),
    Call {
        function: Value,
        args: Vec<Value>,
        then: Continuation,
        yieldable: bool,
    },
    Protected {
        function: Value,
        args: Vec<Value>,
        handler: Option<Value>,
    },
    Resume(Value, Vec<Value>),
    Close(Value),
}

pub(crate) fn invoke<C: Collector>(
    scope: &mut Scope<'_, C>,
    then: Continuation,
    mut args: Vec<Value>,
    current: Value,
    main: bool,
    yieldable: bool,
    limits: Limits,
) -> VmResult<Action> {
    let Continuation { callback, saved } = then;
    let count = args.len();
    if count > limits.max_stack || saved.len() > limits.max_stack - count {
        return Err(VmError::limit("host slots"));
    }
    args.try_reserve(saved.len())
        .map_err(|_| RuntimeError::AllocationFailed)?;
    args.extend(saved);
    // thread::run が実行中の Thread と Task::Invoke の引数・保存値を保護済み。
    // ホストが追加する文字列も同じ scope が保護する。
    for value in &args {
        value.validate(scope)?;
    }
    let mut context = Slots {
        scope,
        saved: count..args.len(),
        values: args,
        current,
        main,
        yieldable,
        limit: limits.max_stack,
        byte_limit: limits.max_bytes,
        failure: None,
    };
    let result = callback(&mut context);
    if let Some(error) = context.failure {
        return Err(error);
    }
    if let Err(message) = result
        && message.len() > limits.max_bytes
    {
        return Err(VmError::limit("string length"));
    }
    context.finish(result.map_err(VmError::message)?)
}

struct Slots<'a, 's, C> {
    scope: &'a mut Scope<'s, C>,
    values: Vec<Value>,
    saved: Range<Slot>,
    current: Value,
    main: bool,
    yieldable: bool,
    limit: usize,
    byte_limit: usize,
    // VM の上限や割り当て失敗をホストのメッセージに変換せず実行ループに渡す。
    failure: Option<VmError>,
}

impl<C: Collector> Slots<'_, '_, C> {
    fn slot(&self, index: Slot) -> HostResult<Value> {
        self.values.get(index).copied().ok_or("invalid host slot")
    }

    fn push(
        &mut self,
        create: impl FnOnce(&mut Scope<'_, C>) -> VmResult<Value>,
    ) -> HostResult<Slot> {
        if self.failure.is_some() {
            return Err("host allocation failed");
        }
        let index = self.values.len();
        let value = if index >= self.limit {
            Err(VmError::limit("host slots"))
        } else if self.values.try_reserve(1).is_err() {
            Err(RuntimeError::AllocationFailed.into())
        } else {
            create(self.scope)
        };
        let value = value.map_err(|e| {
            self.failure = Some(e);
            "host allocation failed"
        })?;
        self.values.push(value);
        Ok(index)
    }

    fn copy_range(&self, range: Range<Slot>) -> VmResult<Vec<Value>> {
        let slice = self
            .values
            .get(range)
            .ok_or_else(|| VmError::message("invalid host slot range"))?;
        let mut values = Vec::new();
        values
            .try_reserve_exact(slice.len())
            .map_err(|_| RuntimeError::AllocationFailed)?;
        values.extend_from_slice(slice);
        Ok(values)
    }

    fn finish(self, result: Outcome) -> VmResult<Action> {
        let at = |index| self.slot(index).map_err(VmError::message);
        let continuation = |next: luxr_host::Continuation| -> VmResult<Continuation> {
            Ok(Continuation {
                callback: next.callback,
                saved: self.copy_range(next.saved)?,
            })
        };
        Ok(match result {
            Outcome::Return(n) if n == self.values.len() => Action::Return(self.values),
            Outcome::Return(n) => {
                let start = self
                    .values
                    .len()
                    .checked_sub(n)
                    .ok_or_else(|| VmError::message("invalid host result count"))?;
                Action::Return(self.copy_range(start..self.values.len())?)
            }
            Outcome::Raise(index) => Action::Raise(at(index)?),
            Outcome::Yield { values, then } => Action::Yield(
                self.copy_range(values)?,
                then.map(continuation).transpose()?,
            ),
            Outcome::Call {
                function,
                args,
                then,
                yieldable,
            } => Action::Call {
                function: at(function)?,
                args: self.copy_range(args)?,
                then: continuation(then)?,
                yieldable,
            },
            Outcome::Protected {
                function,
                args,
                handler,
            } => Action::Protected {
                function: at(function)?,
                args: self.copy_range(args)?,
                handler: handler.map(at).transpose()?,
            },
            Outcome::Resume { thread, args } => Action::Resume(at(thread)?, self.copy_range(args)?),
            Outcome::Close(thread) => Action::Close(at(thread)?),
        })
    }
}

impl<C: Collector> Context for Slots<'_, '_, C> {
    fn arg_count(&self) -> usize {
        self.saved.start
    }

    fn saved(&self) -> Range<Slot> {
        self.saved.clone()
    }

    fn get(&self, index: Slot) -> HostResult<View<'_>> {
        Ok(match self.slot(index)? {
            Value::Nil => View::Nil,
            Value::Boolean(b) => View::Boolean(b),
            Value::Integer(i) => View::Integer(i),
            Value::Float(f) => View::Float(f),
            Value::String(h) => View::String(
                self.scope
                    .read::<LuaString>(h)
                    .map_err(|_| "invalid string")?
                    .bytes(),
            ),
            Value::Table(_) => View::Table,
            Value::Function(_) => View::Function,
            Value::Thread(_) => View::Thread,
            Value::Userdata(_) => View::Userdata,
            Value::Cell(_) => return Err("internal cell"),
        })
    }

    fn push_nil(&mut self) -> HostResult<Slot> {
        self.push(|_| Ok(Value::Nil))
    }

    fn push_boolean(&mut self, value: bool) -> HostResult<Slot> {
        self.push(|_| Ok(Value::Boolean(value)))
    }

    fn push_integer(&mut self, value: i64) -> HostResult<Slot> {
        self.push(|_| Ok(Value::Integer(value)))
    }

    fn push_float(&mut self, value: f64) -> HostResult<Slot> {
        self.push(|_| Ok(Value::Float(value)))
    }

    fn push_string(&mut self, bytes: &[u8]) -> HostResult<Slot> {
        let limit = self.byte_limit;
        self.push(|scope| {
            if bytes.len() > limit {
                return Err(VmError::limit("string length"));
            }
            Ok(Value::String(scope.alloc(LuaString::new(bytes))?.handle()))
        })
    }

    fn push_copy(&mut self, index: Slot) -> HostResult<Slot> {
        let value = self.slot(index)?;
        self.push(|_| Ok(value))
    }

    fn push_current(&mut self) -> HostResult<Slot> {
        let value = self.current;
        self.push(|_| Ok(value))
    }

    fn is_main(&self) -> bool {
        self.main
    }

    fn is_yieldable(&self) -> bool {
        self.yieldable
    }
}

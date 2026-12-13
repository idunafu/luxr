//! 検証済みの命令を実行するレジスタ VM。
//!
//! ```
//! use luxr_bytecode::{verify, Instruction::Return, Reg, Count::Fixed, Proto};
//! use luxr_gc::StressMoving;
//! use luxr_vm::{Vm, Value};
//!
//! let mut p = Proto::new(1, vec![Return(Reg(0), Fixed(1))]);
//! p.params = 1;
//! let chunk = verify(p)?;
//! let mut vm = Vm::new(StressMoving::default())?;
//! let result = vm.scope(|cx| cx.execute(&chunk, &[Value::Integer(42)]))?;
//! assert_eq!(result, [Value::Integer(42)]);
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

#![forbid(unsafe_code)]

mod code;
mod dispatch;
mod error;
mod frame;
mod machine;
mod native;
mod ops;
mod thread;

use code::Function;
pub use error::{VmError, VmResult};
use luxr_bytecode::VerifiedChunk;
use luxr_gc::{Collector, GcRef, GlobalHeap, Persistent, Scope};
pub use luxr_host as host;
use luxr_runtime::{LuaString, Table};
pub use luxr_runtime::{Value, ValueType};
use ops::Metatables;
pub use thread::{Outcome, Status};
use thread::{Start, Thread};

/// max_stack はコルーチンごとのスタック、個々の引数列・結果列とホストのスロット数、
/// max_threads は再開を待つ側を含む同時実行の深さ。max_bytes は文字列 1 個の長さ。
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub max_stack: usize,
    /// 通常のフレーム数。エラー処理とクローズには別に 8 枠を確保する。
    pub max_frames: usize,
    pub max_threads: usize,
    pub max_chain: usize,
    pub max_bytes: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_stack: 1 << 20,
            max_frames: 1024,
            max_threads: 256,
            max_chain: 2000,
            max_bytes: 1 << 26,
        }
    }
}

pub struct Vm<C> {
    heap: GlobalHeap<C>,
    env: Persistent<Table>,
    main: Persistent<Thread>,
    oom: Persistent<LuaString>,
    metas: Metatables,
    limits: Limits,
}

impl<C: Collector> Vm<C> {
    pub fn new(collector: C) -> VmResult<Self> {
        Self::with_limits(collector, Limits::default())
    }

    pub fn with_limits(collector: C, limits: Limits) -> VmResult<Self> {
        let mut heap = GlobalHeap::new(collector)?;
        let (env, main, oom) = heap.mutator().scope(|s| -> VmResult<_> {
            let env = s.alloc(Table::new(0, 0)?)?;
            let main = s.alloc(Thread::main())?;
            let msg = b"not enough memory";
            let oom = s.alloc(LuaString::new(&msg[..msg.len().min(limits.max_bytes)]))?;
            Ok((s.persist(env)?, s.persist(main)?, s.persist(oom)?))
        })?;
        Ok(Self {
            heap,
            env,
            main,
            oom,
            limits,
            metas: Metatables::default(),
        })
    }

    pub fn heap(&self) -> &GlobalHeap<C> {
        &self.heap
    }

    /// スコープ中に公開した値を一時ルートに加える。スコープを越えて使う値は
    /// [`Session::save`] で保護する。
    pub fn scope<R>(&mut self, f: impl FnOnce(&mut Session<'_, '_, C>) -> R) -> R {
        self.heap.mutator().scope(|scope| {
            f(&mut Session {
                scope,
                env: self.env.handle(),
                main: self.main.handle(),
                oom: self.oom.handle(),
                limits: self.limits,
                metas: &mut self.metas,
            })
        })
    }
}

/// 最後の保護が解放されるまで、値とそこから到達可能なオブジェクトを維持する。
pub struct SavedValue(Persistent<Value>);

pub struct Session<'a, 's, C> {
    scope: &'a mut Scope<'s, C>,
    env: GcRef,
    main: GcRef,
    oom: GcRef,
    limits: Limits,
    metas: &'a mut Metatables,
}

fn table_handle(value: Value) -> VmResult<GcRef> {
    match value {
        Value::Table(h) => Ok(h),
        _ => Err(VmError::message("table expected")),
    }
}

fn thread_handle(value: Value) -> VmResult<GcRef> {
    match value {
        Value::Thread(h) => Ok(h),
        _ => Err(VmError::message("thread expected")),
    }
}

impl<C: Collector> Session<'_, '_, C> {
    fn validate(&self, value: Value) -> VmResult<()> {
        match value {
            Value::Function(h) => {
                self.scope.read::<Function>(h)?;
            }
            Value::Thread(h) => {
                self.scope.read::<Thread>(h)?;
            }
            Value::Userdata(_) => return Err(VmError::message("unsupported userdata")),
            _ => value.validate(self.scope)?,
        }
        Ok(())
    }

    fn protect(&mut self, value: Value) -> VmResult<Value> {
        self.validate(value)?;
        if let Some(h) = value.handle() {
            self.scope.add_roots(&[h])?;
        }
        Ok(value)
    }

    pub fn save(&mut self, value: Value) -> VmResult<SavedValue> {
        self.validate(value)?;
        let root = self.scope.alloc(value)?;
        Ok(SavedValue(self.scope.persist(root)?))
    }

    pub fn restore(&mut self, saved: &SavedValue) -> VmResult<Value> {
        let root = self.scope.restore(&saved.0)?;
        Ok(*self.scope.get(root)?)
    }

    pub fn collect(&mut self) -> VmResult<()> {
        Ok(self.scope.collect()?)
    }

    pub fn string(&mut self, bytes: impl AsRef<[u8]>) -> VmResult<Value> {
        let bytes = bytes.as_ref();
        if bytes.len() > self.limits.max_bytes {
            return Err(VmError::limit("string bytes"));
        }
        Ok(Value::String(
            self.scope.alloc(LuaString::new(bytes))?.handle(),
        ))
    }

    pub fn bytes(&self, value: Value) -> VmResult<&[u8]> {
        let Value::String(h) = value else {
            return Err(VmError::message("string expected"));
        };
        Ok(self.scope.read::<LuaString>(h)?.bytes())
    }

    pub fn table(&mut self) -> VmResult<Value> {
        Ok(Value::Table(self.scope.alloc(Table::new(0, 0)?)?.handle()))
    }

    pub fn raw_get(&mut self, table: Value, key: Value) -> VmResult<Value> {
        self.validate(key)?;
        let value = self
            .scope
            .read::<Table>(table_handle(table)?)?
            .get(self.scope, key)?;
        self.protect(value)
    }

    pub fn raw_set(&mut self, table: Value, key: Value, value: Value) -> VmResult<()> {
        self.validate(key)?;
        self.validate(value)?;
        Ok(Table::set(self.scope, table_handle(table)?, key, value)?)
    }

    pub fn set_metatable(&mut self, table: Value, mt: Option<Value>) -> VmResult<()> {
        Ok(Table::set_metatable(
            self.scope,
            table_handle(table)?,
            mt.map(table_handle).transpose()?,
        )?)
    }

    pub fn set_type_metatable(&mut self, kind: ValueType, mt: Option<Value>) -> VmResult<()> {
        self.metas
            .set_type(self.scope, kind, mt.map(table_handle).transpose()?)
    }

    pub fn global(&mut self, name: &[u8]) -> VmResult<Value> {
        self.protect(self.scope.read::<Table>(self.env)?.get_bytes(name))
    }

    pub fn set_global(&mut self, name: &[u8], value: Value) -> VmResult<()> {
        self.protect(value)?;
        let key = self.string(name)?;
        self.raw_set(Value::Table(self.env), key, value)
    }

    pub fn native(&mut self, callback: host::Native) -> VmResult<Value> {
        Ok(Value::Function(
            self.scope.alloc(Function::Native(callback))?.handle(),
        ))
    }

    pub fn load(&mut self, chunk: &VerifiedChunk) -> VmResult<Value> {
        let value = self
            .scope
            .scope(|s| code::load(s, chunk, Value::Table(self.env), self.limits.max_bytes))?;
        self.protect(value)
    }

    fn arguments(&self, args: &[Value]) -> VmResult<()> {
        if args.len() > self.limits.max_stack {
            return Err(VmError::limit("arguments"));
        }
        for &value in args {
            self.validate(value)?;
        }
        Ok(())
    }

    pub fn execute(&mut self, chunk: &VerifiedChunk, args: &[Value]) -> VmResult<Vec<Value>> {
        self.arguments(args)?;
        // 実行専用のクロージャと引数は、この呼び出しの後まで一時ルートに残さない。
        let function = self.scope.scope(|s| {
            for handle in args.iter().filter_map(|v| v.handle()) {
                s.add_roots(&[handle])?;
            }
            code::load(s, chunk, Value::Table(self.env), self.limits.max_bytes)
        })?;
        self.call(function, args)
    }

    pub fn call(&mut self, function: Value, args: &[Value]) -> VmResult<Vec<Value>> {
        self.validate(function)?;
        self.arguments(args)?;
        match self.run(self.main, Start::Main(function, args.to_vec()))? {
            Outcome::Returned(values) => Ok(values),
            Outcome::Yielded(_) => unreachable!("main thread is not yieldable"),
        }
    }

    pub fn create_thread(&mut self, function: Value) -> VmResult<Value> {
        self.validate(function)?;
        if !matches!(function, Value::Function(_)) {
            return Err(VmError::message("function expected"));
        }
        Ok(Value::Thread(
            self.scope.alloc(Thread::new(function))?.handle(),
        ))
    }

    pub fn status(&self, thread: Value) -> VmResult<Status> {
        Ok(self
            .scope
            .read::<Thread>(thread_handle(thread)?)?
            .status
            .get())
    }

    pub fn resume(&mut self, thread: Value, args: &[Value]) -> VmResult<Outcome> {
        self.arguments(args)?;
        self.run(thread_handle(thread)?, Start::Resume(args.to_vec()))
    }

    pub fn close(&mut self, thread: Value) -> VmResult<()> {
        self.run(thread_handle(thread)?, Start::Close).map(drop)
    }

    fn run(&mut self, thread: GcRef, start: Start) -> VmResult<Outcome> {
        let result = thread::run(
            self.scope,
            self.metas,
            self.limits,
            self.main,
            self.oom,
            thread,
            start,
        );
        match &result {
            Ok(Outcome::Returned(values) | Outcome::Yielded(values)) => {
                for &value in values {
                    self.protect(value)?;
                }
            }
            Err(error) => {
                if let Some(value) = error.value() {
                    self.protect(value)?;
                }
            }
        }
        result
    }
}

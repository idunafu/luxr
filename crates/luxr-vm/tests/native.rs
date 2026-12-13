use luxr_bytecode::Count::{Fixed, Open};
use luxr_bytecode::Instruction::*;
use luxr_bytecode::{Capture, ConstId, Constant, Pc, Proto, Reg as R, UpvalueId, verify};
use luxr_gc::{Collector, MarkSweep, StressMoving};
use luxr_host::{self as host, Context, Continuation, HostResult, Native, Outcome, Registry};
use luxr_runtime::Value::{self, Boolean, Float, Integer, Nil};
use luxr_vm::{Limits, Outcome::*, Status, Vm, VmResult};

#[test]
fn registration_is_per_vm_and_names_do_not_select_behavior() -> VmResult<()> {
    fn echo(ctx: &mut dyn Context) -> HostResult {
        assert_eq!(ctx.arg_count(), 2);
        assert!(ctx.saved().is_empty());
        assert_eq!(ctx.get(0)?, host::Value::Table);
        assert_eq!(ctx.get(1)?, host::Value::Integer(42));
        ctx.push_copy(0)?;
        ctx.push_string(b"\xff\0")?;
        ctx.push_nil()?;
        ctx.push_float(2.5)?;
        ctx.push_integer(1)?;
        ctx.push_boolean(ctx.is_main() && !ctx.is_yieldable())?;
        Ok(Outcome::Return(6))
    }
    // return _ENV.pcall({}, 42)
    let mut proto = Proto::new(
        3,
        vec![
            GetUp(R(0), UpvalueId(0)),
            GetField(R(0), R(0), ConstId(0)),
            NewTable(R(1), 0, 0),
            LoadK(R(2), ConstId(1)),
            Call(R(0), Fixed(2), Open),
            Return(R(0), Open),
        ],
    );
    proto.constants = vec![Constant::String(b"pcall".to_vec()), Constant::Integer(42)];
    proto.captures.push(Capture::Env);
    let chunk = verify(proto).unwrap();
    Vm::new(StressMoving::default())?.scope(|cx| -> VmResult<()> {
        cx.register(b"pcall", echo)?;
        cx.register(b"\0\xff", host::pcall)?;
        cx.collect()?;
        let values = cx.execute(&chunk, &[])?;
        assert!(matches!(values[0], Value::Table(_)));
        assert_eq!(cx.bytes(values[1])?, b"\xff\0");
        assert_eq!(values[2..], [Nil, Float(2.5), Integer(1), Boolean(true)]);
        let protected = cx.global(b"\0\xff")?;
        let error = cx.native(host::error)?;
        assert_eq!(
            cx.call(protected, &[error, values[0]])?,
            [Boolean(false), values[0]]
        );
        Ok(())
    })?;
    Vm::new(MarkSweep::manual())?.scope(|cx| {
        assert_eq!(cx.global(b"pcall")?, Nil);
        Ok(())
    })
}

fn suspend_twice(collector: impl Collector) -> VmResult<()> {
    fn outer(ctx: &mut dyn Context) -> HostResult {
        let first = ctx.push_string(b"first\xff")?;
        Ok(Outcome::Call {
            function: 0,
            args: 1..ctx.arg_count(),
            then: Continuation {
                callback: after_child,
                saved: first..first + 1,
            },
            yieldable: true,
        })
    }
    fn after_child(ctx: &mut dyn Context) -> HostResult {
        assert_eq!(ctx.arg_count(), 2);
        assert_eq!(ctx.get(0)?, host::Value::Nil);
        assert_eq!(ctx.get(1)?, host::Value::Integer(99));
        let second = ctx.push_string(b"second\0")?;
        assert_eq!(
            ctx.get(ctx.saved().start)?,
            host::Value::String(b"first\xff")
        );
        Ok(Outcome::Yield {
            values: ctx.saved(),
            then: Some(Continuation {
                callback: after_yield,
                saved: second..second + 1,
            }),
        })
    }
    fn after_yield(ctx: &mut dyn Context) -> HostResult {
        assert_eq!(ctx.arg_count(), 1);
        assert_eq!(ctx.saved(), 1..2);
        ctx.push_copy(ctx.saved().start)?;
        ctx.push_copy(0)?;
        Ok(Outcome::Return(2))
    }
    // function (pause) return pause(42) end
    let mut child = Proto::new(
        2,
        vec![
            LoadK(R(1), ConstId(0)),
            Call(R(0), Fixed(1), Open),
            Return(R(0), Open),
        ],
    );
    child.params = 1;
    child.constants.push(Constant::Integer(42));
    let child = verify(child).unwrap();
    let mut vm = Vm::new(collector)?;
    let suspended = vm.scope(|cx| {
        let entry = cx.native(outer)?;
        let thread = cx.create_thread(entry)?;
        let f = cx.load(&child)?;
        let pause = cx.native(host::yield_now)?;
        let Yielded(first) = cx.resume(thread, &[f, pause])? else {
            panic!()
        };
        assert_eq!(first, [Integer(42)]);
        cx.save(thread)
    })?;
    // セッションの一時ルートを外す。各中断中、文字列はホスト継続だけが保持する。
    vm.scope(|cx| -> VmResult<()> {
        cx.collect()?;
        let thread = cx.restore(&suspended)?;
        let Yielded(second) = cx.resume(thread, &[Nil, Integer(99)])? else {
            panic!()
        };
        assert_eq!(cx.bytes(second[0])?, b"first\xff");
        Ok(())
    })?;
    vm.scope(|cx| {
        cx.collect()?;
        let thread = cx.restore(&suspended)?;
        let Returned(values) = cx.resume(thread, &[Boolean(true)])? else {
            panic!()
        };
        assert_eq!(cx.bytes(values[0])?, b"second\0");
        assert_eq!(values[1..], [Boolean(true)]);
        Ok(())
    })
}

#[test]
fn saved_slots_survive_child_yield_and_host_yield() -> VmResult<()> {
    suspend_twice(MarkSweep::manual())?;
    suspend_twice(StressMoving::default())
}

#[test]
fn protected_error_restores_yield_permission() -> VmResult<()> {
    fn barrier(ctx: &mut dyn Context) -> HostResult {
        Ok(Outcome::Call {
            function: 0,
            args: 1..ctx.arg_count(),
            then: Continuation {
                callback: |ctx| Ok(Outcome::Return(ctx.arg_count())),
                saved: 0..0,
            },
            yieldable: false,
        })
    }
    // function (can, pause) if not can() then pause() end end
    let mut nested = Proto::new(
        2,
        vec![
            Call(R(0), Fixed(0), Fixed(1)),
            JmpTrue(R(0), Pc(3)),
            Call(R(1), Fixed(0), Fixed(0)),
            Return(R(0), Fixed(0)),
        ],
    );
    nested.params = 2;
    // local ok, err = pcall(barrier, nested, can, pause)
    // return ok, err, can()
    let mut caller = Proto::new(
        5,
        vec![
            Call(R(0), Fixed(4), Fixed(2)),
            Move(R(2), R(3)),
            Call(R(2), Fixed(0), Fixed(1)),
            Return(R(0), Fixed(3)),
        ],
    );
    caller.params = 5;
    Vm::new(StressMoving::default())?.scope(|cx| {
        let entry = cx.load(&verify(caller).unwrap())?;
        let thread = cx.create_thread(entry)?;
        let protected = cx.native(host::pcall)?;
        let pause = cx.native(host::yield_now)?;
        let args = [
            protected,
            cx.native(barrier)?,
            cx.load(&verify(nested).unwrap())?,
            cx.native(host::isyieldable)?,
            pause,
        ];
        let Returned(values) = cx.resume(thread, &args)? else {
            panic!()
        };
        assert!(matches!(
            &values[..],
            [Boolean(false), Value::String(_), Boolean(true)]
        ));

        let thread = cx.create_thread(protected)?;
        let Yielded(values) = cx.resume(thread, &[pause, Nil])? else {
            panic!()
        };
        assert_eq!(values, [Nil]);
        let Returned(values) = cx.resume(thread, &[Integer(42), Nil])? else {
            panic!()
        };
        assert_eq!(values, [Boolean(true), Integer(42), Nil]);
        Ok(())
    })
}

#[test]
fn protected_calls_preserve_error_values_until_the_handler_returns() -> VmResult<()> {
    fn handle(ctx: &mut dyn Context) -> HostResult {
        assert_eq!(ctx.arg_count(), 1);
        assert_eq!(ctx.get(0)?, host::Value::Nil);
        ctx.push_boolean(false)?;
        ctx.push_integer(2)?;
        Ok(Outcome::Return(2))
    }
    Vm::new(StressMoving::default())?.scope(|cx| {
        let pcall = cx.native(host::pcall)?;
        let xpcall = cx.native(host::xpcall)?;
        let error = cx.native(host::error)?;
        let handler = cx.native(handle)?;
        let values = cx.call(xpcall, &[error, handler, Nil])?;
        assert_eq!(values, [Boolean(false), Boolean(false)]);
        let values = cx.call(pcall, &[error, Nil])?;
        assert_eq!(values[0], Boolean(false));
        assert_eq!(cx.bytes(values[1])?, b"<no error object>");
        assert!(cx.call(xpcall, &[error, Nil]).is_err());
        assert!(cx.call(pcall, &[]).is_err());
        Ok(())
    })
}

#[test]
fn host_allocation_failure_bypasses_the_message_handler() -> VmResult<()> {
    use luxr_gc::{GcRef, HandleError, ObjectStore};
    use std::cell::Cell;

    // 次の割り当てだけを失敗させる。エラーオブジェクトの生成は成功する。
    struct FailNext<'a>(&'a Cell<bool>);
    impl Collector for FailNext<'_> {
        fn should_collect(&mut self, _: usize) -> bool {
            self.0.get()
        }

        fn collect(&mut self, store: &mut ObjectStore, roots: &[GcRef]) -> Result<(), HandleError> {
            if self.0.replace(false) {
                return Err(HandleError::AllocationFailed);
            }
            MarkSweep::manual().collect(store, roots)
        }
    }
    let fail = Cell::new(false);
    Vm::new(FailNext(&fail))?.scope(|cx| {
        let xpcall = cx.native(host::xpcall)?;
        let allocate = cx.native(|ctx| {
            ctx.push_string(b"result")?;
            Ok(Outcome::Return(1))
        })?;
        let handler = cx.native(|_| panic!("unexpected message handler"))?;
        fail.set(true);
        assert!(cx.call(allocate, &[]).unwrap_err().is_memory_error());
        fail.set(true);
        let values = cx.call(xpcall, &[allocate, handler])?;
        assert!(matches!(&values[..], [Boolean(false), Value::String(_)]));
        Ok(())
    })
}

#[test]
fn coroutine_requests_report_the_actual_running_thread() -> VmResult<()> {
    Vm::new(StressMoving::default())?.scope(|cx| {
        let running = cx.native(host::running)?;
        let resume = cx.native(host::resume)?;
        let close = cx.native(host::close)?;
        let main = cx.call(running, &[])?;
        assert!(matches!(&main[..], [Value::Thread(_), Boolean(true)]));
        let child = cx.create_thread(running)?;
        assert_eq!(
            cx.call(resume, &[child])?,
            [Boolean(true), child, Boolean(false)]
        );
        assert_eq!(cx.call(resume, &[child])?[0], Boolean(false));

        let pause = cx.native(host::yield_now)?;
        let child = cx.create_thread(pause)?;
        assert_eq!(cx.call(resume, &[child, Nil])?, [Boolean(true), Nil]);
        assert_eq!(cx.status(child)?, Status::Suspended);
        assert_eq!(cx.call(close, &[child])?, [Boolean(true)]);
        assert_eq!(cx.status(child)?, Status::Returned);
        assert!(cx.call(close, &[Nil]).is_err());
        assert!(cx.call(resume, &[]).is_err());
        Ok(())
    })
}

#[test]
fn malformed_slots_and_excessive_allocations_are_errors() -> VmResult<()> {
    let invalid: &[(Native, &str)] = &[
        (
            |_| Ok(Outcome::Return(usize::MAX)),
            "invalid host result count",
        ),
        (|_| Ok(Outcome::Raise(usize::MAX)), "invalid host slot"),
        (
            |ctx| {
                Ok(Outcome::Yield {
                    values: ctx.arg_count()..0,
                    then: None,
                })
            },
            "invalid host slot range",
        ),
        (
            |_| {
                Ok(Outcome::Call {
                    function: 0,
                    args: 0..0,
                    then: Continuation {
                        callback: host::running,
                        saved: 0..usize::MAX,
                    },
                    yieldable: true,
                })
            },
            "invalid host slot range",
        ),
        (
            |ctx| {
                ctx.push_copy(usize::MAX)?;
                Ok(Outcome::Return(1))
            },
            "invalid host slot",
        ),
        (
            |ctx| {
                // コールバックが失敗を無視しても VM 側の上限は有効。
                let _ = ctx.push_string(&[0; 65]);
                Ok(Outcome::Return(0))
            },
            "string length limit",
        ),
        (
            |ctx| {
                for _ in 0..32 {
                    ctx.push_nil()?;
                }
                Ok(Outcome::Return(0))
            },
            "host slots limit",
        ),
    ];
    let limits = Limits {
        max_stack: 32,
        max_bytes: 64,
        ..Limits::default()
    };
    Vm::with_limits(StressMoving::default(), limits)?.scope(|cx| {
        for &(callback, expected) in invalid {
            let f = cx.native(callback)?;
            let error = cx.call(f, &[Nil]).unwrap_err();
            assert!(error.to_string().contains(expected), "{error}");
        }
        let can = cx.native(host::isyieldable)?;
        assert_eq!(cx.call(can, &[])?, [Boolean(false)]);
        Ok(())
    })
}

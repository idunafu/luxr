//! docs/vm.md の中断点、保護境界、明示終了を検証済みの命令で再現する。

use luxr_bytecode::Count::{Fixed, Open};
use luxr_bytecode::Instruction::*;
use luxr_bytecode::{
    BinaryOp, Capture, ConstId as K, Constant, Pc, Proto, Reg as R, UpvalueId as U, verify,
};
use luxr_gc::{Collector, MarkSweep, StressMoving};
use luxr_vm::Value::{Boolean, Integer, Nil};
use luxr_vm::{Outcome, Session, Status, Value, Vm, VmResult, host};

fn name(text: &str) -> Constant {
    Constant::String(text.as_bytes().to_vec())
}

fn method<C: Collector>(cx: &mut Session<C>, key: &[u8], f: Value) -> VmResult<Value> {
    let t = cx.table()?;
    let mt = cx.table()?;
    let key = cx.string(key)?;
    cx.raw_set(mt, key, f)?;
    cx.set_metatable(t, Some(mt))?;
    Ok(t)
}

// reads / closes を増やし、指定した文字列で中断するメタメソッド。
fn pause<C: Collector>(cx: &mut Session<C>, count: &str, message: &str) -> VmResult<Value> {
    let mut p = Proto::new(
        4,
        vec![
            GetUp(R(0), U(0)),
            GetField(R(1), R(0), K(0)),
            LoadK(R(2), K(1)),
            Binary(BinaryOp::Add, R(1), R(1), R(2)),
            SetField(R(0), K(0), R(1)),
            GetField(R(2), R(0), K(2)),
            LoadK(R(3), K(3)),
            TailCall(R(2), Fixed(1)),
        ],
    );
    p.captures = vec![Capture::Env];
    p.constants = vec![
        name(count),
        Constant::Integer(1),
        name("yield"),
        name(message),
    ];
    cx.set_global(count.as_bytes(), Integer(0))?;
    cx.load(&verify(p).unwrap())
}

fn twice<C: Collector>(collector: C) -> VmResult<()> {
    let mut vm = Vm::new(collector)?;
    let initial = vm.heap().len();
    let saved = vm.scope(|cx| -> VmResult<_> {
        let mut run = Proto::new(
            6,
            vec![
                Move(R(3), R(2)),
                Tbc(R(3)),
                GetField(R(4), R(0), K(0)),
                JmpTrue(R(4), Pc(6)),
                Move(R(4), R(1)),
                Call(R(4), Fixed(0), Fixed(1)),
                Move(R(5), R(1)),
                Call(R(5), Fixed(0), Open),
                Return(R(4), Open),
            ],
        );
        run.params = 3;
        run.constants.push(name("k"));
        let mut f = Proto::new(
            6,
            vec![
                GetUp(R(0), U(0)),
                GetField(R(1), R(0), K(0)),
                LoadK(R(2), K(1)),
                Binary(BinaryOp::Add, R(1), R(1), R(2)),
                SetField(R(0), K(0), R(1)),
                NewTable(R(3), 0, 1),
                SetField(R(3), K(2), R(1)),
                LoadK(R(5), K(3)),
                Return(R(3), Fixed(3)),
            ],
        );
        f.constants = vec![
            name("calls"),
            Constant::Integer(1),
            name("n"),
            Constant::Integer(20),
        ];
        f.captures = vec![Capture::Env];
        let f = cx.load(&verify(f).unwrap())?;
        let run = cx.load(&verify(run).unwrap())?;
        let y = cx.native(host::yield_now)?;
        cx.set_global(b"yield", y)?;
        cx.set_global(b"calls", Integer(0))?;
        let index = pause(cx, "reads", "index")?;
        let close = pause(cx, "closes", "close")?;
        let t = method(cx, b"__index", index)?;
        let g = method(cx, b"__close", close)?;
        let co = cx.create_thread(run)?;
        assert_eq!(cx.status(co)?, Status::New);
        let Outcome::Yielded(v) = cx.resume(co, &[t, f, g])? else {
            panic!()
        };
        assert_eq!(cx.bytes(v[0])?, b"index");
        assert_eq!(cx.global(b"calls")?, Integer(0));
        cx.save(co)
    })?;
    vm.scope(|cx| -> VmResult<_> {
        cx.collect()?;
        let co = cx.restore(&saved)?;
        assert_eq!(cx.status(co)?, Status::Suspended);
        let Outcome::Yielded(v) = cx.resume(co, &[Boolean(false)])? else {
            panic!()
        };
        assert_eq!(cx.bytes(v[0])?, b"close");
        assert_eq!(cx.global(b"calls")?, Integer(2));
        assert_eq!(cx.status(co)?, Status::Suspended);
        Ok(())
    })?;
    vm.scope(|cx| -> VmResult<_> {
        cx.collect()?;
        let co = cx.restore(&saved)?;
        let Outcome::Returned(v) = cx.resume(co, &[])? else {
            panic!()
        };
        assert_eq!(&v[2..], &[Nil, Integer(20)]);
        cx.collect()?;
        let n = cx.string("n")?;
        assert_eq!(cx.raw_get(v[0], n)?, Integer(1));
        assert_eq!(cx.raw_get(v[1], n)?, Integer(2));
        for key in ["reads", "closes"] {
            assert_eq!(cx.global(key.as_bytes())?, Integer(1));
        }
        assert_eq!(cx.status(co)?, Status::Returned);
        assert!(cx.resume(co, &[]).is_err());
        Ok(())
    })?;
    drop(saved);
    vm.scope(|cx| -> VmResult<_> {
        for key in ["yield", "reads", "calls", "closes"] {
            cx.set_global(key.as_bytes(), Nil)?;
        }
        Ok(())
    })?;
    vm.scope(|cx| cx.collect())?;
    assert_eq!(vm.heap().len(), initial);
    Ok(())
}

#[test]
fn return_survives_yields_in_index_and_close_and_releases_the_graph() -> VmResult<()> {
    twice(StressMoving::default())?;
    twice(MarkSweep::manual())
}

fn guarded(cx: &mut Session<StressMoving>) -> VmResult<Value> {
    let mut p = Proto::new(
        4,
        vec![
            Tbc(R(0)),
            Tbc(R(1)),
            Call(R(2), Fixed(1), Fixed(0)),
            Return(R(0), Fixed(0)),
        ],
    );
    p.params = 4;
    cx.load(&verify(p).unwrap())
}

// 記録順と各 __close が受け取ったエラーを環境に残す。
fn guard(cx: &mut Session<StressMoving>, id: &str, fail: bool) -> VmResult<Value> {
    let mut p = Proto::new(
        6,
        vec![
            GetUp(R(2), U(0)),
            SetField(R(2), K(0), R(1)),
            GetField(R(3), R(2), K(1)),
            LoadK(R(4), K(0)),
            Binary(BinaryOp::Concat, R(3), R(3), R(4)),
            SetField(R(2), K(1), R(3)),
        ],
    );
    if fail {
        p.code
            .extend([GetField(R(3), R(2), K(2)), TailCall(R(3), Fixed(1))]);
    } else {
        p.code.push(Return(R(0), Fixed(0)));
    }
    p.params = 2;
    p.captures = vec![Capture::Env];
    p.constants = vec![name(id), name("order"), name("error")];
    let method_value = cx.load(&verify(p).unwrap())?;
    method(cx, b"__close", method_value)
}

#[test]
fn failed_thread_retains_guards_until_close_and_replaces_the_error() -> VmResult<()> {
    let mut vm = Vm::new(StressMoving::default())?;
    let saved = vm.scope(|cx| -> VmResult<_> {
        let empty = cx.string("")?;
        cx.set_global(b"order", empty)?;
        let err = cx.native(host::error)?;
        cx.set_global(b"error", err)?;
        let f = guarded(cx)?;
        let co = cx.create_thread(f)?;
        let args = [
            guard(cx, "a", false)?,
            guard(cx, "b", true)?,
            err,
            cx.table()?,
        ];
        assert_eq!(cx.resume(co, &args).unwrap_err().value(), Some(args[3]));
        assert_eq!(cx.status(co)?, Status::Failed);
        assert_eq!(cx.global(b"order")?, empty);
        cx.save(co)
    })?;
    vm.scope(|cx| {
        cx.collect()?;
        let co = cx.restore(&saved)?;
        let error = cx.close(co).unwrap_err().value().unwrap();
        assert_eq!(cx.bytes(error)?, b"b");
        assert_eq!(cx.global(b"a")?, error);
        assert!(matches!(cx.global(b"b")?, Value::Table(_)));
        let order = cx.global(b"order")?;
        assert_eq!(cx.bytes(order)?, b"ba");
        cx.close(co)?;
        assert_eq!(cx.global(b"order")?, order);
        assert_eq!(cx.status(co)?, Status::Returned);
        Ok(())
    })
}

#[test]
fn closing_self_bypasses_pcall_and_cancels_the_rest_of_the_body() -> VmResult<()> {
    Vm::new(StressMoving::default())?.scope(|cx| {
        let empty = cx.string("")?;
        cx.set_global(b"order", empty)?;
        let close = cx.native(host::close)?;
        let pcall = cx.native(host::pcall)?;
        let f = guarded(cx)?;
        let co = cx.create_thread(pcall)?;
        let args = [f, guard(cx, "a", false)?, guard(cx, "b", false)?, close, co];
        assert_eq!(cx.resume(co, &args)?, Outcome::Returned(vec![]));
        let order = cx.global(b"order")?;
        assert_eq!(cx.bytes(order)?, b"ba");
        assert!(cx.call(close, &[]).is_err());
        Ok(())
    })
}

#[test]
fn xpcall_transforms_errors_before_each_remaining_close() -> VmResult<()> {
    fn plus_one(ctx: &mut dyn host::Context) -> host::HostResult {
        assert!(!ctx.is_yieldable());
        match ctx.get(0)? {
            host::Value::Integer(i) => ctx.push_integer(i + 1)?,
            host::Value::String(b"b") => ctx.push_integer(99)?,
            _ => panic!(),
        };
        Ok(host::Outcome::Return(1))
    }
    Vm::new(StressMoving::default())?.scope(|cx| {
        let empty = cx.string("")?;
        cx.set_global(b"order", empty)?;
        let err = cx.native(host::error)?;
        cx.set_global(b"error", err)?;
        let xpcall = cx.native(host::xpcall)?;
        let co = cx.create_thread(xpcall)?;
        let args = [
            guarded(cx)?,
            cx.native(plus_one)?,
            guard(cx, "a", false)?,
            guard(cx, "b", true)?,
            err,
            Integer(41),
        ];
        assert_eq!(
            cx.resume(co, &args)?,
            Outcome::Returned(vec![Boolean(false), Integer(99)])
        );
        assert_eq!(cx.global(b"b")?, Integer(42));
        assert_eq!(cx.global(b"a")?, Integer(99));
        let order = cx.global(b"order")?;
        assert_eq!(cx.bytes(order)?, b"ba");
        Ok(())
    })
}

#[test]
fn close_instruction_only_finishes_the_requested_suffix() -> VmResult<()> {
    Vm::new(StressMoving::default())?.scope(|cx| {
        let pause = cx.native(host::yield_now)?;
        let a = method(cx, b"__close", pause)?;
        let b = method(cx, b"__close", pause)?;
        let mut p = Proto::new(
            2,
            vec![
                Tbc(R(0)),
                Tbc(R(1)),
                Close(R(1)),
                Clear(R(1), 1),
                Return(R(1), Fixed(1)),
            ],
        );
        p.params = 2;
        let f = cx.load(&verify(p).unwrap())?;
        let co = cx.create_thread(f)?;
        assert_eq!(cx.resume(co, &[a, b])?, Outcome::Yielded(vec![b, Nil]));
        cx.collect()?;
        assert_eq!(cx.resume(co, &[])?, Outcome::Yielded(vec![a, Nil]));
        cx.collect()?;
        assert_eq!(cx.resume(co, &[])?, Outcome::Returned(vec![Nil]));
        // 明示 close では次の guard が中断しようとするとエラーになる。
        let co = cx.create_thread(f)?;
        assert_eq!(cx.resume(co, &[a, b])?, Outcome::Yielded(vec![b, Nil]));
        assert!(cx.close(co).is_err());
        assert_eq!(cx.status(co)?, Status::Returned);
        let co = cx.create_thread(f)?;
        assert_eq!(
            cx.resume(co, &[Boolean(false), Nil])?,
            Outcome::Returned(vec![Nil])
        );
        assert!(cx.call(f, &[Integer(42), Nil]).is_err());
        Ok(())
    })
}

#[test]
fn protected_unwind_drops_only_host_boundaries_inside_the_protected_call() -> VmResult<()> {
    fn barrier(ctx: &mut dyn host::Context) -> host::HostResult {
        Ok(host::Outcome::Call {
            function: 0,
            args: 1..ctx.arg_count(),
            yieldable: false,
            then: host::Continuation {
                callback: |ctx| Ok(host::Outcome::Return(ctx.arg_count())),
                saved: 0..0,
            },
        })
    }
    Vm::new(StressMoving::default())?.scope(|cx| {
        let pause = cx.native(host::yield_now)?;
        let g = method(cx, b"__close", pause)?;
        let f = guarded(cx)?;
        let handler = cx.native(host::pcall)?;
        let barrier = cx.native(barrier)?;
        let error = cx.native(host::error)?;
        let co = cx.create_thread(handler)?;
        assert_eq!(
            cx.resume(co, &[barrier, f, g, Nil, error, Integer(42)])?,
            Outcome::Yielded(vec![g, Integer(42)])
        );
        cx.collect()?;
        assert_eq!(
            cx.resume(co, &[])?,
            Outcome::Returned(vec![Boolean(false), Integer(42)])
        );
        let co = cx.create_thread(barrier)?;
        let Outcome::Returned(v) = cx.resume(co, &[handler, f, g, Nil, error, Integer(42)])? else {
            panic!()
        };
        assert_eq!(v[0], Boolean(false));
        assert!(cx.bytes(v[1])?.starts_with(b"attempt to yield"));
        Ok(())
    })
}

#[test]
fn a_close_method_can_also_request_termination_of_its_own_thread() -> VmResult<()> {
    Vm::new(StressMoving::default())?.scope(|cx| {
        let self_close = cx.native(|ctx| Ok(host::Outcome::Close(ctx.push_current()?)))?;
        let guard = method(cx, b"__close", self_close)?;
        let f = guarded(cx)?;
        let co = cx.create_thread(f)?;
        assert_eq!(
            cx.resume(co, &[guard, Nil, self_close, Nil])?,
            Outcome::Returned(vec![])
        );
        assert_eq!(cx.status(co)?, Status::Returned);
        Ok(())
    })
}

#[test]
fn xpcall_retries_handler_errors_with_a_finite_budget() -> VmResult<()> {
    let limits = luxr_vm::Limits {
        max_frames: 8,
        ..Default::default()
    };
    Vm::with_limits(StressMoving::default(), limits)?.scope(|cx| {
        let err = cx.native(host::error)?;
        let xpcall = cx.native(host::xpcall)?;
        let handler = cx.native(|ctx| {
            if ctx.get(0)? == host::Value::Integer(1) {
                return Ok(host::Outcome::Raise(ctx.push_integer(37)?));
            }
            Ok(host::Outcome::Return(1))
        })?;
        assert_eq!(
            cx.call(xpcall, &[err, handler, Integer(1)])?,
            [Boolean(false), Integer(37)]
        );
        let result = cx.call(xpcall, &[err, err, Nil])?;
        assert_eq!(result[0], Boolean(false));
        assert_eq!(cx.bytes(result[1])?, b"error in error handling");
        Ok(())
    })
}

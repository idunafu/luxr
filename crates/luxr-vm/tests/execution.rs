use luxr_bytecode::Count::{Fixed, Open};
use luxr_bytecode::Instruction::*;
use luxr_bytecode::{
    BinaryOp, Capture, CompareOp, ConstId as K, Constant, Pc, Proto, ProtoId as P, Reg as R,
    UpvalueId as U, Vararg, verify,
};
use luxr_gc::{MarkSweep, StressMoving};
use luxr_vm::{
    Limits, Outcome, Status, Value,
    Value::{Boolean, Integer, Nil},
    Vm, VmResult, host,
};

#[test]
fn tail_calls_replace_the_frame_and_ordinary_recursion_obeys_the_limit() -> VmResult<()> {
    let mut countdown = Proto::new(
        4,
        vec![
            LoadK(R(2), K(0)),
            Compare(CompareOp::Eq, R(3), R(1), R(2)),
            JmpFalse(R(3), Pc(4)),
            Return(R(1), Fixed(1)),
            LoadK(R(2), K(1)),
            Binary(BinaryOp::Sub, R(2), R(1), R(2)),
            Move(R(1), R(0)),
            TailCall(R(0), Fixed(2)),
        ],
    );
    countdown.params = 2;
    countdown.constants = vec![Constant::Integer(0), Constant::Integer(1)];
    let tail = verify(countdown.clone()).unwrap();
    countdown.code.pop();
    countdown
        .code
        .extend([Call(R(0), Fixed(2), Open), Return(R(0), Open)]);
    let ordinary = verify(countdown).unwrap();
    let limits = Limits {
        max_frames: 2,
        max_stack: 8,
        ..Default::default()
    };
    Vm::with_limits(MarkSweep::manual(), limits)?.scope(|cx| {
        let f = cx.load(&tail)?;
        let n = if cfg!(miri) { 8 } else { 10_000 };
        assert_eq!(cx.call(f, &[f, Integer(n)])?, [Integer(0)]);
        let f = cx.load(&ordinary)?;
        assert!(
            cx.call(f, &[f, Integer(2)])
                .unwrap_err()
                .to_string()
                .contains("call frames")
        );
        assert_eq!(cx.call(f, &[f, Integer(1)])?, [Integer(0)]);
        Ok(())
    })
}

#[test]
fn a_self_referential_closure_is_reclaimed_when_its_last_root_expires() -> VmResult<()> {
    let mut body = Proto::new(1, vec![GetUp(R(0), U(0)), Return(R(0), Fixed(1))]);
    body.captures.push(Capture::Local(R(0)));
    let mut p = Proto::new(
        2,
        vec![
            NewCell(R(0), R(1)),
            Closure(R(1), P(0)),
            SetCell(R(0), R(1)),
            Clear(R(1), 1),
            GetCell(R(1), R(0)),
            Return(R(1), Fixed(1)),
        ],
    );
    p.children.push(body);
    let mut vm = Vm::new(StressMoving::default())?;
    let base = vm.heap().len();
    vm.scope(|cx| -> VmResult<_> {
        let f = cx.execute(&verify(p).unwrap(), &[])?[0];
        cx.collect()?;
        assert_eq!(cx.call(f, &[])?, [f]);
        Ok(())
    })?;
    vm.scope(|cx| cx.collect())?;
    assert_eq!(vm.heap().len(), base);
    Ok(())
}

#[test]
fn setlist_preserves_holes_and_jmpnil_does_not_branch_on_false() -> VmResult<()> {
    let mut p = Proto::new(
        3,
        vec![
            NewTable(R(0), 2, 0),
            LoadK(R(1), K(0)),
            Vararg(R(2), Open),
            SetList(R(0), 1, R(1), Open),
            LoadK(R(2), K(1)),
            GetTable(R(1), R(0), R(2)),
            JmpNil(R(1), Pc(8)),
            Return(R(0), Fixed(2)),
            Return(R(0), Fixed(1)),
        ],
    );
    p.constants = vec![Constant::Integer(42), Constant::Integer(2)];
    p.vararg = Vararg::Anonymous;
    let chunk = verify(p).unwrap();
    Vm::new(StressMoving::default())?.scope(|cx| {
        assert_eq!(cx.execute(&chunk, &[])?.len(), 1);
        let values = cx.execute(&chunk, &[Boolean(false), Nil, Integer(99), Nil])?;
        assert_eq!(values[1], Boolean(false));
        cx.collect()?;
        for (i, v) in [Integer(42), Boolean(false), Nil, Integer(99), Nil]
            .into_iter()
            .enumerate()
        {
            assert_eq!(cx.raw_get(values[0], Integer(i as i64 + 1))?, v);
        }
        Ok(())
    })
}

#[test]
fn waiting_parent_is_rooted_and_thread_limits_do_not_consume_the_child() -> VmResult<()> {
    // 親の最初のテーブルを、子の実行中は待機フレームだけが保持する。
    let mut p = Proto::new(
        5,
        vec![
            NewTable(R(2), 0, 0),
            Move(R(3), R(0)),
            Move(R(4), R(1)),
            Call(R(3), Fixed(1), Open),
            Return(R(2), Open),
        ],
    );
    p.params = 2;
    let parent = verify(p).unwrap();
    for max_threads in [1, 2] {
        let limits = Limits {
            max_threads,
            ..Limits::default()
        };
        Vm::with_limits(StressMoving::default(), limits)?.scope(|cx| -> VmResult<_> {
            let child = cx.native(|ctx| {
                ctx.push_string(b"child")?;
                Ok(host::Outcome::Return(1))
            })?;
            let child = cx.create_thread(child)?;
            let resume = cx.native(host::resume)?;
            let f = cx.load(&parent)?;
            let co = cx.create_thread(f)?;
            let Outcome::Returned(v) = cx.resume(co, &[resume, child])? else {
                panic!()
            };
            assert!(matches!(v[0], Value::Table(_)));
            assert_eq!(v[1], Boolean(max_threads == 2));
            if max_threads == 1 {
                assert_eq!(cx.status(child)?, Status::New);
                assert_eq!(cx.bytes(v[2])?, b"threads limit exceeded");
            } else {
                assert_eq!(cx.status(child)?, Status::Returned);
                assert_eq!(cx.bytes(v[2])?, b"child");
            }
            Ok(())
        })?;
    }
    Ok(())
}

#[test]
fn metatable_chains_have_distinct_call_and_index_limits() -> VmResult<()> {
    let mut get = Proto::new(2, vec![GetTable(R(0), R(0), R(1)), Return(R(0), Fixed(1))]);
    get.params = 2;
    let get = verify(get).unwrap();
    let mut set = Proto::new(3, vec![SetTable(R(0), R(1), R(2)), Return(R(0), Fixed(0))]);
    set.params = 3;
    let set = verify(set).unwrap();
    let limits = Limits {
        max_chain: 16,
        ..Limits::default()
    };
    Vm::with_limits(MarkSweep::manual(), limits)?.scope(|cx| {
        let call = cx.string("__call")?;
        let index = cx.string("__index")?;
        let newindex = cx.string("__newindex")?;
        let mut f = cx.native(|ctx| Ok(host::Outcome::Return(ctx.arg_count())))?;
        let target = cx.table()?;
        let mut proxy = target;
        for depth in 1..=16 {
            let mt = cx.table()?;
            cx.raw_set(mt, call, f)?;
            cx.raw_set(mt, index, proxy)?;
            cx.raw_set(mt, newindex, proxy)?;
            proxy = cx.table()?;
            cx.set_metatable(proxy, Some(mt))?;
            f = proxy;
            if depth == 15 {
                assert_eq!(cx.call(f, &[])?.len(), 15);
            }
        }
        assert!(cx.call(f, &[]).is_err());
        assert!(cx.execute(&get, &[proxy, Integer(1)]).is_err());
        assert!(cx.execute(&set, &[proxy, Integer(1), Nil]).is_err());
        cx.raw_set(target, Integer(1), Integer(2))?;
        assert_eq!(cx.execute(&get, &[proxy, Integer(1)])?, [Integer(2)]);
        cx.execute(&set, &[proxy, Integer(1), Integer(3)])?;
        assert_eq!(cx.raw_get(target, Integer(1))?, Integer(3));
        Ok(())
    })
}

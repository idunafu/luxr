//! 手書きの関数を組み合わせて、スタックの受け渡しと捕捉セルの寿命を検査する。

use luxr_bytecode::Count::{Fixed, Open};
use luxr_bytecode::Instruction::*;
use luxr_bytecode::{
    Capture, ConstId as K, Constant, Pc, Proto, ProtoId as P, Reg as R, UpvalueId as U, Vararg,
    verify,
};
use luxr_gc::{MarkSweep, StressMoving};
use luxr_runtime::Value::{Float, Integer, Nil};
use luxr_vm::{Limits, Outcome, Vm, VmResult, host};

#[test]
fn fixed_counts_touch_only_the_destination_even_at_the_frame_end() -> VmResult<()> {
    let mut child = Proto::new(3, vec![Return(R(0), Fixed(3))]);
    child.params = 2;
    let mut p = Proto::new(
        5,
        vec![
            Closure(R(0), P(0)),
            Call(R(0), Fixed(3), Fixed(1)),
            Closure(R(4), P(0)),
            Call(R(4), Fixed(0), Fixed(1)),
            Vararg(R(5), Fixed(0)),
            Return(R(0), Fixed(5)),
        ],
    );
    p.params = 5;
    p.vararg = Vararg::Anonymous;
    p.children.push(child);
    let chunk = verify(p).unwrap();
    let mut pad = Proto::new(
        257,
        vec![
            Closure(R(255), P(0)),
            Call(R(255), Fixed(1), Fixed(2)),
            Return(R(255), Fixed(2)),
        ],
    );
    pad.params = 257;
    pad.children
        .push(Proto::new(0, vec![Return(R(0), Fixed(0))]));
    let pad = verify(pad).unwrap();
    Vm::new(StressMoving::default())?.scope(|cx| {
        let values = cx.execute(
            &chunk,
            &[Nil, Integer(1), Integer(2), Integer(3), Integer(4)],
        )?;
        assert_eq!(
            values,
            [Integer(1), Integer(1), Integer(2), Integer(3), Nil]
        );
        assert_eq!(cx.execute(&pad, &[Integer(1); 257])?, [Nil, Nil]);
        Ok(())
    })
}

fn echo() -> Proto {
    let mut p = Proto::new(1, vec![Vararg(R(0), Open), Return(R(0), Open)]);
    p.vararg = Vararg::Anonymous;
    p
}

#[test]
fn anonymous_arguments_and_results_share_the_stack_limit() -> VmResult<()> {
    let chunk = verify(echo()).unwrap();
    let limits = Limits {
        max_stack: 4,
        ..Limits::default()
    };
    Vm::with_limits(StressMoving::default(), limits)?.scope(|cx| {
        let f = cx.load(&chunk)?;
        // 匿名引数を残したまま展開するため、2 個なら合計 4 スロット。
        let err = cx.call(f, &[Nil; 3]).unwrap_err();
        assert!(err.to_string().contains("stack limit"));
        assert_eq!(cx.call(f, &[Nil, Integer(4)])?, [Nil, Integer(4)]);
        Ok(())
    })
}

#[test]
fn open_results_include_the_fixed_prefix_and_keep_their_actual_width() -> VmResult<()> {
    // function(_, first, ...) return echo(first, echo(...)) end
    let mut p = Proto::new(
        4,
        vec![
            Closure(R(0), P(0)),
            Closure(R(2), P(0)),
            Vararg(R(3), Open),
            Call(R(2), Open, Open),
            TailCall(R(0), Open),
        ],
    );
    p.params = 2;
    p.vararg = Vararg::Anonymous;
    p.children.push(echo());
    let chunk = verify(p).unwrap();
    Vm::new(MarkSweep::manual())?.scope(|cx| {
        let f = cx.load(&chunk)?;
        assert_eq!(cx.call(f, &[Nil, Integer(9)])?, [Integer(9)]);
        let args = [Nil, Integer(9), Nil, Integer(42), Nil];
        assert_eq!(cx.call(f, &args)?, args[1..]);
        // レジスタ幅に丸めると、途中の値と末尾の nil が欠ける。
        let mut args = vec![Nil; usize::from(u16::MAX) + 4];
        args[usize::from(u16::MAX) + 2] = Integer(88);
        let results = cx.call(f, &args)?;
        assert_eq!(results.len(), args.len() - 1);
        assert_eq!(&results[results.len() - 2..], [Integer(88), Nil]);
        Ok(())
    })
}

#[test]
fn named_varargs_use_the_live_table_without_index_metamethods() -> VmResult<()> {
    // yield(args) の間に n、要素、メタテーブルを変更する。
    let mut p = Proto::new(
        4,
        vec![
            Move(R(2), R(0)),
            Move(R(3), R(1)),
            Call(R(2), Fixed(1), Fixed(0)),
            Vararg(R(2), Open),
            Return(R(2), Open),
        ],
    );
    p.params = 1;
    p.vararg = Vararg::Named(R(1));
    let chunk = verify(p).unwrap();
    Vm::new(StressMoving::default())?.scope(|cx| {
        let f = cx.load(&chunk)?;
        let thread = cx.create_thread(f)?;
        let pause = cx.native(host::yield_now)?;
        let first = cx.string([0, 255])?;
        let Outcome::Yielded(values) = cx.resume(thread, &[pause, first, Nil])? else {
            panic!("missing vararg table");
        };
        let args = values[0];
        let n = cx.string(b"n")?;
        assert_eq!(cx.raw_get(args, n)?, Integer(2));
        let mt = cx.table()?;
        let index = cx.string(b"__index")?;
        let fail = cx.native(host::error)?;
        cx.raw_set(mt, index, fail)?;
        cx.set_metatable(args, Some(mt))?;
        cx.raw_set(args, Integer(2), Integer(7))?;
        cx.raw_set(args, n, Integer(4))?;
        cx.collect()?;
        assert_eq!(
            cx.resume(thread, &[])?,
            Outcome::Returned(vec![first, Integer(7), Nil, Nil])
        );
        Ok(())
    })
}

#[test]
fn named_vararg_count_is_checked_before_expansion_or_padding() -> VmResult<()> {
    let mut p = Proto::new(
        4,
        vec![
            SetField(R(1), K(0), R(0)),
            Vararg(R(2), Fixed(2)),
            Return(R(2), Fixed(2)),
        ],
    );
    p.params = 1;
    p.vararg = Vararg::Named(R(1));
    p.constants.push(Constant::String(b"n".to_vec()));
    let fixed = verify(p.clone()).unwrap();
    p.code[1] = Vararg(R(2), Open);
    p.code[2] = Return(R(2), Open);
    let open = verify(p).unwrap();
    let limits = Limits {
        max_stack: 8,
        ..Limits::default()
    };
    Vm::with_limits(StressMoving::default(), limits)?.scope(|cx| {
        let f = cx.load(&fixed)?;
        let args = [Integer(1), Integer(7), Integer(8)];
        assert_eq!(cx.call(f, &args)?, [Integer(7), Nil]);
        assert_eq!(cx.call(f, &[Integer(0), Integer(7)])?, [Nil, Nil]);
        // Lua 5.5.1 は 2^30 未満の非負整数だけを受け付ける。
        let large = Integer((1 << 30) - 1);
        assert_eq!(cx.call(f, &[large, Integer(3)])?, [Integer(3), Nil]);
        for invalid in [Nil, Float(2.0), Integer(-1), Integer(1 << 30)] {
            let err = cx.call(f, &[invalid]).unwrap_err();
            assert!(err.to_string().contains("vararg table has no proper 'n'"));
        }
        let err = cx.execute(&open, &[large]).unwrap_err();
        assert!(err.to_string().contains("stack limit"));
        assert!(cx.execute(&open, &[Integer(0)])?.is_empty());
        Ok(())
    })
}

#[test]
fn siblings_and_grandchildren_keep_the_same_cell_across_returns_and_gc() -> VmResult<()> {
    let mut write = Proto::new(1, vec![SetUp(U(0), R(0)), Return(R(1), Fixed(0))]);
    write.params = 1;
    write.captures.push(Capture::Local(R(0)));
    let mut read = Proto::new(
        3,
        vec![
            GetUp(R(0), U(0)),
            GetUp(R(1), U(1)),
            GetField(R(1), R(1), K(0)),
            LoadK(R(2), K(1)),
            Return(R(0), Fixed(3)),
        ],
    );
    read.captures = vec![Capture::Upvalue(U(0)), Capture::Upvalue(U(1))];
    read.constants = vec![
        Constant::String(b"x".to_vec()),
        Constant::String(vec![255, 0]),
    ];
    let mut factory = Proto::new(1, vec![Closure(R(0), P(0)), Return(R(0), Fixed(1))]);
    factory.captures = vec![Capture::Local(R(0)), Capture::Upvalue(U(0))];
    factory.children.push(read);
    let mut p = Proto::new(
        3,
        vec![
            NewCell(R(0), R(0)),
            Closure(R(1), P(0)),
            Closure(R(2), P(1)),
            Call(R(2), Fixed(0), Fixed(1)),
            Return(R(1), Fixed(2)),
        ],
    );
    p.params = 1;
    p.captures.push(Capture::Env);
    p.children = vec![write, factory];
    let chunk = verify(p).unwrap();
    let mut vm = Vm::new(StressMoving::default())?;
    vm.scope(|cx| {
        let pair = cx.execute(&chunk, &[Integer(9)])?;
        cx.set_global(b"read", pair[1])?;
        cx.set_global(b"write", pair[0])
    })?;
    vm.scope(|cx| -> VmResult<()> {
        cx.collect()?;
        let read = cx.global(b"read")?;
        let write = cx.global(b"write")?;
        assert_eq!(cx.call(read, &[])?[0], Integer(9));
        cx.set_global(b"x", Integer(7))?;
        let value = cx.table()?;
        cx.call(write, &[value])?;
        cx.collect()?;
        let results = cx.call(read, &[])?;
        assert_eq!(results[..2], [value, Integer(7)]);
        assert_eq!(cx.bytes(results[2])?, [255, 0]);
        Ok(())
    })?;

    let limits = Limits {
        max_bytes: 1,
        ..Limits::default()
    };
    Vm::with_limits(MarkSweep::manual(), limits)?.scope(|cx| {
        let err = cx.load(&chunk).unwrap_err();
        assert!(err.to_string().contains("string bytes"));
        Ok(())
    })
}

#[test]
fn skipped_and_interrupted_loops_never_expose_internal_slots() -> VmResult<()> {
    let mut p = Proto::new(
        4,
        vec![
            NewCell(R(3), R(0)),
            ForPrep(R(0), Pc(4)),
            Jmp(Pc(4)),
            ForLoop(R(0), Pc(2)),
            Return(R(0), Fixed(4)),
        ],
    );
    p.params = 3;
    let chunk = verify(p).unwrap();
    Vm::new(StressMoving::default())?.scope(|cx| {
        let f = cx.load(&chunk)?;
        let one = Integer(1);
        assert_eq!(cx.call(f, &[Integer(2), one, one])?, [Nil; 4]);
        let limit = cx.string(b" 3 ")?;
        assert_eq!(cx.call(f, &[one, limit, one])?, [Nil, Nil, Nil, one]);
        assert!(cx.call(f, &[one, one, Float(-0.0)]).is_err());
        Ok(())
    })
}

#[test]
fn breaking_the_inner_loop_preserves_the_outer_loop_and_fresh_captures() -> VmResult<()> {
    let mut read = Proto::new(
        2,
        vec![GetUp(R(0), U(0)), LoadK(R(1), K(0)), Return(R(0), Fixed(2))],
    );
    read.captures.push(Capture::Local(R(8)));
    read.constants.push(Constant::String(b"shared".to_vec()));
    let mut p = Proto::new(
        11,
        vec![
            NewTable(R(10), 0, 0),
            ForPrep(R(0), Pc(13)),
            Move(R(4), R(3)),
            Move(R(5), R(3)),
            LoadK(R(6), K(0)),
            ForPrep(R(4), Pc(8)),
            Jmp(Pc(8)),
            ForLoop(R(4), Pc(6)),
            NewCell(R(8), R(3)),
            Closure(R(9), P(0)),
            SetTable(R(10), R(3), R(9)),
            Clear(R(8), 2),
            ForLoop(R(0), Pc(2)),
            Return(R(10), Fixed(1)),
        ],
    );
    p.params = 3;
    p.constants.push(Constant::Integer(1));
    p.children.push(read);
    let chunk = verify(p).unwrap();
    Vm::new(StressMoving::default())?.scope(|cx| {
        let top = i64::MAX;
        let values = cx.execute(&chunk, &[Integer(top - 2), Integer(top), Integer(1)])?;
        cx.collect()?;
        let mut shared = None;
        for i in top - 2..=top {
            let f = cx.raw_get(values[0], Integer(i))?;
            let results = cx.call(f, &[])?;
            assert_eq!(results[0], Integer(i));
            // 反復ごとにセルを作り、定数の文字列は同じコードからロードする。
            assert_eq!(results[1], *shared.get_or_insert(results[1]));
        }
        Ok(())
    })
}

//! 手書きの命令列で、組み込み演算とメタメソッドを呼ぶ場合の両方を検査する。

use luxr_bytecode::Count::{Fixed, Open};
use luxr_bytecode::Instruction::*;
use luxr_bytecode::{
    BinaryOp, CompareOp, ConstId as K, Constant, Instruction, Proto, Reg as R, UnaryOp, Vararg,
    VerifiedChunk, verify,
};
use luxr_gc::StressMoving;
use luxr_runtime::Value::{Boolean, Float, Integer, Nil};
use luxr_runtime::{Value, ValueType};
use luxr_vm::{Limits, Outcome, Session, Vm, VmResult, host};

fn expression(instruction: Instruction) -> VerifiedChunk {
    let mut p = Proto::new(3, vec![instruction, Return(R(0), Fixed(1))]);
    p.params = 3;
    verify(p).unwrap()
}

fn binary(op: BinaryOp) -> VerifiedChunk {
    expression(Binary(op, R(0), R(0), R(1)))
}

fn compare(op: CompareOp) -> VerifiedChunk {
    expression(Compare(op, R(0), R(0), R(1)))
}

fn unary(op: UnaryOp) -> VerifiedChunk {
    expression(Unary(op, R(0), R(0)))
}

fn fields(cx: &mut Session<'_, '_, StressMoving>, pairs: &[(&[u8], Value)]) -> VmResult<Value> {
    let table = cx.table()?;
    for &(name, value) in pairs {
        let key = cx.string(name)?;
        cx.raw_set(table, key, value)?;
    }
    Ok(table)
}

#[test]
fn numeric_instructions_preserve_types_and_do_not_round_large_integers() -> VmResult<()> {
    use BinaryOp::*;
    use CompareOp::*;
    let mut vm = Vm::new(StressMoving::default())?;
    vm.scope(|cx| {
        for (op, expected) in [
            (Add, Integer(-1)),
            (Sub, Integer(-5)),
            (Mul, Integer(-6)),
            (Div, Float(-1.5)),
            (FloorDiv, Integer(-2)),
            (Mod, Integer(1)),
            (Pow, Float(9.0)),
            (BitAnd, Integer(0)),
            (BitOr, Integer(-1)),
            (BitXor, Integer(-1)),
            (Shl, Integer(-12)),
            (Shr, Integer(i64::MAX >> 1)),
        ] {
            assert_eq!(
                cx.execute(&binary(op), &[Integer(-3), Integer(2)])?,
                [expected],
                "{op:?}"
            );
        }
        let min = Integer(i64::MIN);
        assert_eq!(cx.execute(&unary(UnaryOp::Neg), &[min])?, [min]);
        assert_eq!(
            cx.execute(&unary(UnaryOp::BitNot), &[Float(2.0)])?,
            [Integer(-3)]
        );
        assert_eq!(
            cx.execute(&unary(UnaryOp::Not), &[Integer(0)])?,
            [Boolean(false)]
        );
        assert_eq!(cx.execute(&unary(UnaryOp::Not), &[])?, [Boolean(true)]);
        let edge = [Integer(i64::MAX), Float(2f64.powi(63))];
        for op in [Eq, Ne, Lt, Le, Gt, Ge] {
            let chunk = compare(op);
            assert_eq!(
                cx.execute(&chunk, &edge)?,
                [Boolean(matches!(op, Ne | Lt | Le))]
            );
            assert_eq!(
                cx.execute(&chunk, &[Float(f64::NAN), Integer(1)])?,
                [Boolean(op == Ne)]
            );
        }
        Ok(())
    })
}

#[test]
fn strings_preserve_bytes_and_coerce_numbers_only_for_concatenation() -> VmResult<()> {
    let mut vm = Vm::new(StressMoving::default())?;
    vm.scope(|cx| {
        let x = cx.string([0xff, 0, 1])?;
        let y = cx.string([0xff, 0, 2])?;
        let z = cx.string([0xff, 0, 1])?;
        assert_eq!(
            cx.execute(&compare(CompareOp::Lt), &[x, y])?,
            [Boolean(true)]
        );
        assert_eq!(
            cx.execute(&compare(CompareOp::Eq), &[x, z])?,
            [Boolean(true)]
        );
        let concat = binary(BinaryOp::Concat);
        let value = cx.execute(&concat, &[x, Float(-0.0)])?[0];
        let value = cx.execute(&concat, &[Integer(42), value])?[0];
        cx.collect()?;
        assert_eq!(cx.bytes(value)?, b"42\xff\0\x01-0.0");
        let length = unary(UnaryOp::Len);
        assert_eq!(cx.execute(&length, &[value])?, [Integer(9)]);
        let table = cx.table()?;
        cx.raw_set(table, Integer(1), Boolean(false))?;
        assert_eq!(cx.execute(&length, &[table])?, [Integer(1)]);
        assert!(cx.execute(&concat, &[x, Boolean(false)]).is_err());
        Ok(())
    })
}

#[test]
fn type_metatables_are_rooted_until_replaced_and_leave_builtin_operations_intact() -> VmResult<()> {
    let mut vm = Vm::new(StressMoving::default())?;
    vm.scope(|cx| {
        let second = cx.native(|ctx| {
            ctx.push_copy(1)?;
            Ok(host::Outcome::Return(1))
        })?;
        let mt = fields(
            cx,
            &[
                (b"__add", second),
                (b"__len", second),
                (b"__band", second),
                (b"__idiv", second),
            ],
        )?;
        cx.set_type_metatable(ValueType::String, Some(mt))?;
        cx.set_type_metatable(ValueType::Number, Some(mt))
    })?;
    vm.scope(|cx| {
        cx.collect()?;
        let string = cx.string(b"2")?;
        let add = binary(BinaryOp::Add);
        let args = [string, Integer(7)];
        assert_eq!(cx.execute(&add, &args)?, [Integer(7)]);
        assert_eq!(cx.execute(&unary(UnaryOp::Len), &[string])?, [Integer(1)]);
        assert_eq!(cx.execute(&add, &[Integer(2), Float(7.0)])?, [Float(9.0)]);
        let band = binary(BinaryOp::BitAnd);
        assert_eq!(cx.execute(&band, &[Float(1.5), Integer(2)])?, [Integer(2)]);
        let div = binary(BinaryOp::FloorDiv);
        assert!(cx.execute(&div, &[Integer(1), Integer(0)]).is_err());
        cx.set_type_metatable(ValueType::String, None)?;
        cx.set_type_metatable(ValueType::Number, None)?;
        cx.collect()?;
        assert!(cx.execute(&add, &args).is_err());
        assert!(cx.execute(&band, &[Float(1.5), Integer(2)]).is_err());
        Ok(())
    })
}

#[test]
fn operator_calls_pass_original_operands_and_take_only_the_first_result() -> VmResult<()> {
    let mut vm = Vm::new(StressMoving::default())?;
    vm.scope(|cx| {
        let first = cx.native(|ctx| {
            assert_eq!(ctx.arg_count(), 2);
            ctx.push_copy(0)?;
            ctx.push_copy(1)?;
            Ok(host::Outcome::Return(2))
        })?;
        let second = cx.native(|ctx| {
            ctx.push_copy(1)?;
            Ok(host::Outcome::Return(1))
        })?;
        let a = cx.table()?;
        let b = cx.table()?;
        let left = fields(
            cx,
            &[
                (b"__add", first),
                (b"__lt", first),
                (b"__len", second),
                (b"__unm", second),
                (b"__bnot", second),
            ],
        )?;
        let right = fields(
            cx,
            &[(b"__add", second), (b"__concat", first), (b"__eq", first)],
        )?;
        cx.set_metatable(a, Some(left))?;
        cx.set_metatable(b, Some(right))?;
        for op in [UnaryOp::Len, UnaryOp::Neg, UnaryOp::BitNot] {
            assert_eq!(cx.execute(&unary(op), &[a])?, [a]);
        }
        assert_eq!(cx.execute(&binary(BinaryOp::Add), &[a, b])?, [a]);
        assert_eq!(
            cx.execute(&binary(BinaryOp::Concat), &[Integer(0), b])?,
            [Integer(0)]
        );
        for (op, args, expected) in [
            (CompareOp::Eq, [a, b], true),
            (CompareOp::Ne, [a, b], false),
            (CompareOp::Eq, [b, Integer(0)], false),
            (CompareOp::Lt, [a, Boolean(false)], true),
            (CompareOp::Gt, [a, Boolean(false)], false),
        ] {
            assert_eq!(cx.execute(&compare(op), &args)?, [Boolean(expected)]);
        }
        // Lua 5.5.1 では __le がない場合に __lt を代用しない。
        assert!(cx.execute(&compare(CompareOp::Le), &[a, b]).is_err());
        let key = cx.string(b"__le")?;
        cx.raw_set(left, key, second)?;
        assert_eq!(
            cx.execute(&compare(CompareOp::Ge), &[a, Boolean(false)])?,
            [Boolean(true)]
        );
        let none = cx.native(|_| Ok(host::Outcome::Return(0)))?;
        let key = cx.string(b"__add")?;
        cx.raw_set(left, key, none)?;
        assert_eq!(cx.execute(&binary(BinaryOp::Add), &[a, b])?, [Nil]);
        Ok(())
    })
}

#[test]
fn reads_and_writes_follow_delegates_until_a_raw_hit_or_a_function() -> VmResult<()> {
    let mut vm = Vm::new(StressMoving::default())?;
    vm.scope(|cx| {
        let table = cx.table()?;
        let proxy = fields(cx, &[(b"last", Integer(0))])?;
        let mt = fields(cx, &[(b"__index", proxy), (b"__newindex", proxy)])?;
        cx.set_metatable(table, Some(mt))?;
        // function(p, k, v) p.last = v; return p, k, v end
        let mut setter = Proto::new(3, vec![SetField(R(0), K(0), R(2)), Return(R(0), Fixed(3))]);
        setter.params = 3;
        setter.constants.push(Constant::String(b"last".to_vec()));
        let setter = cx.load(&verify(setter).unwrap())?;
        let getter = cx.native(|ctx| {
            assert_eq!(ctx.arg_count(), 2);
            ctx.push_copy(0)?;
            Ok(host::Outcome::Return(1))
        })?;
        let fail = cx.native(|_| Err("a callable proxy is still a table"))?;
        let methods = fields(
            cx,
            &[
                (b"__index", getter),
                (b"__newindex", setter),
                (b"__call", fail),
            ],
        )?;
        cx.set_metatable(proxy, Some(methods))?;
        let get = expression(GetTable(R(0), R(0), R(1)));
        let set = expression(SetTable(R(0), R(1), R(2)));
        let key = cx.string(b"x")?;
        let last = cx.string(b"last")?;
        cx.raw_set(proxy, key, Boolean(false))?;
        assert_eq!(cx.execute(&get, &[table, key])?, [Boolean(false)]);
        cx.execute(&set, &[table, key, Integer(7)])?;
        assert_eq!(cx.raw_get(proxy, key)?, Integer(7));
        assert_eq!(cx.raw_get(proxy, last)?, Integer(0));
        cx.execute(&set, &[table, key, Nil])?;
        assert_eq!(cx.execute(&get, &[table, key])?, [proxy]);
        assert_eq!(cx.execute(&set, &[table, key, Integer(9)])?, [table]);
        assert_eq!(cx.raw_get(proxy, last)?, Integer(9));
        assert_eq!(cx.raw_get(proxy, key)?, Nil);
        assert_eq!(cx.raw_get(table, key)?, Nil);
        // nil のキーは生の書き込みを行う段階でのみ拒否される。
        cx.execute(&set, &[table, Nil, Integer(10)])?;
        assert_eq!(cx.raw_get(proxy, last)?, Integer(10));
        cx.set_metatable(table, None)?;
        assert!(cx.execute(&set, &[table, Nil, Integer(11)]).is_err());
        Ok(())
    })
}

#[test]
fn nested_calls_prepend_receivers_and_cycles_stop_at_the_limit() -> VmResult<()> {
    let mut vm = Vm::with_limits(
        StressMoving::default(),
        Limits {
            max_chain: 2,
            max_bytes: 16,
            ..Limits::default()
        },
    )?;
    vm.scope(|cx| {
        let mut identity = Proto::new(1, vec![Vararg(R(0), Open), Return(R(0), Open)]);
        identity.vararg = Vararg::Anonymous;
        let echo = cx.load(&verify(identity).unwrap())?;
        let a = cx.table()?;
        let b = cx.table()?;
        let outer = fields(cx, &[(b"__call", b)])?;
        let inner = fields(cx, &[(b"__call", echo)])?;
        cx.set_metatable(a, Some(outer))?;
        cx.set_metatable(b, Some(inner))?;
        let mut invoke = Proto::new(3, vec![Call(R(0), Fixed(2), Open), Return(R(0), Open)]);
        invoke.params = 3;
        let invoke = verify(invoke).unwrap();
        assert_eq!(
            cx.execute(&invoke, &[a, Nil, Integer(8)])?,
            [b, a, Nil, Integer(8)]
        );
        let cycle = fields(cx, &[(b"__call", a), (b"__index", a), (b"__newindex", a)])?;
        cx.set_metatable(a, Some(cycle))?;
        for chunk in [
            invoke,
            expression(GetTable(R(0), R(0), R(1))),
            expression(SetTable(R(0), R(1), R(2))),
        ] {
            let err = cx.execute(&chunk, &[a, Integer(1), Nil]).unwrap_err();
            assert!(err.to_string().contains("metamethod chain"), "{err}");
        }
        let bytes = cx.string([0x80; 8])?;
        let concat = binary(BinaryOp::Concat);
        let full = cx.execute(&concat, &[bytes, bytes])?[0];
        let error = cx.execute(&concat, &[full, bytes]).unwrap_err();
        assert!(error.to_string().contains("string bytes"), "{error}");
        Ok(())
    })
}

#[test]
fn suspended_comparison_inverts_once_and_discards_newindex_results() -> VmResult<()> {
    let mut vm = Vm::new(StressMoving::default())?;
    let (saved, a, b) = vm.scope(|cx| -> VmResult<_> {
        let pause = cx.native(host::yield_now)?;
        let mt = fields(cx, &[(b"__eq", pause), (b"__newindex", pause)])?;
        let a = cx.table()?;
        let b = cx.table()?;
        cx.set_metatable(a, Some(mt))?;
        assert_eq!(
            cx.execute(&compare(CompareOp::Eq), &[a, a])?,
            [Boolean(true)]
        );
        let mut p = Proto::new(
            3,
            vec![
                Compare(CompareOp::Ne, R(2), R(0), R(1)),
                SetTable(R(0), R(1), R(2)),
                Return(R(0), Fixed(3)),
            ],
        );
        p.params = 2;
        let function = cx.load(&verify(p).unwrap())?;
        let thread = cx.create_thread(function)?;
        let Outcome::Yielded(args) = cx.resume(thread, &[a, b])? else {
            panic!()
        };
        assert_eq!(args, [a, b]);
        Ok((cx.save(thread)?, a, b))
    })?;
    // 関数、本体のテーブル、キーは中断したスレッドだけが保護する。
    vm.scope(|cx| -> VmResult<()> {
        cx.collect()?;
        let thread = cx.restore(&saved)?;
        let Outcome::Yielded(args) = cx.resume(thread, &[Integer(0), Nil])? else {
            panic!()
        };
        assert_eq!(args, [a, b, Boolean(false)]);
        Ok(())
    })?;
    vm.scope(|cx| {
        cx.collect()?;
        let thread = cx.restore(&saved)?;
        let Outcome::Returned(values) = cx.resume(thread, &[Integer(1), Integer(2)])? else {
            panic!()
        };
        assert_eq!(values, [a, b, Boolean(false)]);
        assert_eq!(cx.raw_get(a, b)?, Nil);
        Ok(())
    })
}

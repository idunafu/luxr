//! 失敗が発生した箇所だけ GC の処理を拒否し、外側の実行が継続できるかを調べる。

use luxr_bytecode::Count::Fixed;
use luxr_bytecode::Instruction::*;
use luxr_bytecode::{ConstId as K, Constant, Pc, Proto, Reg as R, SourceSpan, verify};
use luxr_gc::{Collector, GcRef, HandleError, MarkSweep, ObjectStore, StressMoving};
use luxr_vm::Value::{self, Boolean, Integer, Nil};
use luxr_vm::{Limits, Session, Status, Vm, VmResult, host};
use std::cell::Cell;

#[derive(Default)]
struct Faults {
    alloc: Cell<bool>,
    barrier: Cell<usize>,
}

impl Collector for &Faults {
    fn should_collect(&mut self, _: usize) -> bool {
        true
    }
    fn collect(&mut self, store: &mut ObjectStore, roots: &[GcRef]) -> Result<(), HandleError> {
        if self.alloc.get() {
            return Err(HandleError::AllocationFailed);
        }
        StressMoving::default().collect(store, roots)
    }
    fn write_barrier(&mut self, _: GcRef, _: &[GcRef], _: &[GcRef]) -> Result<(), HandleError> {
        let n = self.barrier.get();
        self.barrier.set(n.saturating_sub(1));
        if n == 1 {
            return Err(HandleError::AllocationFailed);
        }
        Ok(())
    }
}

fn guarded<C: Collector>(cx: &mut Session<C>) -> VmResult<(Value, Value)> {
    // __close が受け取ったエラーを guard[1] に保存する。
    let mut close = Proto::new(
        3,
        vec![
            LoadK(R(2), K(0)),
            SetTable(R(0), R(2), R(1)),
            Return(R(0), Fixed(0)),
        ],
    );
    close.params = 2;
    close.constants.push(Constant::Integer(1));
    let close = cx.load(&verify(close).unwrap())?;
    let mt = cx.table()?;
    let key = cx.string("__close")?;
    cx.raw_set(mt, key, close)?;
    let guard = cx.table()?;
    cx.set_metatable(guard, Some(mt))?;
    let mut p = Proto::new(
        2,
        vec![
            Tbc(R(0)),
            Call(R(1), Fixed(0), Fixed(0)),
            Return(R(0), Fixed(0)),
        ],
    );
    p.params = 2;
    Ok((guard, cx.load(&verify(p).unwrap())?))
}

#[test]
fn failed_handoffs_do_not_reuse_stacks_or_strand_a_running_thread() -> VmResult<()> {
    for fail in 1..=2 {
        let faults = Faults::default();
        Vm::new(&faults)?.scope(|cx| -> VmResult<_> {
            let (guard, f) = guarded(cx)?;
            let co = cx.create_thread(f)?;
            let pause = cx.native(host::yield_now)?;
            let pcall = cx.native(host::pcall)?;
            let resume = cx.native(host::resume)?;
            let can = cx.native(host::isyieldable)?;
            faults.barrier.set(fail);
            let result = cx.call(pcall, &[resume, co, guard, pause])?;
            assert_eq!(result[..2], [Boolean(true), Boolean(false)]);
            assert_eq!(cx.bytes(result[2])?, b"not enough memory");
            cx.collect()?;
            assert_eq!(cx.call(can, &[])?, [Boolean(false)]);
            if fail == 1 {
                assert_eq!(cx.status(co)?, Status::New);
                assert_eq!(cx.raw_get(guard, Integer(1))?, Nil);
            } else {
                assert_eq!(cx.status(co)?, Status::Returned);
                assert_eq!(cx.raw_get(guard, Integer(1))?, result[2]);
            }
            cx.close(co)?;
            Ok(())
        })?;
    }
    Ok(())
}

#[test]
fn lack_of_memory_for_the_error_itself_does_not_bypass_guards_or_pcall() -> VmResult<()> {
    let faults = Faults::default();
    Vm::new(&faults)?.scope(|cx| {
        let (guard, f) = guarded(cx)?;
        let handler = cx.native(|_| panic!("memory errors bypass xpcall handlers"))?;
        let xpcall = cx.native(host::xpcall)?;
        faults.alloc.set(true);
        let r = cx.call(xpcall, &[f, handler, guard, Nil])?;
        assert_eq!(r[0], Boolean(false));
        assert_eq!(cx.bytes(r[1])?, b"not enough memory");
        assert_eq!(cx.raw_get(guard, Integer(1))?, r[1]);
        faults.alloc.set(false);
        cx.collect()
    })
}

#[test]
fn close_can_run_at_the_normal_frame_limit() -> VmResult<()> {
    let limits = Limits {
        max_frames: 2,
        ..Limits::default()
    };
    Vm::with_limits(StressMoving::default(), limits)?.scope(|cx| {
        let (guard, f) = guarded(cx)?;
        let pcall = cx.native(host::pcall)?;
        let r = cx.call(pcall, &[f, guard, f])?;
        assert_eq!(r[0], Boolean(false));
        assert_eq!(cx.bytes(r[1])?, b"call frames limit exceeded");
        assert_eq!(cx.raw_get(guard, Integer(1))?, r[1]);
        Ok(())
    })
}

#[test]
fn failed_tail_calls_keep_their_instruction_and_source_span() -> VmResult<()> {
    let span = SourceSpan {
        source: 8,
        start: 4,
        end: 7,
    };
    let mut p = Proto::new(1, vec![TailCall(R(0), Fixed(0))]);
    p.params = 1;
    p.source_map.push(Some(span));
    let caller = verify(p).unwrap();
    let child = verify(Proto::new(2, vec![Return(R(0), Fixed(2))])).unwrap();
    Vm::with_limits(
        StressMoving::default(),
        Limits {
            max_stack: 1,
            ..Limits::default()
        },
    )?
    .scope(|cx| {
        let f = cx.load(&child)?;
        for arg in [Nil, f] {
            let error = cx.execute(&caller, &[arg]).unwrap_err();
            assert_eq!((error.pc, error.span), (Some(Pc(0)), Some(span)));
        }
        Ok(())
    })
}

#[test]
fn byte_limits_also_apply_to_errors_and_exotic_inputs() -> VmResult<()> {
    struct Changing(Cell<bool>);
    impl AsRef<[u8]> for Changing {
        fn as_ref(&self) -> &[u8] {
            if self.0.replace(true) {
                b"0123456789"
            } else {
                b"short"
            }
        }
    }
    let mut p = Proto::new(1, vec![CheckNil(R(0), K(0)), Return(R(0), Fixed(0))]);
    p.params = 1;
    p.constants.push(Constant::String(vec![255; 8]));
    let chunk = verify(p).unwrap();
    for max_bytes in [0, 8, 64] {
        Vm::with_limits(
            StressMoving::default(),
            Limits {
                max_bytes,
                ..Limits::default()
            },
        )?
        .scope(|cx| -> VmResult<_> {
            let pcall = cx.native(host::pcall)?;
            let r = cx.call(pcall, &[Nil])?;
            assert!(cx.bytes(r[1])?.len() <= max_bytes);
            if max_bytes >= 8 {
                let short = cx.string(Changing(Cell::new(false)))?;
                assert_eq!(cx.bytes(short)?, b"short");
                let f = cx.load(&chunk)?;
                let r = cx.call(pcall, &[f, Integer(1)])?;
                let bytes = cx.bytes(r[1])?;
                assert!(bytes.len() <= max_bytes);
                if max_bytes == 64 {
                    assert!(bytes.windows(8).any(|w| w == [255; 8]));
                }
            }
            Ok(())
        })?;
    }
    Ok(())
}

#[test]
fn public_values_must_match_their_heap_generation_and_kind() -> VmResult<()> {
    let mut vm = Vm::new(StressMoving::default())?;
    let other = Vm::new(StressMoving::default())?.scope(|cx| cx.table())?;
    let stale = vm.scope(|cx| cx.table())?;
    vm.scope(|cx| {
        cx.collect()?;
        let table = cx.table()?;
        let h = table.handle().unwrap();
        let f = cx.native(host::pcall)?;
        for bad in [
            stale,
            other,
            Value::Function(h),
            Value::String(h),
            Value::Thread(h),
            Value::Userdata(h),
            Value::Cell(h),
        ] {
            assert!(cx.call(f, &[bad]).is_err());
            assert!(cx.raw_set(table, Integer(1), bad).is_err());
            assert!(cx.set_global(b"test", bad).is_err());
            assert!(cx.save(bad).is_err());
        }
        assert_eq!(cx.raw_get(table, Integer(1))?, Nil);
        assert_eq!(cx.global(b"test")?, Nil);
        Ok(())
    })
}

#[test]
fn execute_drops_its_private_closure_in_the_same_session() -> VmResult<()> {
    let mut vm = Vm::new(MarkSweep::manual())?;
    let base = vm.heap().len();
    let chunk = verify(Proto::new(0, vec![Return(R(0), Fixed(0))])).unwrap();
    vm.scope(|cx| -> VmResult<_> {
        for _ in 0..10 {
            assert!(cx.execute(&chunk, &[])?.is_empty());
        }
        cx.collect()
    })?;
    assert_eq!(vm.heap().len(), base);
    Ok(())
}

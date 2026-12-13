use luxr_gc::{Collector, GlobalHeap, HandleError, MarkSweep, StressMoving, Trace};
use luxr_runtime::{LuaString, RuntimeError, SharedCell, Table, Value, ValueType};

#[test]
fn raw_equality_respects_types_precision_and_arbitrary_bytes() {
    use Value::*;
    assert_eq!(size_of::<Value>(), 16);
    let mut heap = GlobalHeap::new(StressMoving::default()).unwrap();
    heap.mutator().scope(|s| {
        let bytes = [b'x', 0, 0xff];
        let a = s.alloc(LuaString::new(bytes)).unwrap();
        let b = s.alloc(LuaString::new(bytes)).unwrap();
        let c = s.alloc(LuaString::new(b"x")).unwrap();
        assert_ne!(a.handle(), b.handle());
        s.collect().unwrap();
        assert_eq!(s.get(a).unwrap().bytes(), &bytes);
        let x = String(a.handle());
        assert!(x.raw_equal(String(b.handle()), s).unwrap());
        assert!(!x.raw_equal(String(c.handle()), s).unwrap());
        assert!(!x.raw_equal(Integer(0), s).unwrap());
        assert!(Integer(0).raw_equal(Float(-0.0), s).unwrap());
        assert!(
            !Integer(i64::MAX)
                .raw_equal(Float(-(i64::MIN as f64)), s)
                .unwrap()
        );
        assert!(!Float(f64::NAN).raw_equal(Float(f64::NAN), s).unwrap());
        assert!(!Boolean(false).truthy());
        assert!(!Nil.truthy());
        assert!(x.truthy() && Integer(0).truthy());
        assert_eq!(Float(3.5).kind(), Ok(ValueType::Number));
        assert_eq!(Integer(1).kind(), Ok(ValueType::Number));
        assert_eq!(Cell(a.handle()).kind(), Err(RuntimeError::InternalCell));
    });
    assert_eq!(heap.store().external_bytes(), 7);
}

fn cells<C: Collector>(collector: C) -> Result<(), RuntimeError> {
    let mut heap = GlobalHeap::new(collector)?;
    let (saved, before) = heap.mutator().scope(|s| {
        let v = s.alloc(LuaString::new(b"outer"))?.handle();
        let cell = SharedCell::alloc(s, Value::String(v))?;
        let root = s.protect::<SharedCell>(cell)?;
        Ok::<_, RuntimeError>((s.persist(root)?, v))
    })?;

    // 二つの参照から同じセルを読み書きする。元の値は置換後に回収される。
    let after = heap.mutator().scope(|s| {
        let first = s.restore(&saved)?;
        let other = s.protect::<SharedCell>(saved.handle())?;
        let table = s.alloc(Table::new(0, 0)?)?.handle();
        assert_eq!(s.get(first)?.get(), Value::String(before));
        SharedCell::set(s, other.handle(), Value::Table(table))?;
        assert_eq!(s.get(first)?.get(), Value::Table(table));
        assert_eq!(
            SharedCell::set(s, other.handle(), Value::Cell(first.handle())),
            Err(RuntimeError::InternalCell)
        );
        assert_eq!(
            SharedCell::set(s, other.handle(), Value::String(table)),
            Err(RuntimeError::Gc(HandleError::WrongType))
        );
        Ok::<_, RuntimeError>(table)
    })?;
    heap.mutator().scope(|s| s.collect())?;
    assert_eq!(heap.store().validate(before), Err(HandleError::Stale));
    assert_eq!(
        heap.store().get::<SharedCell>(saved.handle())?.get(),
        Value::Table(after)
    );
    assert!(heap.store().is_graph_consistent());
    drop(saved);
    heap.mutator().scope(|s| s.collect())?;
    assert!(heap.is_empty());
    Ok(())
}

#[test]
fn cells_survive_relocation_and_release_overwritten_children() {
    cells(MarkSweep::manual()).unwrap();
    cells(StressMoving::default()).unwrap();
}

#[test]
fn cell_writes_do_not_retain_a_temporary_owner() {
    let mut heap = GlobalHeap::new(MarkSweep::manual()).unwrap();
    heap.mutator().scope(|s| {
        let h = s.scope(|inner| SharedCell::alloc(inner, Value::Nil).unwrap());
        for i in 0..32 {
            SharedCell::set(s, h, Value::Integer(i)).unwrap();
        }
        s.collect().unwrap();
        assert_eq!(s.validate(h), Err(HandleError::Stale));
    });
}

#[test]
fn indexed_string_bytes_cannot_change_through_gc_replacement() {
    let mut heap = GlobalHeap::new(StressMoving::default()).unwrap();
    heap.mutator().scope(|s| {
        let key = s.alloc(LuaString::new(b"x")).unwrap();
        let t = s.alloc(Table::default()).unwrap();
        let k = Value::String(key.handle());
        Table::set(s, t.handle(), k, Value::Boolean(true)).unwrap();
        assert_eq!(
            s.replace(key, LuaString::new(b"y")),
            Err(HandleError::Immutable)
        );
        s.collect().unwrap();
        let table = s.get(t).unwrap();
        assert_eq!(table.get_bytes(b"x"), Value::Boolean(true));
        assert_eq!(table.get(s, k).unwrap(), Value::Boolean(true));
        assert_eq!(table.next(s, k).unwrap(), None);
    });
}

#[test]
fn every_reference_variant_traces_its_handle_and_rejects_foreign_values() {
    let mut a = GlobalHeap::new(StressMoving::default()).unwrap();
    let h = a
        .mutator()
        .scope(|s| s.alloc(LuaString::new([])).unwrap().handle());
    let mut b = GlobalHeap::new(MarkSweep::manual()).unwrap();
    b.mutator().scope(|s| {
        for value in [
            Value::String(h),
            Value::Table(h),
            Value::Function(h),
            Value::Thread(h),
            Value::Userdata(h),
            Value::Cell(h),
        ] {
            let mut refs = Vec::new();
            value.trace(&mut |v| refs.push(v));
            assert_eq!(refs, [h]);
            assert!(value.validate(s).is_err());
            assert!(SharedCell::alloc(s, value).is_err());
        }
    });
    assert!(b.is_empty());
}

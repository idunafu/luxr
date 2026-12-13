use luxr_gc::{
    Collector, GcRef, GlobalHeap, HandleError, MarkSweep, NoGc, ObjectStore, StressMoving, Trace,
};
use luxr_runtime::{LuaString, RuntimeError, Table, Value, Value::*};
use std::cell::Cell as Flag;
use std::rc::Rc;

#[test]
fn capacity_hints_reserve_storage_but_do_not_create_keys() -> Result<(), RuntimeError> {
    for (seq, rec) in [(usize::MAX, 1), (0, usize::MAX), (Table::MAX_ENTRIES, 1)] {
        assert_eq!(
            Table::new(seq, rec).unwrap_err(),
            RuntimeError::TableOverflow
        );
    }
    let mut heap = GlobalHeap::new(NoGc)?;
    heap.mutator().scope(|s| {
        let table = Table::new(10, 4)?;
        assert_eq!(table.raw_len(), 0);
        assert_eq!(table.next(s, Nil)?, None);
        assert_eq!(table.next(s, Integer(1)), Err(RuntimeError::InvalidKey));
        assert!(table.external_bytes() >= (10 + 2 * 4) * size_of::<Value>());
        let reserved = table.external_bytes();
        let root = s.alloc(table)?;
        Table::set(s, root.handle(), Integer(i64::MAX), Boolean(true))?;
        let table = s.get(root)?;
        assert_eq!(table.raw_len(), 0);
        assert!(table.external_bytes() > reserved);
        assert_eq!(table.get(s, Integer(i64::MAX))?, Boolean(true));
        Ok(())
    })
}

#[test]
fn keys_use_raw_equality_and_preserve_numeric_boundaries() -> Result<(), RuntimeError> {
    let mut heap = GlobalHeap::new(StressMoving::default())?;
    heap.mutator().scope(|s| {
        let a = s.alloc(LuaString::new(b"a\0\xff"))?.handle();
        let b = s.alloc(LuaString::new(b"a\0\xff"))?.handle();
        let identity = s.alloc(Table::default())?.handle();
        let other = s.alloc(Table::default())?.handle();
        let mut table = Table::default();
        let keys = [
            Integer(0),
            Boolean(false),
            Float(1.0),
            Boolean(true),
            Float(-2.25),
            Integer(i64::MIN),
            Integer(i64::MAX),
            Float(i64::MAX as f64),
            Float(9_007_199_254_740_992.0),
            Integer(9_007_199_254_740_993),
            Float(f64::INFINITY),
            Float(f64::NEG_INFINITY),
            String(a),
            Value::Table(identity),
            Value::Table(other),
            Function(identity),
            Thread(identity),
            Userdata(identity),
        ];
        for (i, &key) in keys.iter().enumerate() {
            table.init(s, key, Integer(i as i64))?;
        }
        let root = s.alloc(table)?;
        s.collect()?;
        let table = s.get(root)?;
        for (i, &key) in keys.iter().enumerate() {
            assert_eq!(table.get(s, key)?, Integer(i as i64));
        }
        assert_eq!(table.get(s, Float(-0.0))?, Integer(0));
        assert_eq!(table.get(s, Float(i64::MIN as f64))?, Integer(5));
        assert_eq!(table.get(s, Integer(1))?, Integer(2));
        assert_eq!(table.get(s, String(b))?, Integer(12));
        assert_eq!(table.get_bytes(b"a\0\xff"), Integer(12));
        assert_eq!(table.get_bytes(b"a"), Nil);
        Table::set(s, root.handle(), String(b), Boolean(false))?;
        Table::set(s, root.handle(), Float(-0.0), Boolean(true))?;
        let table = s.get(root)?;
        assert_eq!(table.get(s, String(a))?, Boolean(false));
        assert_eq!(table.get(s, Integer(0))?, Boolean(true));
        let mut count = 0;
        let mut key = Nil;
        while let Some((next, _)) = table.next(s, key)? {
            assert!(!matches!(next, Float(1.0 | 0.0)));
            key = next;
            count += 1;
            assert!(count <= keys.len());
        }
        assert_eq!(count, keys.len());
        let after = table.next(s, String(a))?;
        Table::set(s, root.handle(), String(b), Nil)?;
        assert_eq!(s.get(root)?.get_bytes(b"a\0\xff"), Nil);
        assert_eq!(s.get(root)?.next(s, String(b))?, after);
        assert_eq!(s.get(root)?.next(s, String(a))?, after);
        Ok(())
    })
}

#[test]
fn sparse_updates_preserve_a_border_and_enumerate_each_live_key_once() -> Result<(), RuntimeError> {
    let mut heap = GlobalHeap::new(NoGc)?;
    heap.mutator().scope(|s| {
        let mut table = Table::default();
        let mut model = [Nil; 33];
        // 1 を最後に追加し、配列への移動後に穴を開けて埋め直す。
        for round in 0..3 {
            for i in (1..model.len()).rev() {
                let value = if round == 1 && i % 3 == 1 {
                    Nil
                } else {
                    Integer(i as i64 + round)
                };
                table.init(s, Float(i as f64), value)?;
                model[i] = value;
                let border = table.raw_len();
                assert!(border == 0 || model[border] != Nil);
                assert!(border == model.len() - 1 || model[border + 1] == Nil);
            }
            let mut seen = [Nil; 33];
            let mut key = Nil;
            while let Some((next, value)) = table.next(s, key)? {
                let Integer(i) = next else {
                    panic!("non-integer key")
                };
                assert_ne!(value, Nil);
                assert_eq!(std::mem::replace(&mut seen[i as usize], value), Nil);
                key = next;
            }
            assert_eq!(seen, model);
        }
        Ok(())
    })
}

#[test]
fn invalid_handles_and_internal_values_never_enter_the_table() -> Result<(), RuntimeError> {
    let foreign = ObjectStore::new()?.allocate(Table::default())?;
    let mut heap = GlobalHeap::new(StressMoving::default())?;
    heap.mutator().scope(|s| {
        let root = s.alloc(Table::default())?;
        let owner = root.handle();
        let string = s.alloc(LuaString::new(b"x"))?.handle();
        let stale = s.scope(|s| s.alloc(Table::default()).unwrap().handle());
        s.collect()?;
        let reused = s.alloc(Table::default())?.handle();
        assert_eq!(reused.index(), stale.index());
        assert_ne!(reused.generation(), stale.generation());
        Table::set(s, owner, Integer(1), Boolean(true))?;
        for (key, error) in [
            (
                Value::Table(foreign),
                RuntimeError::Gc(HandleError::WrongHeap),
            ),
            (Value::Table(stale), RuntimeError::Gc(HandleError::Stale)),
            (
                Value::Table(string),
                RuntimeError::Gc(HandleError::WrongType),
            ),
            (String(owner), RuntimeError::Gc(HandleError::WrongType)),
            (String(stale), RuntimeError::Gc(HandleError::Stale)),
            (Cell(owner), RuntimeError::InternalCell),
        ] {
            assert_eq!(s.get(root)?.get(s, key), Err(error));
            assert_eq!(s.get(root)?.next(s, key), Err(error));
            assert_eq!(Table::set(s, owner, key, Integer(1)), Err(error));
            assert_eq!(Table::set(s, owner, Integer(1), key), Err(error));
            assert_eq!(Table::set_list(s, owner, 1, &[Nil, key]), Err(error));
            assert_eq!(Table::from_list(s, &[key]).unwrap_err(), error);
        }
        for (key, error) in [
            (Nil, RuntimeError::NilKey),
            (Float(f64::NAN), RuntimeError::NaNKey),
        ] {
            assert_eq!(s.get(root)?.get(s, key)?, Nil);
            assert_eq!(Table::set(s, owner, key, Nil), Err(error));
            assert_eq!(Table::set(s, owner, key, Integer(1)), Err(error));
        }
        assert_eq!(
            s.get(root)?.next(s, Float(f64::NAN)),
            Err(RuntimeError::InvalidKey)
        );
        assert_eq!(
            Table::set_metatable(s, owner, Some(string)),
            Err(RuntimeError::Gc(HandleError::WrongType))
        );
        assert_eq!(
            Table::set(s, string, Integer(1), Nil),
            Err(RuntimeError::Gc(HandleError::WrongType))
        );
        assert_eq!(s.get(root)?.metatable(), None);
        assert_eq!(s.get(root)?.get(s, Integer(1))?, Boolean(true));
        Ok(())
    })
}

#[test]
fn list_writes_consume_nil_and_merge_sparse_integer_keys() -> Result<(), RuntimeError> {
    let mut heap = GlobalHeap::new(StressMoving::default())?;
    heap.mutator().scope(|s| {
        let name = s.alloc(LuaString::new(b"n"))?.handle();
        let mut table = Table::from_list(s, &[Boolean(false), Nil, Integer(3)])?;
        table.init(s, String(name), Integer(3))?;
        let root = s.alloc(table)?;
        let owner = root.handle();
        assert_eq!(s.get(root)?.get_bytes(b"n"), Integer(3));
        assert_eq!(s.get(root)?.get(s, Integer(2))?, Nil);
        assert_eq!(s.get(root)?.get(s, Integer(3))?, Integer(3));
        Table::set(s, owner, Float(6.0), Integer(6))?;
        Table::set(s, owner, Integer(5), Integer(5))?;
        Table::set_list(s, owner, 2, &[Integer(2), Nil, Integer(4)])?;
        assert_eq!(s.get(root)?.get(s, Integer(3))?, Nil);
        Table::set(s, owner, Integer(3), Integer(3))?;
        assert_eq!(s.get(root)?.raw_len(), 6);
        for i in 2..=6 {
            assert_eq!(s.get(root)?.get(s, Integer(i))?, Integer(i));
        }
        for first in [0, -1, i64::MAX] {
            assert_eq!(
                Table::set_list(s, owner, first, &[Nil, Integer(9)]),
                Err(RuntimeError::TableOverflow)
            );
        }
        Table::set_list(s, owner, i64::MAX, &[Boolean(true)])?;
        assert_eq!(s.get(root)?.get(s, Integer(i64::MAX))?, Boolean(true));
        Table::set_list(s, owner, 5, &[Nil, Nil])?;
        assert_eq!(s.get(root)?.raw_len(), 4);
        Ok(())
    })
}

fn delete_during_iteration<C: Collector>(collector: C) -> Result<(), RuntimeError> {
    let mut heap = GlobalHeap::new(collector)?;
    heap.mutator().scope(|s| -> Result<(), RuntimeError> {
        let root = s.alloc(Table::default())?;
        let owner = root.handle();
        let bytes = s.scope(|s| -> Result<_, RuntimeError> {
            let name = s.alloc(LuaString::new(b"key"))?;
            let bytes = Rc::downgrade(&s.get(name)?.shared());
            Table::set(s, owner, String(name.handle()), Integer(0))?;
            for i in 1..=3 {
                let key = s.alloc(Table::default())?.handle();
                Table::set(s, owner, Value::Table(key), Integer(i))?;
            }
            Table::set(s, owner, Integer(1), Integer(4))?;
            Table::set(s, owner, Float(1.5), Integer(5))?;
            Ok(bytes)
        })?;
        s.collect()?;
        let mut seen = [false; 6];
        let mut pair = s.get(root)?.next(s, Nil)?;
        while let Some((key, Integer(value))) = pair {
            assert!(!std::mem::replace(&mut seen[value as usize], true));
            pair = s.scope(|s| -> Result<_, RuntimeError> {
                if let Some(h) = key.handle() {
                    s.add_roots(&[h])?;
                }
                Table::set(s, owner, key, Nil)?;
                s.collect()?;
                assert_eq!(s.get(root)?.get(s, key)?, Nil);
                s.get(root)?.next(s, key)
            })?;
            s.collect()?;
            if let Some(h) = key.handle() {
                assert_eq!(s.validate(h), Err(HandleError::Stale));
            }
        }
        assert_eq!(seen, [true; 6]);
        assert!(bytes.upgrade().is_none());
        assert_eq!(s.get(root)?.next(s, Nil)?, None);
        Ok(())
    })?;
    assert!(heap.store().is_graph_consistent());
    assert_eq!(heap.len(), 1);
    heap.mutator().scope(|s| s.collect())?;
    assert_eq!(heap.store().external_bytes(), 0);
    Ok(())
}

#[test]
fn next_survives_deletion_without_retaining_dead_keys_or_string_buffers() -> Result<(), RuntimeError>
{
    delete_during_iteration(MarkSweep::manual())?;
    delete_during_iteration(StressMoving::default())
}

#[derive(Default)]
struct Recording {
    gc: StressMoving,
    fail: Rc<Flag<bool>>,
    writes: Vec<(GcRef, Vec<GcRef>, Vec<GcRef>)>,
}

impl Collector for Recording {
    fn should_collect(&mut self, live: usize) -> bool {
        self.gc.should_collect(live)
    }

    fn collect(&mut self, store: &mut ObjectStore, roots: &[GcRef]) -> Result<(), HandleError> {
        self.gc.collect(store, roots)
    }

    fn write_barrier(
        &mut self,
        owner: GcRef,
        old: &[GcRef],
        new: &[GcRef],
    ) -> Result<(), HandleError> {
        if self.fail.get() {
            return Err(HandleError::AllocationFailed);
        }
        self.writes.push((owner, old.to_vec(), new.to_vec()));
        Ok(())
    }
}

#[test]
fn barrier_preserves_aliases_and_failed_writes_leave_original_storage() -> Result<(), RuntimeError>
{
    let collector = Recording::default();
    let fail = collector.fail.clone();
    let mut heap = GlobalHeap::new(collector)?;
    let (owner, child, mt) = heap.mutator().scope(|s| -> Result<_, RuntimeError> {
        let root = s.alloc(Table::default())?;
        let owner = root.handle();
        let (child, mt) = s.scope(|s| -> Result<_, RuntimeError> {
            let child = s.alloc(Table::default())?.handle();
            let mt = s.alloc(Table::default())?.handle();
            let value = Value::Table(child);
            Table::set(s, owner, value, value)?;
            Table::set_metatable(s, owner, Some(mt))?;
            Table::set_list(s, owner, 1, &[value, Value::Table(owner)])?;
            Ok((child, mt))
        })?;
        s.collect()?;
        s.read::<Table>(mt)?;
        let key = Value::Table(child);
        assert_eq!(s.get(root)?.get(s, key)?, key);
        let reserved = s.get(root)?.external_bytes();
        fail.set(true);
        Table::set_list(s, owner, 1, &[])?;
        let error = Err(RuntimeError::Gc(HandleError::AllocationFailed));
        assert_eq!(Table::set_metatable(s, owner, None), error);
        assert_eq!(Table::set_list(s, owner, 1, &[Nil; 32]), error);
        assert_eq!(Table::set(s, owner, key, Nil), error);
        assert_eq!(s.get(root)?.external_bytes(), reserved);
        assert_eq!(s.get(root)?.metatable(), Some(mt));
        assert_eq!(s.get(root)?.get(s, key)?, key);
        assert_eq!(s.get(root)?.get(s, Integer(1))?, key);
        fail.set(false);
        Table::set(s, owner, key, Nil)?;
        Table::set_metatable(s, owner, None)?;
        s.collect()?;
        assert_eq!(s.validate(mt), Err(HandleError::Stale));
        s.validate(child)?;
        Ok((owner, child, mt))
    })?;
    let snapshots = [
        vec![],
        vec![child, child],
        vec![mt, child, child],
        vec![mt, child, owner, child, child],
        vec![mt, child, owner],
        vec![child, owner],
    ];
    assert_eq!(heap.collector().writes.len(), snapshots.len() - 1);
    for ((h, old, new), pair) in heap.collector().writes.iter().zip(snapshots.windows(2)) {
        assert_eq!(*h, owner);
        assert_eq!(*old, pair[0]);
        assert_eq!(*new, pair[1]);
    }
    assert!(heap.store().is_graph_consistent());
    heap.mutator().scope(|s| s.collect())?;
    assert!(heap.is_empty());
    Ok(())
}

#[test]
fn iteration_requires_the_integer_cursor_even_when_float_lookup_works() -> Result<(), RuntimeError>
{
    let mut heap = GlobalHeap::new(NoGc)?;
    heap.mutator().scope(|s| {
        let mut table = Table::default();
        for n in [1, 99, 0] {
            let key = Float(n as f64);
            table.init(s, key, Integer(n))?;
            assert_eq!(table.get(s, key)?, Integer(n));
            assert_eq!(table.next(s, key), Err(RuntimeError::InvalidKey));
            assert!(table.next(s, Integer(n)).is_ok());
        }
        Ok(())
    })
}

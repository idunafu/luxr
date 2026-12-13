use luxr_gc::{GcRef, HandleError, HandleTable, Location};

fn assert_rejected<T: 'static>(table: &mut HandleTable, handle: GcRef, error: HandleError) {
    let before = table.len();
    assert_eq!(table.resolve::<T>(handle).unwrap_err(), error);
    assert_eq!(
        table.relocate::<T>(handle, Location::new(99)).unwrap_err(),
        error
    );
    assert_eq!(table.free::<T>(handle).unwrap_err(), error);
    assert_eq!(table.len(), before);
}

#[test]
fn foreign_and_mistyped_handles_leave_both_heaps_intact() {
    let mut a = HandleTable::new().unwrap();
    let mut b = HandleTable::new().unwrap();
    let x = a.allocate::<u32>(Location::new(10)).unwrap();
    let neighbor = a.allocate::<i32>(Location::new(11)).unwrap();
    let y = b.allocate::<u32>(Location::new(20)).unwrap();
    assert_eq!(x.index(), y.index());
    assert_eq!(x.generation(), y.generation());
    assert_ne!(x.heap_id(), y.heap_id());
    assert_ne!(x, y);

    assert_rejected::<u32>(&mut a, y, HandleError::WrongHeap);
    assert_rejected::<i32>(&mut a, x, HandleError::WrongType);
    assert_eq!(a.resolve::<u32>(x).unwrap().get(), 10);
    assert_eq!(a.resolve::<i32>(neighbor).unwrap().get(), 11);
    assert_eq!(b.resolve::<u32>(y).unwrap().get(), 20);
    let fresh = a.allocate::<i32>(Location::new(12)).unwrap();
    assert_eq!(fresh.index().get(), 2);
}

#[test]
fn freed_slots_are_reused_in_reverse_order_with_new_types() {
    let mut table = HandleTable::new().unwrap();
    let x = table.allocate::<u32>(Location::new(10)).unwrap();
    let y = table.allocate::<u32>(Location::new(20)).unwrap();
    table.free::<u32>(x).unwrap();
    table.free::<u32>(y).unwrap();
    assert!(table.is_empty());
    assert_rejected::<u32>(&mut table, y, HandleError::Stale);

    for old in [y, x] {
        let initial = Location::new(old.index().get());
        let new = table.allocate::<i32>(initial).unwrap();
        assert_eq!(new.index(), old.index());
        assert_eq!(new.generation().get(), old.generation().get() + 1);
        assert_eq!(table.resolve::<i32>(new), Ok(initial));

        let destination = Location::new(initial.get() + 10);
        assert_eq!(table.relocate::<i32>(new, destination), Ok(initial));
        assert_rejected::<i32>(&mut table, old, HandleError::Stale);
        assert_rejected::<u32>(&mut table, new, HandleError::WrongType);
        assert_eq!(table.resolve::<i32>(new), Ok(destination));
    }
}

#[test]
fn repeated_reuse_keeps_the_first_handle_invalid() {
    let mut table = HandleTable::new().unwrap();
    let location = Location::new(0);
    let first = table.allocate::<u8>(location).unwrap();
    assert_eq!(first.index().get(), 0);
    assert_eq!(first.generation().get(), 0);
    let mut live = first;
    for generation in 1..=1024 {
        assert_eq!(table.free::<u8>(live).unwrap(), location);
        live = table.allocate::<u8>(location).unwrap();
        assert_eq!(live.index(), first.index());
        assert_eq!(live.generation().get(), generation);
        assert_eq!(table.resolve::<u8>(first), Err(HandleError::Stale));
    }
}

#[test]
fn short_traces_match_a_logical_object_model() {
    // 論理オブジェクト 2 個への配置・削除を 5 手まで列挙する。
    // モデルは各オブジェクトの現在位置だけを持ち、スロットの割り当て方に依存しない。
    const STEPS: u32 = 5;
    for trace in 0..4_usize.pow(STEPS) {
        let mut table = HandleTable::new().unwrap();
        let mut live = [None; 2];
        let mut freed = Vec::new();
        let mut peak_live = 0;
        for step in 0..STEPS {
            // 4 進数の各桁が順に A を配置、B を配置、A を削除、B を削除のいずれか。
            let operation = trace / 4_usize.pow(step) % 4;
            let place = operation < 2;
            let object = &mut live[operation % 2];
            let destination = Location::new(step);
            match (place, *object) {
                (true, None) => {
                    let handle = table.allocate::<u8>(destination).unwrap();
                    *object = Some((handle, destination));
                }
                (true, Some((handle, old))) => {
                    assert_eq!(table.relocate::<u8>(handle, destination), Ok(old));
                    *object = Some((handle, destination));
                }
                (false, Some((handle, old))) => {
                    assert_eq!(table.free::<u8>(handle), Ok(old));
                    freed.push(handle);
                    *object = None;
                }
                (false, None) => break,
            }

            let count = live.iter().flatten().count();
            peak_live = peak_live.max(count);
            assert_eq!(table.len(), count, "trace={trace}, step={step}");
            assert_eq!(table.is_empty(), count == 0);
            for &(handle, location) in live.iter().flatten() {
                // 世代上限に届かない間は、同時に必要だった最大数の枠で足りる。
                assert!(
                    (handle.index().get() as usize) < peak_live,
                    "vacant slot lost at trace={trace}, step={step}"
                );
                assert_eq!(
                    table.resolve::<u8>(handle),
                    Ok(location),
                    "trace={trace}, step={step}"
                );
            }
            for &handle in &freed {
                assert_eq!(table.resolve::<u8>(handle), Err(HandleError::Stale));
            }
        }
    }
}

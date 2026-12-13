use super::*;

// 単一スレッドでの ID 発行を検査する。0 に到達したら以後の発行はすべて失敗する。
#[kani::proof]
#[kani::unwind(4)]
fn heap_ids_stop_at_exhaustion() {
    let start: u32 = kani::any();
    let counter = AtomicU32::new(start);
    let result = HeapId::issue(&counter);
    if start == 0 {
        assert_eq!(result, Err(HandleError::HeapIdsExhausted));
    } else {
        assert_eq!(result.unwrap().get(), start);
    }
    if start == 0 || start == u32::MAX {
        assert_eq!(counter.load(Ordering::Relaxed), 0);
        assert_eq!(HeapId::issue(&counter), Err(HandleError::HeapIdsExhausted));
    } else {
        assert_eq!(counter.load(Ordering::Relaxed), start + 1);
    }
}

// 1 スロットの世代を任意の値から開始し、上限直前・上限も同じ検査に含める。
#[kani::proof]
#[kani::unwind(4)]
fn releasing_and_reissuing_never_revives_a_handle() {
    let mut table = HandleTable::new().unwrap();
    let location = Location::new(kani::any());
    let generation = Generation(kani::any());
    let h = table.allocate::<u8>(location).unwrap();
    let Slot::Occupied {
        generation: stored, ..
    } = &mut table.slots[0]
    else {
        unreachable!()
    };
    *stored = generation;
    let old = GcRef { generation, ..h };
    assert_eq!(table.free::<u8>(old), Ok(location));
    assert_eq!(table.resolve::<u8>(old), Err(HandleError::Stale));
    let new = table.allocate::<u8>(location).unwrap();
    if generation.get() == u32::MAX {
        assert_ne!(old.index(), new.index());
        assert!(matches!(table.slots[0], Slot::Retired));
    } else {
        assert_eq!(old.index(), new.index());
        assert_eq!(new.generation().get(), generation.get() + 1);
    }
    assert_eq!(table.resolve::<u8>(old), Err(HandleError::Stale));
    assert_eq!(table.resolve::<u8>(new), Ok(location));
}

// 別の型で再利用したスロットを移動しても、新しい型番号と世代を保つ。
#[kani::proof]
#[kani::unwind(4)]
fn relocating_a_reused_slot_preserves_type_and_generation() {
    let mut table = HandleTable::new().unwrap();
    let initial = Location::new(kani::any());
    let dest = Location::new(kani::any());
    let old = table.allocate::<u8>(initial).unwrap();
    assert_eq!(table.free::<u8>(old), Ok(initial));
    let new = table.allocate::<u16>(initial).unwrap();
    assert_eq!(new.index(), old.index());

    assert_eq!(table.relocate::<u16>(new, dest), Ok(initial));
    assert_eq!(table.resolve::<u16>(new), Ok(dest));
    assert_eq!(table.resolve::<u16>(old), Err(HandleError::Stale));
    assert_eq!(table.resolve::<u8>(new), Err(HandleError::WrongType));
}

// 2 スロットで異なる型を登録し、任意の添字・世代・移動先で更新を試みる。
#[kani::proof]
#[kani::unwind(4)]
fn mutations_check_the_entire_handle_and_type() {
    let mut table = HandleTable::new().unwrap();
    let first = table.allocate::<u8>(Location::new(0)).unwrap();
    let second = table.allocate::<u16>(Location::new(1)).unwrap();
    let other = HandleTable::new().unwrap();
    let candidate = GcRef {
        heap: if kani::any() {
            table.heap_id()
        } else {
            other.heap_id()
        },
        index: SlotIndex(kani::any()),
        generation: Generation(kani::any()),
    };
    let dest = Location::new(kani::any());
    let result = table.relocate::<u8>(candidate, dest);
    if candidate == first {
        assert_eq!(result, Ok(Location::new(0)));
        assert_eq!(table.resolve::<u8>(first), Ok(dest));
    } else {
        assert!(result.is_err());
        assert!(table.free::<u8>(candidate).is_err());
        assert_eq!(table.resolve::<u8>(first), Ok(Location::new(0)));
    }
    assert_eq!(table.resolve::<u16>(second), Ok(Location::new(1)));
    assert_eq!(table.len(), 2);
}

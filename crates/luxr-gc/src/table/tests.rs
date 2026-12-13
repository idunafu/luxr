use super::*;

#[test]
fn handles_and_slots_fit_in_three_words() {
    assert_eq!(size_of::<GcRef>(), 12);
    assert_eq!(size_of::<Option<GcRef>>(), 12);
    assert_eq!(size_of::<Slot>(), 12);
}

#[test]
fn heap_id_exhaustion_is_permanent() {
    let counter = AtomicU32::new(u32::MAX - 1);
    assert_eq!(HeapId::issue(&counter).unwrap().get(), u32::MAX - 1);
    assert_eq!(HeapId::issue(&counter).unwrap().get(), u32::MAX);
    for _ in 0..2 {
        assert_eq!(HeapId::issue(&counter), Err(HandleError::HeapIdsExhausted));
    }
}

#[test]
fn dropped_tables_do_not_return_their_heap_id() {
    let old = HandleTable::new()
        .unwrap()
        .allocate::<u8>(Location::new(1))
        .unwrap();
    let mut table = HandleTable::new().unwrap();
    let new = table.allocate::<u8>(Location::new(1)).unwrap();
    assert_ne!(old.heap_id(), new.heap_id());
    assert_eq!(table.resolve::<u8>(old), Err(HandleError::WrongHeap));
}

#[test]
fn slot_indices_never_reach_the_free_list_sentinel() {
    let end = u32::MAX as usize;
    assert_eq!(new_index(end - 1), Ok(SlotIndex(u32::MAX - 1)));
    assert_eq!(new_index(end), Err(HandleError::SlotsExhausted));
    assert_eq!(new_index(usize::MAX), Err(HandleError::SlotsExhausted));
}

#[test]
fn rejects_out_of_bounds_indices_without_modifying_the_table() {
    let mut table = HandleTable::new().unwrap();
    let loc = Location::new(0);
    let h = table.allocate::<u8>(loc).unwrap();
    for index in [SlotIndex(1), SlotIndex::END] {
        let invalid = GcRef { index, ..h };
        let error = Err(HandleError::OutOfBounds);
        assert_eq!(table.resolve::<u8>(invalid), error);
        assert_eq!(table.free::<u8>(invalid), error);
        assert_eq!(table.relocate::<u8>(invalid, Location::new(1)), error);
    }
    assert_eq!(table.len(), 1);
    assert_eq!(table.resolve::<u8>(h), Ok(loc));
}

#[test]
fn retiring_the_last_slot_preserves_the_free_list_and_generation_history() {
    let mut table = HandleTable::new().unwrap();
    let neighbor = table.allocate::<u8>(Location::new(0)).unwrap();
    let loc = Location::new(1);
    let first = table.allocate::<u8>(loc).unwrap();
    // 数十億回の解放を省き、最後の再利用の直前から始める。
    let Slot::Occupied { generation, .. } = &mut table.slots[1] else {
        unreachable!()
    };
    *generation = Generation(u32::MAX - 1);
    let old = GcRef {
        generation: *generation,
        ..first
    };
    assert_eq!(table.free::<u8>(old), Ok(loc));
    let last = table.allocate::<u8>(loc).unwrap();
    assert_eq!(last.index(), old.index());
    assert_eq!(last.generation().get(), u32::MAX);

    table.free::<u8>(neighbor).unwrap();
    assert_eq!(table.free::<u8>(last), Ok(loc));
    assert_eq!(table.free::<u8>(last), Err(HandleError::Stale));
    assert!(table.is_empty());
    let reused = table.allocate::<u8>(Location::new(0)).unwrap();
    let fresh = table.allocate::<u8>(loc).unwrap();
    assert_eq!(reused.index(), neighbor.index());
    assert_eq!(fresh.index().get(), 2);
    assert!(matches!(table.slots[1], Slot::Retired));
    for stale in [first, old, last, neighbor] {
        assert_eq!(table.resolve::<u8>(stale), Err(HandleError::Stale));
    }
}

#[test]
fn failed_reservations_leave_both_tables_intact() {
    let mut table = HandleTable::new().unwrap();
    let loc = Location::new(7);
    let h = table.allocate::<u8>(loc).unwrap();
    let before = (table.slots.capacity(), table.kinds.capacity());
    // 実メモリを使い切らず、型表の仮確保と後続のスロット確保を順に失敗させる。
    for (slots, kinds) in [(before.0, usize::MAX), (usize::MAX, before.1)] {
        assert!(table.reserve(slots, kinds).is_err());
        assert_eq!((table.slots.capacity(), table.kinds.capacity()), before);
        assert_eq!(table.len(), 1);
        assert_eq!(table.resolve::<u8>(h), Ok(loc));
    }
    table.reserve(before.0, before.1).unwrap();
    assert!(table.slots.capacity() > before.0);
    assert!(table.kinds.capacity() > before.1);
    assert_eq!(table.resolve::<u8>(h), Ok(loc));
}

#[test]
fn kind_exhaustion_preserves_capacity_and_vacant_slots() {
    let mut table = HandleTable::new().unwrap();
    let loc = Location::new(0);
    let h = table.allocate::<u8>(loc).unwrap();
    table.free::<u8>(h).unwrap();
    // 既存の型で未使用部分を埋め、最後の型番号と枯渇の両方を試す。
    table
        .kinds
        .resize(usize::from(u16::MAX), TypeId::of::<u8>());
    let last = table.allocate::<u16>(loc).unwrap();
    assert_eq!(table.resolve::<u16>(last), Ok(loc));

    // 新しい型を登録できないときは、満杯のスロット表も拡張しない。
    let capacity = table.slots.capacity();
    for i in 1..capacity {
        table.allocate::<u8>(Location::new(i as u32)).unwrap();
    }
    assert_eq!(table.allocate::<u32>(loc), Err(HandleError::KindsExhausted));
    assert_eq!(table.slots.capacity(), capacity);
    assert_eq!(table.len(), capacity);
    assert_eq!(table.resolve::<u16>(last), Ok(loc));

    table.free::<u16>(last).unwrap();
    assert_eq!(table.allocate::<u32>(loc), Err(HandleError::KindsExhausted));
    assert_eq!(table.len(), capacity - 1);
    let reused = table.allocate::<u8>(loc).unwrap();
    assert_eq!(reused.index(), last.index());
    assert_eq!(reused.generation().get(), last.generation().get() + 1);
}

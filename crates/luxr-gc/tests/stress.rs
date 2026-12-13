use luxr_gc::{
    Collector, GcRef, GlobalHeap, HandleError, MarkSweep, Moving, NoGc, ObjectStore, StressMoving,
    Trace,
};
use std::cell::Cell;
use std::collections::HashMap;
use std::mem;
use std::ptr;
use std::rc::Rc;

struct Thread(Vec<GcRef>);

impl Trace for Thread {
    fn trace(&self, visit: &mut dyn FnMut(GcRef)) {
        self.0.iter().copied().for_each(visit);
    }

    fn external_bytes(&self) -> usize {
        self.0.capacity() * size_of::<GcRef>()
    }
}

#[test]
fn each_allocation_and_explicit_collection_moves_only_survivors() -> Result<(), HandleError> {
    struct Buffer(Box<[u8]>, Rc<Cell<usize>>);
    impl Trace for Buffer {
        fn trace(&self, _: &mut dyn FnMut(GcRef)) {}

        fn external_bytes(&self) -> usize {
            self.0.len()
        }
    }
    impl Drop for Buffer {
        fn drop(&mut self) {
            self.1.set(self.1.get() + 1);
        }
    }

    let mut heap = GlobalHeap::new(StressMoving::default())?;
    let drops = Rc::new(Cell::new(0));
    let bytes: Box<[u8]> = Box::new(*b"hello");
    let buffer = bytes.as_ptr();
    let (child, dead) = heap.mutator().scope(|s| {
        let child = s.alloc(Buffer(bytes, drops.clone()))?;
        let before = ptr::from_ref(s.get(child)?);
        let dead = s.alloc(Thread(vec![]))?;
        assert_ne!(ptr::from_ref(s.get(child)?), before);
        s.replace(dead, Thread(vec![dead.handle()]))?;
        Ok::<_, HandleError>((child.handle(), dead.handle()))
    })?;
    assert_eq!(heap.collector().collections(), 2);
    assert_eq!(heap.collector().last_moved(), 1);

    // 未登録の初期値だけが子を保護する。到達不能な循環のスロットは直ちに再利用する。
    let before = heap.store().location::<Buffer>(child)?;
    let saved = heap.mutator().scope(|s| {
        let parent = s.alloc(Thread(vec![child, child]))?;
        s.persist(parent)
    })?;
    let parent = saved.handle();
    assert_ne!(heap.store().location::<Buffer>(child)?, before);
    assert_eq!(parent.index(), dead.index());
    assert_ne!(parent.generation(), dead.generation());
    assert_eq!(heap.store().validate(dead), Err(HandleError::Stale));
    assert_eq!(heap.collector().collections(), 3);
    assert_eq!(heap.collector().last_reclaimed(), 1);
    assert_eq!(heap.collector().last_moved(), 1);

    let stack = &heap.store().get::<Thread>(parent)?.0;
    let slots = stack.as_ptr();
    let total = b"hello".len() + stack.capacity() * size_of::<GcRef>();
    for round in 0..4 {
        let old_parent = heap.store().location::<Thread>(parent)?;
        let old_child = heap.store().location::<Buffer>(child)?;
        heap.mutator().scope(|s| {
            if round % 2 == 0 {
                s.alloc(Thread(vec![]))?;
                Ok(())
            } else {
                s.collect()
            }
        })?;
        assert_eq!(heap.collector().collections(), 4 + round);
        assert_eq!(heap.collector().last_reclaimed(), round % 2);
        assert_eq!(heap.collector().last_moved(), 2);
        let store = heap.store();
        assert_ne!(store.location::<Thread>(parent)?, old_parent);
        assert_ne!(store.location::<Buffer>(child)?, old_child);
        assert_eq!(store.get::<Thread>(parent)?.0, [child, child]);
        assert_eq!(store.get::<Thread>(parent)?.0.as_ptr(), slots);
        assert_eq!(store.get::<Buffer>(child)?.0.as_ref(), b"hello");
        assert_eq!(store.get::<Buffer>(child)?.0.as_ptr(), buffer);
        assert_eq!(store.external_bytes(), total);
        assert_eq!(drops.get(), 0);
        assert!(store.is_graph_consistent());
    }
    drop(saved);
    heap.mutator().scope(|s| s.collect())?;
    assert_eq!(heap.collector().last_reclaimed(), 2);
    assert_eq!(heap.collector().last_moved(), 0);
    assert!(heap.is_empty());
    assert_eq!(heap.store().external_bytes(), 0);
    assert_eq!(drops.get(), 1);
    drop(heap);
    assert_eq!(drops.get(), 1);
    Ok(())
}

#[derive(Default)]
struct Recording<C> {
    gc: C,
    roots: Vec<GcRef>,
    writes: Vec<(GcRef, Vec<GcRef>, Vec<GcRef>)>,
}

impl<C: Collector> Collector for Recording<C> {
    fn should_collect(&mut self, live: usize) -> bool {
        self.gc.should_collect(live)
    }

    fn collect(&mut self, store: &mut ObjectStore, roots: &[GcRef]) -> Result<(), HandleError> {
        self.gc.collect(store, roots)?;
        self.roots = roots.to_vec();
        Ok(())
    }

    fn write_barrier(
        &mut self,
        owner: GcRef,
        old: &[GcRef],
        new: &[GcRef],
    ) -> Result<(), HandleError> {
        self.gc.write_barrier(owner, old, new)?;
        self.writes.push((owner, old.to_vec(), new.to_vec()));
        Ok(())
    }
}

struct Value(usize);

impl Trace for Value {
    fn trace(&self, _: &mut dyn FnMut(GcRef)) {}
}

#[test]
fn every_policy_rejects_invalid_roots_before_changing_the_heap() -> Result<(), HandleError> {
    let mut store = ObjectStore::new()?;
    let foreign = ObjectStore::new()?.allocate(Value(0))?;
    let stale = store.allocate(Value(1))?;
    store.remove::<Value>(stale)?;
    let live = store.allocate(Value(2))?;
    let other = store.allocate(Value(3))?;
    let loc = store.location::<Value>(live)?;
    assert_eq!(live.index(), stale.index());
    let collectors: [&mut dyn Collector; 4] = [
        &mut NoGc,
        &mut Moving,
        &mut MarkSweep::manual(),
        &mut StressMoving::default(),
    ];
    for collector in collectors {
        for (bad, error) in [
            (stale, HandleError::Stale),
            (foreign, HandleError::WrongHeap),
        ] {
            assert_eq!(collector.collect(&mut store, &[live, bad]), Err(error));
            assert_eq!(store.location::<Value>(live)?, loc);
            assert_eq!(store.get::<Value>(other)?.0, 3);
            assert!(store.is_graph_consistent());
        }
    }
    Ok(())
}

#[test]
fn stress_moves_survivors_across_a_page_boundary() -> Result<(), HandleError> {
    let mut store = ObjectStore::new()?;
    let mut collector = StressMoving::default();
    let mut values = Vec::new();
    for i in 0..64 {
        values.push(store.allocate(Value(i))?);
    }
    let owner = store.allocate(Thread(values[..33].to_vec()))?;
    let old_owner = store.location::<Thread>(owner)?;
    let bytes = store.reserved_bytes();
    collector.collect(&mut store, &[owner])?;
    assert!(store.reserved_bytes() > bytes);
    assert_eq!(collector.last_moved(), 34);
    assert_eq!(collector.last_reclaimed(), 31);
    assert_ne!(store.location::<Thread>(owner)?, old_owner);
    assert_eq!(store.get::<Thread>(owner)?.0, values[..33]);
    for (i, &h) in values[..33].iter().enumerate() {
        assert!(store.location::<Value>(h)?.get() >= 33);
        assert_eq!(store.get::<Value>(h)?.0, i);
    }
    for &h in &values[33..] {
        assert_eq!(store.validate(h), Err(HandleError::Stale));
    }
    assert!(store.is_graph_consistent());
    Ok(())
}

struct Transfer(GcRef);

impl Trace for Transfer {
    fn trace(&self, visit: &mut dyn FnMut(GcRef)) {
        visit(self.0);
    }
}

// この模型の各本体には、ルートとヒープ上の辺を合わせてちょうど 1 本の参照がある。
fn check_handoff<C: Collector>(
    heap: &GlobalHeap<Recording<C>>,
    live: &[GcRef],
) -> Result<(), HandleError> {
    let store = heap.store();
    assert!(store.is_graph_consistent());
    assert_eq!(store.len(), live.len());
    let mut incoming = heap.collector().roots.clone();
    for &owner in live {
        store.trace(owner, &mut |child| incoming.push(child))?;
    }
    assert_eq!(incoming.len(), live.len());
    for h in live {
        assert!(incoming.contains(h), "{h:?} missing from {incoming:?}");
    }
    Ok(())
}

fn run_vm<C: Collector + Default>(moving: bool) -> Result<(), HandleError> {
    let mut heap = GlobalHeap::new(Recording::<C>::default())?;
    let (saved, local, transfer, child) = heap.mutator().scope(|s| {
        let thread = s.alloc(Thread(vec![]))?;
        let local = s.alloc(Value(7))?.handle();
        let child = s.alloc(Value(42))?.handle();
        let transfer = s.alloc(Transfer(child))?.handle();
        Ok::<_, HandleError>((s.persist(thread)?, local, transfer, child))
    })?;
    let thread = saved.handle();
    let mut stack = vec![local, transfer];
    heap.mutator().scope(|s| {
        s.add_roots(&stack)?;
        s.collect()
    })?;
    check_handoff(&heap, &[thread, local, transfer, child])?;
    let running = heap.store().location::<Thread>(thread)?;

    // 中断時は転送値を一時退避し、残りのスタックを休止中の Thread に預ける。
    heap.mutator().scope(|s| {
        let pending = s.protect::<Transfer>(transfer)?;
        assert_eq!(stack.pop(), Some(pending.handle()));
        s.scope(|running| {
            running.add_roots(&stack)?;
            let thread = running.restore(&saved)?;
            running.replace(thread, Thread(mem::take(&mut stack)))
        })?;
        s.collect()?;
        assert_eq!(s.get(pending)?.0, child);
        Ok::<_, HandleError>(())
    })?;
    check_handoff(&heap, &[thread, local, transfer, child])?;
    let suspended = heap.store().location::<Thread>(thread)?;
    assert_eq!(running != suspended, moving);
    assert_eq!(heap.store().get::<Thread>(thread)?.0, [local]);
    assert_eq!(heap.store().get::<Value>(child)?.0, 42);

    // 再開時は先に実行中のルートを登録する。転送済みの値とその子は保護しない。
    heap.mutator().scope(|s| {
        let root = s.restore(&saved)?;
        drop(saved);
        stack = s.get(root)?.0.clone();
        s.add_roots(&stack)?;
        s.replace(root, Thread(vec![]))?;
        s.collect()
    })?;
    check_handoff(&heap, &[thread, local])?;
    assert_eq!(
        suspended != heap.store().location::<Thread>(thread)?,
        moving
    );
    assert!(heap.store().get::<Thread>(thread)?.0.is_empty());
    assert_eq!(heap.store().get::<Value>(stack[0])?.0, 7);
    for h in [transfer, child] {
        assert_eq!(heap.store().validate(h), Err(HandleError::Stale));
    }
    heap.mutator().scope(|s| s.collect())?;
    assert!(heap.is_empty());
    Ok(())
}

#[test]
fn vm_stack_changes_hands_without_losing_or_double_counting_values() -> Result<(), HandleError> {
    run_vm::<MarkSweep>(false)?;
    run_vm::<StressMoving>(true)
}

fn scan(store: &ObjectStore) -> Result<HashMap<GcRef, Vec<GcRef>>, HandleError> {
    let mut graph = HashMap::new();
    for owner in store.handles() {
        let mut edges = vec![];
        store.trace(owner, &mut |h| edges.push(h))?;
        graph.insert(owner, edges);
    }
    Ok(graph)
}

fn check_writes<C: Collector + Default>() -> Result<(), HandleError> {
    struct Link(Cell<GcRef>);
    impl Trace for Link {
        fn trace(&self, visit: &mut dyn FnMut(GcRef)) {
            visit(self.0.get());
        }
    }

    let mut heap = GlobalHeap::new(Recording::<C>::default())?;
    let (a, b, owner, link) = heap.mutator().scope(|s| {
        let a = s.alloc(Value(1))?.handle();
        let b = s.alloc(Value(2))?.handle();
        let owner = s.alloc(Thread(vec![a, b, a]))?.handle();
        let link = s.alloc(Link(Cell::new(a)))?.handle();
        Ok::<_, HandleError>((a, b, owner, link))
    })?;
    let mut expected = scan(heap.store())?;
    heap.mutator().scope(|s| {
        s.add_roots(&[a, b, link])?;
        let root = s.protect::<Thread>(owner)?;
        s.replace(root, Thread(vec![b, b]))?;
        s.collect()?;
        s.replace(root, Thread(vec![]))?;
        s.replace(root, Thread(vec![a, b, b]))?;
        s.collect()
    })?;
    let writes = &heap.collector().writes;
    let updates = [vec![b, b], vec![], vec![a, b, b]];
    assert_eq!(writes.len(), updates.len());
    for ((actual, old, new), update) in writes.iter().zip(updates) {
        assert_eq!(*actual, owner);
        assert_eq!(&expected[actual], old);
        assert_eq!(*new, update);
        expected.insert(*actual, new.clone());
    }
    assert_eq!(scan(heap.store())?, expected);

    // Trace の契約を意図的に破る。参照先は有効でも、通知のない所有者に差分が出る。
    heap.store().get::<Link>(link)?.0.set(b);
    assert!(heap.store().is_graph_consistent());
    let actual = scan(heap.store())?;
    assert_ne!(actual, expected);
    assert_eq!(expected[&link], [a]);
    assert_eq!(actual[&link], [b]);
    Ok(())
}

#[test]
fn full_scan_detects_a_write_missing_from_the_barrier_log() -> Result<(), HandleError> {
    check_writes::<MarkSweep>()?;
    check_writes::<StressMoving>()
}

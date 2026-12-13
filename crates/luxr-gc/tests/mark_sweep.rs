use luxr_gc::{GcRef, GlobalHeap, HandleError, MarkSweep, ObjectStore, Trace};
use std::cell::Cell;
use std::ptr;
use std::rc::Rc;

struct Leaf(usize);

impl Trace for Leaf {
    fn trace(&self, _: &mut dyn FnMut(GcRef)) {}
}

struct Node(Vec<GcRef>);

impl Trace for Node {
    fn trace(&self, visit: &mut dyn FnMut(GcRef)) {
        self.0.iter().copied().for_each(visit);
    }

    fn external_bytes(&self) -> usize {
        self.0.capacity() * size_of::<GcRef>()
    }
}

#[test]
fn only_reachable_cycles_survive_and_bodies_stay_in_place() {
    let mut heap = GlobalHeap::new(MarkSweep::manual()).unwrap();
    let (saved, peer, shared, garbage) = heap.mutator().scope(|s| {
        let dead = s.alloc(Node(vec![])).unwrap();
        let leaf = s.alloc(Leaf(0)).unwrap().handle();
        let shared = s.alloc(Leaf(42)).unwrap().handle();
        s.replace(dead, Node(vec![dead.handle(), leaf, shared]))
            .unwrap();
        let head = s.alloc(Node(vec![])).unwrap();
        let peer = s.alloc(Node(vec![head.handle(), shared])).unwrap().handle();
        s.replace(head, Node(vec![peer, shared, shared])).unwrap();
        let saved = s.persist(head).unwrap();
        (saved, peer, shared, [dead.handle(), leaf])
    });
    let head = saved.handle();
    let addresses = |store: &ObjectStore| {
        (
            ptr::from_ref(store.get::<Node>(head).unwrap()),
            ptr::from_ref(store.get::<Node>(peer).unwrap()),
            ptr::from_ref(store.get::<Leaf>(shared).unwrap()),
        )
    };
    let before = addresses(heap.store());
    heap.mutator().scope(|s| s.collect().unwrap());
    assert_eq!(heap.collector().last_reclaimed(), 2);
    assert_eq!(addresses(heap.store()), before);
    assert_eq!(
        heap.store().get::<Node>(head).unwrap().0,
        [peer, shared, shared]
    );
    assert_eq!(heap.store().get::<Node>(peer).unwrap().0, [head, shared]);
    for h in garbage {
        assert_eq!(heap.store().validate(h), Err(HandleError::Stale));
    }
    assert!(heap.store().is_consistent());

    drop(saved);
    heap.mutator().scope(|s| {
        s.add_roots(&[shared, shared]).unwrap();
        s.collect().unwrap();
    });
    assert_eq!(heap.len(), 1);
    assert_eq!(heap.store().get::<Leaf>(shared).unwrap().0, 42);
    assert_eq!(heap.store().external_bytes(), 0);
    heap.mutator().scope(|s| s.collect().unwrap());
    assert!(heap.is_empty());
    assert!(heap.store().is_consistent());
}

#[test]
fn duplicate_edges_in_a_deep_chain_do_not_require_recursion() {
    let depth = if cfg!(miri) { 128 } else { 50_000 };
    let mut heap = GlobalHeap::new(MarkSweep::manual()).unwrap();
    let head = heap.mutator().scope(|s| {
        let mut head = s.alloc(Leaf(42)).unwrap().handle();
        for _ in 0..depth {
            head = s.alloc(Node(vec![head, head])).unwrap().handle();
        }
        head
    });
    assert_eq!(heap.collector().collections(), 0);
    heap.mutator().scope(|s| {
        s.add_roots(&[head]).unwrap();
        s.collect().unwrap();
    });
    assert_eq!(heap.len(), depth + 1);
    heap.mutator().scope(|s| s.collect().unwrap());
    assert_eq!(heap.collector().last_reclaimed(), depth + 1);
    assert!(heap.is_empty());
    assert!(heap.store().is_consistent());
}

#[test]
fn allocation_protects_the_child_before_reusing_a_dead_slot() {
    let mut heap = GlobalHeap::new(MarkSweep::new(2)).unwrap();
    let (child, dead) = heap.mutator().scope(|s| {
        let child = s.alloc(Leaf(42)).unwrap().handle();
        let dead = s.alloc(Leaf(0)).unwrap().handle();
        (child, dead)
    });
    assert_eq!(heap.collector().collections(), 0);
    let parent = heap
        .mutator()
        .scope(|s| s.alloc(Node(vec![child])).unwrap().handle());
    assert_eq!(heap.collector().collections(), 1);
    assert_eq!(heap.collector().last_reclaimed(), 1);
    assert_eq!(parent.index(), dead.index());
    assert_ne!(parent.generation(), dead.generation());
    assert_eq!(heap.store().validate(dead), Err(HandleError::Stale));
    assert_eq!(heap.store().get::<Node>(parent).unwrap().0, [child]);
    assert_eq!(heap.store().get::<Leaf>(child).unwrap().0, 42);
    assert!(heap.store().is_consistent());
}

#[test]
fn threshold_tracks_twice_the_survivors_with_an_initial_floor() {
    let mut heap = GlobalHeap::new(MarkSweep::new(2)).unwrap();
    heap.mutator().scope(|s| {
        for i in 0..4 {
            s.alloc(Leaf(i)).unwrap();
        }
    });
    // 3 件目の直前に 2 件とも残り、次の閾値は 4。
    assert_eq!(heap.collector().collections(), 1);
    assert_eq!(heap.collector().last_reclaimed(), 0);
    heap.mutator().scope(|s| {
        s.alloc(Leaf(4)).unwrap();
        s.alloc(Leaf(5)).unwrap();
    });
    assert_eq!(heap.collector().collections(), 2);
    assert_eq!(heap.collector().last_reclaimed(), 4);
    heap.mutator().scope(|s| {
        s.alloc(Leaf(6)).unwrap();
    });
    assert_eq!(heap.collector().collections(), 3);
    assert_eq!(heap.collector().last_reclaimed(), 2);
    assert_eq!(heap.len(), 1);
}

#[test]
fn zero_threshold_triggers_at_and_above_the_limit() {
    let mut heap = GlobalHeap::new(MarkSweep::new(0)).unwrap();
    heap.mutator().scope(|s| {
        let first = s.alloc(Leaf(1)).unwrap();
        s.alloc(Leaf(2)).unwrap();
        assert_eq!(s.get(first).unwrap().0, 1);
    });
    assert_eq!(heap.collector().collections(), 2);
}

#[test]
fn sweep_drops_each_body_once() {
    struct Counted(Rc<Cell<usize>>);
    impl Trace for Counted {
        fn trace(&self, _: &mut dyn FnMut(GcRef)) {}
    }
    impl Drop for Counted {
        fn drop(&mut self) {
            self.0.set(self.0.get() + 1);
        }
    }

    let drops = Rc::new(Cell::new(0));
    let mut heap = GlobalHeap::new(MarkSweep::manual()).unwrap();
    heap.mutator().scope(|s| {
        s.alloc(Counted(drops.clone())).unwrap();
        s.collect().unwrap();
        assert_eq!(drops.get(), 0);
    });
    heap.mutator().scope(|s| s.collect().unwrap());
    assert_eq!(drops.get(), 1);
    heap.mutator().scope(|s| s.collect().unwrap());
    assert_eq!(heap.collector().last_reclaimed(), 0);
    drop(heap);
    assert_eq!(drops.get(), 1);
}

#[test]
fn invalid_edges_abort_marking_before_sweep_and_allow_retry() {
    struct Link(Rc<Cell<Option<GcRef>>>);
    impl Trace for Link {
        fn trace(&self, visit: &mut dyn FnMut(GcRef)) {
            if let Some(h) = self.0.get() {
                visit(h);
            }
        }
    }

    let mut heap = GlobalHeap::new(MarkSweep::manual()).unwrap();
    let stale = heap.mutator().scope(|s| s.alloc(Leaf(0)).unwrap().handle());
    heap.mutator().scope(|s| s.collect().unwrap());
    let mut other = ObjectStore::new().unwrap();
    let foreign = other.allocate(Leaf(1)).unwrap();
    let edge = Rc::new(Cell::new(None));
    let (root, child) = heap.mutator().scope(|s| {
        let link = s.alloc(Link(edge.clone())).unwrap();
        let child = s.alloc(Leaf(42)).unwrap().handle();
        (s.persist(link).unwrap(), child)
    });
    // Trace の契約を破り、マーク済みのルートと添字だけが一致する不正な辺を作る。
    for (bad, error) in [
        (stale, HandleError::Stale),
        (foreign, HandleError::WrongHeap),
    ] {
        assert_eq!(bad.index(), root.handle().index());
        edge.set(Some(bad));
        assert_eq!(heap.mutator().scope(|s| s.collect()), Err(error));
        assert_eq!(heap.collector().collections(), 1);
        assert_eq!(heap.collector().last_reclaimed(), 1);
        assert_eq!(heap.store().get::<Leaf>(child).unwrap().0, 42);
        assert!(heap.store().is_consistent());
    }
    edge.set(Some(child));
    heap.mutator().scope(|s| s.collect().unwrap());
    assert_eq!(heap.collector().collections(), 2);
    assert_eq!(heap.collector().last_reclaimed(), 0);
    assert_eq!(heap.store().get::<Leaf>(child).unwrap().0, 42);
}

#[test]
fn drop_cannot_publish_a_stale_edge_in_the_pending_allocation() {
    struct Parent(Rc<Cell<Option<GcRef>>>);
    impl Trace for Parent {
        fn trace(&self, visit: &mut dyn FnMut(GcRef)) {
            if let Some(h) = self.0.get() {
                visit(h);
            }
        }
    }
    struct Writer(Rc<Cell<Option<GcRef>>>, GcRef);
    impl Trace for Writer {
        fn trace(&self, visit: &mut dyn FnMut(GcRef)) {
            visit(self.1);
        }
    }
    impl Drop for Writer {
        fn drop(&mut self) {
            self.0.set(Some(self.1));
        }
    }

    let edge = Rc::new(Cell::new(None));
    let mut heap = GlobalHeap::new(MarkSweep::new(2)).unwrap();
    let child = heap.mutator().scope(|s| {
        let h = s.alloc(Leaf(1)).unwrap().handle();
        s.alloc(Writer(edge.clone(), h)).unwrap();
        h
    });
    heap.mutator().scope(|s| {
        assert_eq!(
            s.alloc(Parent(edge.clone())).unwrap_err(),
            HandleError::Stale
        );
        assert_eq!(edge.get(), Some(child));
        s.collect().unwrap();
    });
    assert!(heap.is_empty());
    assert!(heap.store().is_consistent());
}

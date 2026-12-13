use luxr_gc::{GcRef, GlobalHeap, HandleError, Moving, ObjectStore, Trace};
use std::collections::HashSet;
use std::ptr;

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
fn batch_destinations_are_disjoint_from_all_sources_in_each_arena() {
    let mut store = ObjectStore::new().unwrap();
    assert_eq!(store.relocate_all(), Ok(0));

    // 64 セルのページを跨ぎ、途中の 2 件を抜いてハンドルの片方だけ別型で再利用する。
    let mut leaves: Vec<_> = (0..67)
        .map(|i| (store.allocate(Leaf(i)).unwrap(), i))
        .collect();
    let (vacant, _) = leaves.swap_remove(1);
    let (stale, _) = leaves.swap_remove(63);
    store.remove::<Leaf>(vacant).unwrap();
    store.remove::<Leaf>(stale).unwrap();
    let child = leaves[0].0;
    let node = store.allocate(Node(vec![child])).unwrap();
    assert_eq!(node.index(), stale.index());
    assert_ne!(node.generation(), stale.generation());

    let locations = |store: &ObjectStore| {
        leaves
            .iter()
            .map(|&(h, _)| store.location::<Leaf>(h).unwrap())
            .collect::<HashSet<_>>()
    };
    for _ in 0..2 {
        let before = locations(&store);
        let old_node = store.location::<Node>(node).unwrap();
        assert_eq!(store.relocate_all(), Ok(leaves.len() + 1));
        let after = locations(&store);
        assert_eq!(after.len(), leaves.len());
        assert!(before.is_disjoint(&after));
        assert_ne!(store.location::<Node>(node).unwrap(), old_node);
        assert_eq!(store.get::<Node>(node).unwrap().0, [child]);
        for &(h, value) in &leaves {
            assert_eq!(store.get::<Leaf>(h).unwrap().0, value);
        }
        assert_eq!(store.validate(vacant), Err(HandleError::Stale));
        assert_eq!(store.validate(stale), Err(HandleError::Stale));
        assert_eq!(store.location::<Leaf>(node), Err(HandleError::WrongType));
        assert_eq!(store.len(), leaves.len() + 1);
        assert!(store.is_consistent());
    }

    store.remove::<Node>(node).unwrap();
    for (h, value) in leaves {
        assert_eq!(store.remove::<Leaf>(h).unwrap().0, value);
    }
    assert_eq!(store.relocate_all(), Ok(0));
    assert!(store.is_consistent());
}

#[test]
fn moving_preserves_cycles_shared_children_duplicate_edges_and_buffers() {
    let mut heap = GlobalHeap::new(Moving).unwrap();
    let (saved, peer, shared) = heap.mutator().scope(|s| {
        let root = s.alloc(Node(Vec::new())).unwrap();
        let shared = s.alloc(Leaf(42)).unwrap().handle();
        let peer = s.alloc(Node(vec![root.handle(), shared])).unwrap().handle();
        let mut edges = Vec::with_capacity(8);
        edges.extend([root.handle(), peer, shared, shared]);
        s.replace(root, Node(edges)).unwrap();
        (s.persist(root).unwrap(), peer, shared)
    });
    let head = saved.handle();
    let buffers =
        |store: &ObjectStore| [head, peer].map(|h| store.get::<Node>(h).unwrap().0.as_ptr());
    let original_buffers = buffers(heap.store());
    let bytes = heap.store().external_bytes();
    for _ in 0..2 {
        let old_peer = ptr::from_ref(heap.store().get::<Node>(peer).unwrap());
        let old_leaf = ptr::from_ref(heap.store().get::<Leaf>(shared).unwrap());
        heap.mutator().scope(|s| {
            let root = s.restore(&saved).unwrap();
            let old_head = ptr::from_ref(s.get(root).unwrap());
            s.collect().unwrap();
            assert_ne!(ptr::from_ref(s.get(root).unwrap()), old_head);
            assert_eq!(root.handle(), head);
        });
        let store = heap.store();
        let a = store.get::<Node>(head).unwrap();
        assert_eq!(a.0, [head, peer, shared, shared]);
        let b = store.get::<Node>(a.0[1]).unwrap();
        assert_ne!(ptr::from_ref(b), old_peer);
        assert_eq!(b.0, [head, shared]);
        let leaf = store.get::<Leaf>(b.0[1]).unwrap();
        assert_ne!(ptr::from_ref(leaf), old_leaf);
        assert_eq!(leaf.0, 42);
        assert_eq!(buffers(store), original_buffers);
        assert_eq!(store.external_bytes(), bytes);
        assert!(store.is_consistent());
    }
}

#[test]
fn only_explicit_collection_moves_bodies_even_when_no_roots_remain() {
    let mut heap = GlobalHeap::new(Moving).unwrap();
    let (first, second) = heap.mutator().scope(|s| {
        let first = s.alloc(Leaf(1)).unwrap();
        let before = ptr::from_ref(s.get(first).unwrap());
        let second = s.alloc(Leaf(2)).unwrap();
        assert_eq!(ptr::from_ref(s.get(first).unwrap()), before);
        (first.handle(), second.handle())
    });
    let addresses =
        |store: &ObjectStore| [first, second].map(|h| ptr::from_ref(store.get::<Leaf>(h).unwrap()));
    let before = addresses(heap.store());
    heap.mutator().scope(|s| s.collect().unwrap());
    let after = addresses(heap.store());
    assert!(after.iter().all(|address| !before.contains(address)));
    assert_eq!(heap.len(), 2);
    assert_eq!(heap.store().get::<Leaf>(first).unwrap().0, 1);
    assert_eq!(heap.store().get::<Leaf>(second).unwrap().0, 2);
    assert!(heap.store().is_consistent());
}

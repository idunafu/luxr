use luxr_gc::{GcRef, HandleError, Location, ObjectStore, Trace};
use std::cell::Cell;
use std::ptr;
use std::rc::Rc;

struct Leaf(usize);

impl Trace for Leaf {
    fn trace(&self, _: &mut dyn FnMut(GcRef)) {}
}

struct Node {
    children: Vec<GcRef>,
    drops: Rc<Cell<usize>>,
}

impl Trace for Node {
    fn trace(&self, visit: &mut dyn FnMut(GcRef)) {
        self.children.iter().copied().for_each(visit);
    }

    fn external_bytes(&self) -> usize {
        self.children.capacity() * size_of::<GcRef>()
    }
}

impl Drop for Node {
    fn drop(&mut self) {
        self.drops.set(self.drops.get() + 1);
    }
}

// 変更を跨いで本体を借用せず、アドレスは比較にだけ使う。
fn position<T: Trace>(store: &ObjectStore, h: GcRef) -> (Location, *const T) {
    (
        store.location::<T>(h).unwrap(),
        ptr::from_ref(store.get::<T>(h).unwrap()),
    )
}

fn move_and_check<T: Trace>(store: &mut ObjectStore, h: GcRef) {
    let (old, address) = position::<T>(store, h);
    let dest = store.relocate::<T>(h).unwrap();
    let (location, new_address) = position::<T>(store, h);
    assert_eq!(location, dest);
    assert_ne!(location, old);
    assert_ne!(new_address, address);
    assert!(store.is_consistent());
}

#[test]
fn growing_pages_and_moving_one_body_leave_the_others_in_place() {
    let mut store = ObjectStore::new().unwrap();
    assert!(store.is_empty());
    assert_eq!(store.reserved_bytes(), 0);
    let mut leaves = Vec::new();
    // 64 セルのページを 4 枚埋め、移動先も新しいページに確保させる。
    for i in 0..4 * 64 {
        let h = store.allocate(Leaf(i)).unwrap();
        leaves.push((h, position::<Leaf>(&store, h)));
    }
    assert!(store.is_consistent());
    let (moved, (old, address)) = leaves[63];
    assert_eq!(position::<Leaf>(&store, moved), (old, address));
    let reserved = store.reserved_bytes();
    move_and_check::<Leaf>(&mut store, moved);
    assert!(store.reserved_bytes() > reserved);
    assert_eq!(store.len(), leaves.len());

    let replacement = store.allocate(Leaf(999)).unwrap();
    assert_eq!(store.location::<Leaf>(replacement), Ok(old));
    assert_eq!(store.get::<Leaf>(replacement).unwrap().0, 999);
    for (i, (h, before)) in leaves.into_iter().enumerate() {
        assert_eq!(store.get::<Leaf>(h).unwrap().0, i);
        if h != moved {
            assert_eq!(position::<Leaf>(&store, h), before);
        }
    }
    assert!(store.is_consistent());
}

#[test]
fn repeated_moves_preserve_edges_buffer_ownership_and_reserved_bytes() {
    let mut store = ObjectStore::new().unwrap();
    let child = store.allocate(Leaf(42)).unwrap();
    let removed_drops = Rc::new(Cell::new(0));
    let retained_drops = Rc::new(Cell::new(0));
    let mut children = Vec::with_capacity(8);
    children.push(child);
    let buffer = children.as_ptr();
    let bytes = children.capacity() * size_of::<GcRef>();
    let parent = store
        .allocate(Node {
            children,
            drops: Rc::clone(&removed_drops),
        })
        .unwrap();
    let empty = Node {
        children: Vec::with_capacity(17),
        drops: Rc::clone(&retained_drops),
    };
    let reserved = empty.external_bytes();
    store.allocate(empty).unwrap();
    assert_eq!(store.external_bytes(), bytes + reserved);

    move_and_check::<Leaf>(&mut store, child);
    for _ in 0..4 {
        move_and_check::<Node>(&mut store, parent);
        let node = store.get::<Node>(parent).unwrap();
        assert_eq!(node.children.as_ptr(), buffer);
        assert_eq!(node.children, [child]);
        assert_eq!(store.get::<Leaf>(node.children[0]).unwrap().0, 42);
        assert_eq!(store.external_bytes(), bytes + reserved);
        assert_eq!(removed_drops.get(), 0);
        assert_eq!(retained_drops.get(), 0);
    }

    let owned = store.remove::<Node>(parent).unwrap();
    assert_eq!(store.external_bytes(), reserved);
    assert!(store.is_consistent());
    drop(store);
    assert_eq!(retained_drops.get(), 1);
    assert_eq!(removed_drops.get(), 0);
    assert_eq!(owned.children.as_ptr(), buffer);
    assert_eq!(owned.children, [child]);
    drop(owned);
    assert_eq!(removed_drops.get(), 1);
}

fn assert_rejected<T: Trace>(store: &mut ObjectStore, h: GcRef, error: HandleError) {
    let before = (store.len(), store.external_bytes());
    let reserved = store.reserved_bytes();
    assert_eq!(store.get::<T>(h).err(), Some(error));
    assert_eq!(store.location::<T>(h), Err(error));
    assert_eq!(store.relocate::<T>(h), Err(error));
    assert_eq!(store.remove::<T>(h).err(), Some(error));
    assert_eq!((store.len(), store.external_bytes()), before);
    assert_eq!(store.reserved_bytes(), reserved);
    assert!(store.is_consistent());
}

#[test]
fn invalid_handles_leave_live_and_reused_bodies_intact() {
    let mut store = ObjectStore::new().unwrap();
    let mut other = ObjectStore::new().unwrap();
    let foreign = other.allocate(Leaf(99)).unwrap();
    let first = store.allocate(Leaf(1)).unwrap();
    let old = store.location::<Leaf>(first).unwrap();
    let drops = Rc::new(Cell::new(0));
    let neighbor = store
        .allocate(Node {
            children: vec![first],
            drops: Rc::clone(&drops),
        })
        .unwrap();
    let before = position::<Node>(&store, neighbor);
    assert_rejected::<Leaf>(&mut store, foreign, HandleError::WrongHeap);
    assert_rejected::<Node>(&mut store, first, HandleError::WrongType);
    assert_rejected::<Leaf>(&mut store, neighbor, HandleError::WrongType);
    assert_eq!(store.remove::<Leaf>(first).unwrap().0, 1);
    assert_rejected::<Leaf>(&mut store, first, HandleError::Stale);

    let next = store.allocate(Leaf(2)).unwrap();
    assert_eq!(next.index(), first.index());
    assert_ne!(next.generation(), first.generation());
    assert_eq!(store.location::<Leaf>(next), Ok(old));
    assert_rejected::<Leaf>(&mut store, first, HandleError::Stale);
    assert_eq!(store.get::<Leaf>(next).unwrap().0, 2);
    assert_eq!(other.get::<Leaf>(foreign).unwrap().0, 99);
    assert_eq!(position::<Node>(&store, neighbor), before);
    assert_eq!(drops.get(), 0);
    store.remove::<Node>(neighbor).unwrap();
    assert_eq!(drops.get(), 1);
    assert_eq!(store.external_bytes(), 0);

    let retyped = store.allocate(Leaf(3)).unwrap();
    assert_eq!(retyped.index(), neighbor.index());
    move_and_check::<Leaf>(&mut store, retyped);
    assert_rejected::<Node>(&mut store, neighbor, HandleError::Stale);
    assert_eq!(store.remove::<Leaf>(retyped).unwrap().0, 3);
    assert_eq!(store.remove::<Leaf>(next).unwrap().0, 2);
    assert!(store.is_empty());
    assert!(store.is_consistent());
}

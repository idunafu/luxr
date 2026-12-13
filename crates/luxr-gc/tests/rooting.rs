use luxr_gc::{Collector, GcRef, GlobalHeap, HandleError, NoGc, ObjectStore, Trace};
use std::panic::{AssertUnwindSafe, catch_unwind};

struct Leaf(usize);

#[test]
fn reading_an_edge_does_not_make_it_a_root() {
    let mut heap = GlobalHeap::new(luxr_gc::MarkSweep::manual()).unwrap();
    let mut m = heap.mutator();
    let child = m.scope(|s| s.alloc(Leaf(42)).unwrap().handle());
    m.scope(|s| {
        assert_eq!(s.read::<Leaf>(child).unwrap().0, 42);
        assert_eq!(s.validate(child), Ok(()));
        assert_eq!(s.read::<Node>(child).err(), Some(HandleError::WrongType));
        s.collect().unwrap();
        assert_eq!(s.validate(child), Err(HandleError::Stale));
        assert_eq!(s.read::<Leaf>(child).err(), Some(HandleError::Stale));
    });
}

impl Trace for Leaf {
    fn trace(&self, _: &mut dyn FnMut(GcRef)) {}
}

#[derive(Debug, PartialEq)]
struct Node(Vec<GcRef>);

impl Trace for Node {
    fn trace(&self, visit: &mut dyn FnMut(GcRef)) {
        self.0.iter().copied().for_each(visit);
    }
}

#[derive(Default)]
struct Recorder {
    collect_at: Option<usize>,
    checks: Vec<usize>,
    collections: Vec<Vec<GcRef>>,
    barrier_calls: Vec<(GcRef, Vec<GcRef>, Vec<GcRef>)>,
    fail_collection: bool,
    fail_write: bool,
}

impl Recorder {
    // 登録元の列挙順には依存せず、抜けや余分な登録を検出する。
    fn assert_roots(&self, expected: &[&[GcRef]]) {
        assert_eq!(self.collections.len(), expected.len());
        for (actual, &roots) in self.collections.iter().zip(expected) {
            assert_eq!(actual.len(), roots.len());
            for h in roots {
                assert!(actual.contains(h), "{h:?} missing from {actual:?}");
            }
        }
    }
}

impl Collector for Recorder {
    fn should_collect(&mut self, live: usize) -> bool {
        self.checks.push(live);
        self.collect_at == Some(live)
    }

    fn collect(&mut self, store: &mut ObjectStore, roots: &[GcRef]) -> Result<(), HandleError> {
        assert!(store.is_consistent());
        self.collections.push(roots.to_vec());
        if self.fail_collection {
            return Err(HandleError::AllocationFailed);
        }
        Ok(())
    }

    fn write_barrier(
        &mut self,
        owner: GcRef,
        old: &[GcRef],
        new: &[GcRef],
    ) -> Result<(), HandleError> {
        self.barrier_calls.push((owner, old.to_vec(), new.to_vec()));
        if self.fail_write {
            return Err(HandleError::AllocationFailed);
        }
        Ok(())
    }
}

#[test]
fn nested_scopes_restore_outer_roots_on_return_error_and_unwind() {
    let mut heap = GlobalHeap::new(Recorder::default()).unwrap();
    let mut mutator = heap.mutator();
    let (outer, inner) = mutator.scope(|s| {
        let outer = s.alloc(Leaf(1)).unwrap();
        let inner = s.scope(|nested| {
            let root = nested.alloc(Leaf(2)).unwrap();
            nested.collect().unwrap();
            root.handle()
        });
        s.collect().unwrap();

        let result = s.scope(|nested| {
            nested.protect::<Leaf>(inner)?;
            nested.collect()?;
            Err::<(), _>(HandleError::AllocationFailed)
        });
        assert_eq!(result, Err(HandleError::AllocationFailed));
        s.collect().unwrap();

        let panic = catch_unwind(AssertUnwindSafe(|| {
            s.scope(|nested| {
                nested.add_roots(&[inner]).unwrap();
                nested.collect().unwrap();
                panic!("unwind nested scope");
            });
        }));
        assert!(panic.is_err());
        s.collect().unwrap();
        assert_eq!(s.get(outer).unwrap().0, 1);
        (outer.handle(), inner)
    });
    mutator.scope(|s| s.collect().unwrap());
    heap.collector().assert_roots(&[
        &[outer, inner],
        &[outer],
        &[outer, inner],
        &[outer],
        &[outer, inner],
        &[outer],
        &[],
    ]);
}

#[test]
fn restored_root_survives_the_last_persistent_clone() {
    let mut heap = GlobalHeap::new(Recorder::default()).unwrap();
    let original = heap.mutator().scope(|s| {
        let root = s.alloc(Leaf(42)).unwrap();
        s.persist(root).unwrap()
    });
    let h = original.handle();
    let copy = original.clone();
    drop(original);
    assert_eq!(heap.persistent_count(), 1);
    heap.mutator().scope(|s| {
        s.collect().unwrap();
        let restored = s.restore(&copy).unwrap();
        drop(copy);
        s.collect().unwrap();
        assert_eq!(restored.handle(), h);
        assert_eq!(s.get(restored).unwrap().0, 42);
    });
    assert_eq!(heap.persistent_count(), 0);
    heap.mutator().scope(|s| s.collect().unwrap());
    heap.collector().assert_roots(&[&[h], &[h], &[]]);
}

#[test]
fn foreign_roots_are_rejected_and_persistent_can_outlive_its_heap() {
    let mut heap = GlobalHeap::new(NoGc).unwrap();
    let mut other = GlobalHeap::new(Recorder::default()).unwrap();
    let foreign = heap.mutator().scope(|origin| {
        let root = origin.alloc(Leaf(1)).unwrap();
        let saved = origin.persist(root).unwrap();
        other.mutator().scope(|s| {
            let local = s.alloc(Leaf(2)).unwrap();
            assert_eq!(s.get(root).err(), Some(HandleError::WrongHeap));
            assert_eq!(s.persist(root).err(), Some(HandleError::WrongHeap));
            assert_eq!(s.restore(&saved).err(), Some(HandleError::WrongHeap));
            assert_eq!(s.replace(root, Leaf(3)).err(), Some(HandleError::WrongHeap));
            assert_eq!(s.get(local).unwrap().0, 2);
        });
        assert_eq!(origin.get(root).unwrap().0, 1);
        saved
    });
    assert_eq!(heap.persistent_count(), 1);
    drop(heap);
    drop(foreign);
    assert_eq!(other.persistent_count(), 0);
    assert!(other.collector().barrier_calls.is_empty());
}

#[test]
fn allocation_safepoint_includes_children_vm_slots_and_both_root_kinds() {
    let mut heap = GlobalHeap::new(Recorder {
        collect_at: Some(4),
        ..Recorder::default()
    })
    .unwrap();
    let (host, vm, child) = heap.mutator().scope(|s| {
        let host = s.alloc(Leaf(1)).unwrap();
        let vm = s.alloc(Leaf(2)).unwrap();
        let child = s.alloc(Leaf(3)).unwrap();
        (s.persist(host).unwrap(), vm.handle(), child.handle())
    });
    let (local, parent) = heap.mutator().scope(|s| {
        let local = s.alloc(Leaf(4)).unwrap();
        s.add_roots(&[vm]).unwrap();
        let parent = s.alloc(Node(vec![child])).unwrap();
        s.collect().unwrap();
        assert_eq!(s.get(parent).unwrap().0, [child]);
        assert_eq!(s.get(local).unwrap().0, 4);
        (local.handle(), parent.handle())
    });
    assert_eq!(heap.collector().checks, [0, 1, 2, 3, 4]);
    heap.collector().assert_roots(&[
        &[host.handle(), vm, local, child],
        &[host.handle(), vm, local, parent],
    ]);
}

#[test]
fn failed_collection_does_not_publish_the_parent_or_retain_its_children() {
    let mut heap = GlobalHeap::new(Recorder {
        collect_at: Some(2),
        fail_collection: true,
        ..Recorder::default()
    })
    .unwrap();
    let (child, local) = heap.mutator().scope(|s| {
        let child = s.scope(|nested| nested.alloc(Leaf(1)).unwrap().handle());
        let local = s.alloc(Leaf(2)).unwrap();
        assert_eq!(
            s.alloc(Node(vec![child])).err(),
            Some(HandleError::AllocationFailed)
        );
        assert_eq!(s.collect(), Err(HandleError::AllocationFailed));
        assert_eq!(s.get(local).unwrap().0, 2);
        (child, local.handle())
    });
    assert_eq!(heap.len(), 2);
    heap.collector().assert_roots(&[&[child, local], &[local]]);
}

#[test]
fn repeated_replacements_report_all_edges_including_duplicates() {
    let mut heap = GlobalHeap::new(Recorder::default()).unwrap();
    let (owner, a, b) = heap.mutator().scope(|s| {
        let a = s.alloc(Leaf(1)).unwrap().handle();
        let b = s.alloc(Leaf(2)).unwrap().handle();
        let owner = s.alloc(Node(vec![a, b, a])).unwrap();
        let old = s.replace(owner, Node(vec![b, b])).unwrap();
        assert_eq!(old.0, [a, b, a]);
        assert_eq!(s.get(owner).unwrap().0, [b, b]);
        let old = s.replace(owner, Node(vec![owner.handle()])).unwrap();
        assert_eq!(old.0, [b, b]);
        assert_eq!(s.get(owner).unwrap().0, [owner.handle()]);
        (owner.handle(), a, b)
    });
    assert_eq!(heap.collector().checks, [0, 1, 2]);
    assert!(heap.collector().collections.is_empty());
    assert_eq!(
        heap.collector().barrier_calls,
        [
            (owner, vec![a, b, a], vec![b, b]),
            (owner, vec![b, b], vec![owner]),
        ]
    );
}

#[test]
fn rejected_barrier_leaves_the_original_body_and_roots_intact() {
    let mut heap = GlobalHeap::new(Recorder {
        fail_write: true,
        ..Recorder::default()
    })
    .unwrap();
    let (owner, a, b) = heap.mutator().scope(|s| {
        let a = s.alloc(Leaf(1)).unwrap().handle();
        let b = s.scope(|nested| nested.alloc(Leaf(2)).unwrap().handle());
        let owner = s.alloc(Node(vec![a])).unwrap();
        let mut replacement = Node(vec![b]);
        assert_eq!(
            s.swap(owner, &mut replacement),
            Err(HandleError::AllocationFailed)
        );
        assert_eq!(replacement.0, [b]);
        assert_eq!(s.get(owner).unwrap().0, [a]);
        s.collect().unwrap();
        (owner.handle(), a, b)
    });
    assert_eq!(heap.collector().barrier_calls, [(owner, vec![a], vec![b])]);
    heap.collector().assert_roots(&[&[a, owner]]);
}

#[test]
fn bad_handles_do_not_add_partial_roots_allocate_or_trigger_a_barrier() {
    let mut other = GlobalHeap::new(NoGc).unwrap();
    let foreign = other
        .mutator()
        .scope(|s| s.alloc(Leaf(0)).unwrap().handle());
    let mut heap = GlobalHeap::new(Recorder::default()).unwrap();
    let owner = heap.mutator().scope(|s| {
        let child = s.scope(|nested| nested.alloc(Leaf(1)).unwrap().handle());
        let owner = s.alloc(Node(vec![child])).unwrap();
        assert_eq!(s.protect::<Node>(child).err(), Some(HandleError::WrongType));
        assert_eq!(
            s.protect::<Leaf>(foreign).err(),
            Some(HandleError::WrongHeap)
        );
        let edges = vec![child, foreign];
        assert_eq!(s.add_roots(&edges), Err(HandleError::WrongHeap));
        assert_eq!(
            s.alloc(Node(edges.clone())).err(),
            Some(HandleError::WrongHeap)
        );
        assert_eq!(s.replace(owner, Node(edges)), Err(HandleError::WrongHeap));
        assert_eq!(s.get(owner).unwrap().0, [child]);
        s.collect().unwrap();
        owner.handle()
    });
    assert_eq!(heap.len(), 2);
    assert_eq!(heap.collector().checks, [0, 1]);
    assert!(heap.collector().barrier_calls.is_empty());
    heap.collector().assert_roots(&[&[owner]]);
}

#[test]
fn root_follows_relocation_and_the_old_handle_cannot_protect_a_reused_slot() {
    // 対象は Leaf 一つだけ。ルートが外れた後の回収で解放する。
    struct OneLeaf(Option<GcRef>);

    impl Collector for OneLeaf {
        fn collect(&mut self, store: &mut ObjectStore, roots: &[GcRef]) -> Result<(), HandleError> {
            match roots {
                [h] => {
                    let old = store.location::<Leaf>(*h)?;
                    assert_ne!(store.relocate::<Leaf>(*h)?, old);
                    self.0 = Some(*h);
                }
                [] => {
                    store.remove::<Leaf>(self.0.take().unwrap())?;
                }
                _ => panic!("unexpected roots {roots:?}"),
            }
            Ok(())
        }
    }

    let mut heap = GlobalHeap::new(OneLeaf(None)).unwrap();
    let old = heap.mutator().scope(|s| {
        let root = s.alloc(Leaf(1)).unwrap();
        s.collect().unwrap();
        assert_eq!(s.get(root).unwrap().0, 1);
        root.handle()
    });
    heap.mutator().scope(|s| {
        s.collect().unwrap();
        let new = s.alloc(Leaf(2)).unwrap();
        assert_eq!(new.handle().index(), old.index());
        assert_ne!(new.handle().generation(), old.generation());
        assert_eq!(s.protect::<Leaf>(old).err(), Some(HandleError::Stale));
        assert_eq!(s.add_roots(&[old]), Err(HandleError::Stale));
        let owner = s.alloc(Node(vec![new.handle()])).unwrap();
        assert_eq!(s.replace(owner, Node(vec![old])), Err(HandleError::Stale));
        assert_eq!(s.get(owner).unwrap().0, [new.handle()]);
        assert_eq!(s.get(new).unwrap().0, 2);
    });
}

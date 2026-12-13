use luxr_gc::{
    Collector, GcRef, GlobalHeap, HandleError, Location, MarkSweep, ObjectStore, Persistent,
    StressMoving, Trace,
};
use std::collections::BTreeSet;
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};

// 論理 ID は割り当て順。スロットが再利用されても ID は再利用しない。
type Id = usize;

#[derive(Debug)]
enum Op {
    Alloc(Vec<Id>),
    Persist(Id),
    Release(usize),
    Replace(Id, Vec<Id>),
    Collect(Vec<Id>),
    RejectStale { owner: Id, stale: Id },
}

#[derive(Default)]
struct Model {
    edges: Vec<Option<Vec<Id>>>,
    roots: Vec<Id>,
    peak_live: usize,
    collections: usize,
}

impl Model {
    fn apply(&mut self, op: &Op) {
        match op {
            Op::Alloc(children) => {
                // 公開前の親が持つ辺も、この回の一時ルートになる。
                self.collect(children);
                self.edges.push(Some(children.clone()));
                self.peak_live = self.peak_live.max(self.edges.iter().flatten().count());
            }
            Op::Persist(id) => self.roots.push(*id),
            Op::Release(index) => {
                self.roots.swap_remove(*index);
            }
            Op::Replace(id, edges) => self.edges[*id] = Some(edges.clone()),
            Op::Collect(temporary) => self.collect(temporary),
            Op::RejectStale { .. } => {}
        }
    }

    fn collect(&mut self, temporary: &[Id]) {
        self.collections += 1;
        // Trace やハンドル表を使わず、到達集合が増えなくなるまで全辺を走査する。
        let mut reached: BTreeSet<_> = self.roots.iter().chain(temporary).copied().collect();
        loop {
            let before = reached.len();
            for (id, edges) in self.edges.iter().enumerate() {
                if reached.contains(&id) {
                    reached.extend(edges.as_ref().unwrap());
                }
            }
            if reached.len() == before {
                break;
            }
        }
        for (id, edges) in self.edges.iter_mut().enumerate() {
            if !reached.contains(&id) {
                *edges = None;
            }
        }
    }
}

// StressMoving と同じタイミングで MarkSweep にも割り当て直前の回収を行わせる。
struct EveryAlloc(MarkSweep);

impl Collector for EveryAlloc {
    fn should_collect(&mut self, _: usize) -> bool {
        true
    }

    fn collect(&mut self, store: &mut ObjectStore, roots: &[GcRef]) -> Result<(), HandleError> {
        self.0.collect(store, roots)
    }
}

struct Node {
    id: Id,
    edges: Vec<GcRef>,
}

impl Trace for Node {
    fn trace(&self, visit: &mut dyn FnMut(GcRef)) {
        self.edges.iter().copied().for_each(visit);
    }
}

fn handles_for(ids: &[Id], handles: &[GcRef]) -> Vec<GcRef> {
    ids.iter().map(|&id| handles[id]).collect()
}

struct Run<C> {
    heap: GlobalHeap<C>,
    roots: Vec<Persistent<Node>>,
    handles: Vec<GcRef>,
    locations: Vec<Location>,
}

impl<C: Collector> Run<C> {
    fn new(collector: C) -> Self {
        Self {
            heap: GlobalHeap::new(collector).unwrap(),
            roots: Vec::new(),
            handles: Vec::new(),
            locations: Vec::new(),
        }
    }

    fn apply(&mut self, op: &Op) {
        let handles = &mut self.handles;
        // 各操作でスコープを閉じる。次の操作まで保護を持ち越すのは永続ルートだけ。
        self.heap.mutator().scope(|s| match *op {
            Op::Alloc(ref ids) => {
                let id = handles.len();
                let edges = handles_for(ids, handles);
                let root = s.alloc(Node { id, edges }).unwrap();
                handles.push(root.handle());
            }
            Op::Persist(id) => {
                let root = s.protect(handles[id]).unwrap();
                self.roots.push(s.persist(root).unwrap());
            }
            Op::Release(index) => {
                self.roots.swap_remove(index);
            }
            Op::Replace(id, ref ids) => {
                let root = s.protect(handles[id]).unwrap();
                let edges = handles_for(ids, handles);
                s.replace(root, Node { id, edges }).unwrap();
            }
            Op::Collect(ref ids) => {
                if let Some((&id, rest)) = ids.split_first() {
                    let root = s.protect::<Node>(handles[id]).unwrap();
                    s.add_roots(&handles_for(rest, handles)).unwrap();
                    s.collect().unwrap();
                    assert_eq!(s.get(root).unwrap().id, id);
                } else {
                    s.collect().unwrap();
                }
            }
            Op::RejectStale { owner, stale } => {
                let bad = handles[stale];
                assert_eq!(s.protect::<Node>(bad).err(), Some(HandleError::Stale));
                let root = s.protect(handles[owner]).unwrap();
                let node = Node {
                    id: owner,
                    edges: vec![handles[owner], bad],
                };
                assert_eq!(s.replace(root, node).err(), Some(HandleError::Stale));
            }
        });
    }

    fn check(&mut self, model: &Model, moved: bool) {
        let store = self.heap.store();
        assert!(store.is_graph_consistent());
        assert_eq!(store.len(), model.edges.iter().flatten().count());
        assert_eq!(self.heap.persistent_count(), model.roots.len());
        for (root, &id) in self.roots.iter().zip(&model.roots) {
            assert_eq!(root.handle(), self.handles[id]);
        }
        assert_eq!(self.handles.len(), model.edges.len());
        for (id, &handle) in self.handles.iter().enumerate() {
            let Some(edges) = &model.edges[id] else {
                assert_eq!(store.validate(handle), Err(HandleError::Stale), "id={id}");
                continue;
            };
            let node = store.get::<Node>(handle).unwrap();
            assert_eq!(node.id, id);
            assert_eq!(node.edges, handles_for(edges, &self.handles), "id={id}");

            let location = store.location::<Node>(handle).unwrap();
            if id == self.locations.len() {
                // 世代上限には届かないため、空きがあれば必ず再利用できる。
                assert!((handle.index().get() as usize) < model.peak_live);
                self.locations.push(location);
            } else {
                assert_eq!(location != self.locations[id], moved, "id={id}");
                self.locations[id] = location;
            }
        }
    }
}

// xorshift32。操作と対象 ID はモデルだけから選び、両ヒープに同じ列を渡す。
struct Generator(u32);

impl Generator {
    fn index(&mut self, bound: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        self.0 as usize % bound
    }

    fn next(&mut self, model: &Model) -> Op {
        let live: Vec<_> = (0..model.edges.len())
            .filter(|&id| model.edges[id].is_some())
            .collect();
        if live.is_empty() {
            return Op::Alloc(vec![]);
        }
        let id = live[self.index(live.len())];
        let edges = (0..self.index(4))
            .map(|_| live[self.index(live.len())])
            .collect();
        match self.index(11) {
            0..=2 => Op::Alloc(edges),
            3 => Op::Persist(id),
            4 if !model.roots.is_empty() => Op::Release(self.index(model.roots.len())),
            5 | 6 => Op::Replace(id, edges),
            7 => {
                let other = live[self.index(live.len())];
                Op::Replace(id, vec![other, id, other])
            }
            8 if live.len() < model.edges.len() => {
                let stale = model.edges.iter().rposition(Option::is_none).unwrap();
                Op::RejectStale { owner: id, stale }
            }
            _ => Op::Collect(edges),
        }
    }
}

#[test]
fn both_collectors_match_logical_reachability_after_each_step() {
    let (seeds, steps) = if cfg!(miri) { (2, 48) } else { (128, 128) };
    for seed in 1..=seeds {
        let mut history = Vec::new();
        let result = catch_unwind(AssertUnwindSafe(|| {
            let mut generator = Generator(seed);
            let mut model = Model::default();
            let mut fixed = Run::new(EveryAlloc(MarkSweep::manual()));
            let mut moving = Run::new(StressMoving::default());
            for _ in 0..steps {
                history.push(generator.next(&model));
                let op = history.last().unwrap();
                model.apply(op);
                fixed.apply(op);
                moving.apply(op);
                fixed.check(&model, false);
                moving.check(&model, matches!(op, Op::Alloc(_) | Op::Collect(_)));
                assert_eq!(fixed.heap.collector().0.collections(), model.collections);
                assert_eq!(moving.heap.collector().collections(), model.collections);
            }
        }));
        if let Err(error) = result {
            eprintln!(
                "seed={seed}, step={}, operations={history:?}",
                history.len()
            );
            resume_unwind(error);
        }
    }
}

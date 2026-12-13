use luxr_gc::{GcRef, GlobalHeap, HandleError, HandleTable, Location, Moving, ObjectStore, Trace};
use std::io::{self, Write};
use std::path::Path;
use std::process::{Command, Stdio};

fn handle(h: GcRef) -> String {
    format!(
        "⟨{}, {}, {}⟩",
        h.heap_id().get(),
        h.index().get(),
        h.generation().get()
    )
}

// Lean の Table モデルは失敗の種類を区別しない。
fn location(result: Result<Location, HandleError>) -> String {
    match result {
        Ok(p) => format!("some {}", p.get()),
        Err(_) => "none".into(),
    }
}

#[test]
#[ignore = "verification/lean で lake build を実行してから検査する"]
fn handle_trace_matches_lean_table() -> io::Result<()> {
    let mut table = HandleTable::new().unwrap();
    let mut other = HandleTable::new().unwrap();
    let first = table.allocate::<u8>(Location::new(10)).unwrap();
    let foreign = other.allocate::<u8>(Location::new(10)).unwrap();
    let initial = location(table.resolve::<u8>(first));
    let moved = location(table.relocate::<u8>(first, Location::new(20)));
    let wrong_type = location(table.free::<u16>(first));
    let wrong_heap = location(table.relocate::<u8>(foreign, Location::new(30)));
    let after = location(table.resolve::<u8>(first));
    let freed = location(table.free::<u8>(first));
    let vacant = location(table.resolve::<u8>(first));
    let second = table.allocate::<u16>(Location::new(40)).unwrap();
    let stale = location(table.resolve::<u16>(first));
    let current = location(table.resolve::<u16>(second));
    let moved_again = location(table.relocate::<u16>(second, Location::new(50)));
    let after_move = location(table.resolve::<u16>(second));
    let still_stale = location(table.resolve::<u16>(first));
    let old_type = location(table.resolve::<u8>(second));

    // 型キーは u8 に 0、u16 に 1 を対応させる。初回と再割り当てで添字 0 を選ぶ。
    let checks = format!(
        r#"import Luxr.Model.Table
open Luxr
def first : Handle := {first}
def second : Handle := {second}
def other : Handle := {foreign}
#guard ((Table.empty {other_heap}).allocate 0 10 0).2 = some other
def added := (Table.empty {heap}).allocate 0 10 0
#guard added.2 = some first
#guard added.1.resolve first 0 = {initial}
def moved := added.1.relocate first 0 20
#guard moved.2 = {moved}
def wrongType := moved.1.free first 1
#guard wrongType.2 = {wrong_type}
def wrongHeap := wrongType.1.relocate other 0 30
#guard wrongHeap.2 = {wrong_heap}
#guard wrongHeap.1.resolve first 0 = {after}
def freed := wrongHeap.1.free first 0
#guard freed.2 = {freed}
#guard freed.1.resolve first 0 = {vacant}
def reused := freed.1.allocate 0 40 1
#guard reused.2 = some second
#guard reused.1.resolve first 1 = {stale}
#guard reused.1.resolve second 1 = {current}
def movedAgain := reused.1.relocate second 1 50
#guard movedAgain.2 = {moved_again}
#guard movedAgain.1.resolve second 1 = {after_move}
#guard movedAgain.1.resolve first 1 = {still_stale}
#guard movedAgain.1.resolve second 0 = {old_type}
"#,
        heap = table.heap_id().get(),
        other_heap = other.heap_id().get(),
        first = handle(first),
        second = handle(second),
        foreign = handle(foreign),
    );

    check_lean(&checks)
}

fn check_lean(checks: &str) -> io::Result<()> {
    let mut lean = Command::new("lake")
        .current_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../verification/lean"))
        .args(["env", "lean", "--stdin"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    lean.stdin.take().unwrap().write_all(checks.as_bytes())?;
    let output = lean.wait_with_output()?;
    assert!(
        output.status.success(),
        "{checks}\n{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(())
}

// 型番号はこのテストの新規登録順。id は値が同じ本体の取り違えも検出する。
struct Node<const KIND: u16> {
    id: u32,
    data: Vec<u8>,
    refs: Vec<GcRef>,
}

impl<const KIND: u16> Trace for Node<KIND> {
    fn trace(&self, visit: &mut dyn FnMut(GcRef)) {
        self.refs.iter().copied().for_each(visit);
    }
}

fn handles(refs: &[GcRef]) -> String {
    let terms = refs.iter().copied().map(handle).collect::<Vec<_>>();
    format!("[{}]", terms.join(", "))
}

fn snapshot<const KIND: u16>(store: &ObjectStore, h: GcRef) -> (u32, String) {
    let loc = store.location::<Node<KIND>>(h).unwrap().get();
    let n = store.get::<Node<KIND>>(h).unwrap();
    (
        loc,
        format!("⟨{}, {KIND}, {:?}, {}⟩", n.id, n.data, handles(&n.refs)),
    )
}

#[test]
#[ignore = "verification/lean で lake build を実行してから検査する"]
fn moving_preserves_the_same_graph_in_rust_and_lean() -> io::Result<()> {
    let mut heap = GlobalHeap::new(Moving).unwrap();
    let (a, b, c) = heap.mutator().scope(|s| {
        let a = s
            .alloc(Node::<0> {
                id: 1,
                data: vec![42],
                refs: vec![],
            })
            .unwrap();
        let b = s
            .alloc(Node::<0> {
                id: 2,
                data: vec![42],
                refs: vec![a.handle()],
            })
            .unwrap();
        let c = s
            .alloc(Node::<1> {
                id: 3,
                data: vec![0, 255],
                refs: vec![b.handle()],
            })
            .unwrap();
        s.replace(
            a,
            Node::<0> {
                id: 1,
                data: vec![42],
                refs: vec![a.handle(), b.handle(), b.handle(), c.handle()],
            },
        )
        .unwrap();
        (a.handle(), b.handle(), c.handle())
    });
    let (pa, va) = snapshot::<0>(heap.store(), a);
    let (pb, vb) = snapshot::<0>(heap.store(), b);
    let (pc, vc) = snapshot::<1>(heap.store(), c);
    heap.mutator().scope(|s| s.collect().unwrap());
    assert_eq!(heap.len(), 3);
    assert!(heap.store().is_consistent());
    let (qa, wa) = snapshot::<0>(heap.store(), a);
    let (qb, wb) = snapshot::<0>(heap.store(), b);
    let (qc, wc) = snapshot::<1>(heap.store(), c);
    assert!(pa != qa && pb != qb && pc != qc);
    check_lean(&format!(
        r#"import Luxr.Algorithm.Moving
open Luxr
def ha : Handle := {a}
def hb : Handle := {b}
def hc : Handle := {c}
def ta := (Table.empty {heap}).allocate ha.index {pa} 0
def tb := ta.1.allocate hb.index {pb} 0
def tc := tb.1.allocate hc.index {pc} 1
#guard ta.2 = some ha
#guard tb.2 = some hb
#guard tc.2 = some hc
def initial : Heap := ⟨tc.1, fun pos =>
  if pos = ({pa}, 0) then some (ha, {va})
  else if pos = ({pb}, 0) then some (hb, {vb})
  else if pos = ({pc}, 1) then some (hc, {vc})
  else none⟩
#guard initial.alpha ha = some {va}
#guard initial.alpha hb = some {vb}
#guard initial.alpha hc = some {vc}
def moved := initial.relocate [⟨ha, 0, {qa}⟩, ⟨hb, 0, {qb}⟩, ⟨hc, 1, {qc}⟩]
#guard moved.table.resolve ha 0 = some {qa}
#guard moved.table.resolve hb 0 = some {qb}
#guard moved.table.resolve hc 1 = some {qc}
#guard moved.alpha ha = some {wa}
#guard moved.alpha hb = some {wb}
#guard moved.alpha hc = some {wc}
#guard moved.cells ({pa}, 0) = none
#guard moved.cells ({pb}, 0) = none
#guard moved.cells ({pc}, 1) = none
"#,
        a = handle(a),
        b = handle(b),
        c = handle(c),
        heap = heap.heap_id().get()
    ))
}

#[test]
#[ignore = "verification/lean で lake build を実行してから検査する"]
fn mark_and_sweep_match_lean_through_root_changes_and_reuse() -> io::Result<()> {
    compare_collection(luxr_gc::MarkSweep::manual(), false)
}

#[test]
#[ignore = "verification/lean で lake build を実行してから検査する"]
fn stress_matches_lean_through_root_changes_and_reuse() -> io::Result<()> {
    compare_collection(luxr_gc::StressMoving::default(), true)
}

fn compare_collection(collector: impl luxr_gc::Collector, moving: bool) -> io::Result<()> {
    use std::fmt::Write as _;

    let mut heap = GlobalHeap::new(collector).unwrap();
    let node = |id, refs| Node::<0> {
        id,
        data: vec![],
        refs,
    };
    let (live, saved) = heap.mutator().scope(|s| {
        let nodes = [0, 1, 2, 3].map(|i| s.alloc(node(i, vec![])).unwrap());
        let [a, b, c, d] = nodes.map(|r| r.handle());
        let refs = [vec![b, b], vec![a], vec![d, a], vec![c]];
        for (i, children) in refs.into_iter().enumerate() {
            s.replace(nodes[i], node(i as u32, children)).unwrap();
        }
        ([a, b, c, d], s.persist(nodes[0]).unwrap())
    });
    let mut checks = format!(
        "import Luxr.Algorithm.Stress\nopen Luxr\ndef t0 := Table.empty {}\n",
        heap.heap_id().get()
    );
    let mut cells = String::new();
    let before = live.map(|h| heap.store().location::<Node<0>>(h).unwrap().get());
    for (i, &h) in live.iter().enumerate() {
        let (loc, value) = snapshot::<0>(heap.store(), h);
        writeln!(checks, "def h{i} : Handle := {}", handle(h)).unwrap();
        writeln!(checks, "def a{i} := t{i}.allocate h{i}.index {loc} 0").unwrap();
        writeln!(checks, "#guard a{i}.2 = some h{i}").unwrap();
        writeln!(checks, "def t{} := a{i}.1", i + 1).unwrap();
        write!(cells, "if pos = ({loc}, 0) then some (h{i}, {value}) else ").unwrap();
    }
    let args = format!("{} [{}]", handles(&live), handle(saved.handle()));
    writeln!(checks, "def initial : Heap := ⟨t4, fun pos => {cells}none⟩").unwrap();
    writeln!(checks, "def baseline := initial.markSweep {args}").unwrap();
    heap.mutator().scope(|s| s.collect().unwrap());
    assert_eq!(heap.len(), 2);
    assert!(heap.store().is_graph_consistent());
    if moving {
        let moves = heap
            .store()
            .handles()
            .map(|h| {
                let dest = heap.store().location::<Node<0>>(h).unwrap().get();
                format!("⟨{}, 0, {dest}⟩", handle(h))
            })
            .collect::<Vec<_>>()
            .join(", ");
        writeln!(checks, "def first := initial.stress {args} [{moves}]").unwrap();
    } else {
        writeln!(checks, "def first := baseline").unwrap();
    }
    for (i, &h) in live.iter().enumerate() {
        writeln!(checks, "#guard first.alpha h{i} = baseline.alpha h{i}").unwrap();
        if heap.store().validate(h).is_ok() {
            let (loc, body) = snapshot::<0>(heap.store(), h);
            assert_eq!(loc != before[i], moving);
            writeln!(checks, "#guard first.alpha h{i} = some {body}").unwrap();
            writeln!(checks, "#guard first.table.resolve h{i} 0 = some {loc}").unwrap();
        } else {
            writeln!(
                checks,
                "#guard first.table.lookup h{i} = none\n#guard first.alpha h{i} = none"
            )
            .unwrap();
        }
    }
    let remaining = heap.store().handles().collect::<Vec<_>>();
    drop(saved);
    heap.mutator().scope(|s| s.collect().unwrap());
    assert!(heap.is_empty());
    let all = handles(&remaining);
    if moving {
        writeln!(checks, "def second := first.stress {all} [] []").unwrap();
    } else {
        writeln!(checks, "def second := first.markSweep {all} []").unwrap();
    }
    for i in 0..live.len() {
        writeln!(checks, "#guard second.table.lookup h{i} = none").unwrap();
    }
    let h = heap
        .mutator()
        .scope(|s| s.alloc(node(4, vec![])).unwrap().handle());
    let old = live
        .iter()
        .find(|old| old.index() == h.index())
        .expect("reused slot");
    assert_eq!(h.generation().get(), old.generation().get() + 1);
    let loc = heap.store().location::<Node<0>>(h).unwrap().get();
    writeln!(checks, "def reused : Handle := {}", handle(h)).unwrap();
    writeln!(
        checks,
        "def alloc := second.table.allocate reused.index {loc} 0"
    )
    .unwrap();
    writeln!(checks, "#guard alloc.2 = some reused").unwrap();
    for (i, old) in live.into_iter().enumerate() {
        assert_eq!(heap.store().validate(old), Err(HandleError::Stale));
        writeln!(checks, "#guard alloc.1.lookup h{i} = none").unwrap();
    }
    check_lean(&checks)
}

use luxr_gc::{GcRef, HandleError, HandleTable, Location};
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

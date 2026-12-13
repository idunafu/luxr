use crate::mark_sweep::mark;
use crate::{Collector, GcRef, HandleError, ObjectStore};

/// 明示回収のたびに、到達可能性にかかわらず全本体を移す検証用の方針。
#[derive(Default)]
pub struct Moving;

impl Collector for Moving {
    fn collect(&mut self, store: &mut ObjectStore, roots: &[GcRef]) -> Result<(), HandleError> {
        store.validate_roots(roots)?;
        store.relocate_all()?;
        Ok(())
    }
}

/// すべての割り当ての直前と明示回収時に完全回収し、生存本体を必ず移動する。
/// 回収用の作業領域とページの予約は新たな Safepoint を発生させない。
#[derive(Default)]
pub struct StressMoving {
    collections: usize,
    last_moved: usize,
    last_reclaimed: usize,
}

impl StressMoving {
    pub fn collections(&self) -> usize {
        self.collections
    }

    pub fn last_moved(&self) -> usize {
        self.last_moved
    }

    pub fn last_reclaimed(&self) -> usize {
        self.last_reclaimed
    }
}

impl Collector for StressMoving {
    fn should_collect(&mut self, _: usize) -> bool {
        true
    }

    fn collect(&mut self, store: &mut ObjectStore, roots: &[GcRef]) -> Result<(), HandleError> {
        let before = store.len();
        let marked = mark(store, roots)?;
        let moved = store.evacuate(Some(&marked))?;
        self.collections = self.collections.saturating_add(1);
        self.last_moved = moved;
        self.last_reclaimed = before - moved;
        Ok(())
    }
}

//! 強参照を対象に、停止中のヒープ全体を非再帰で走査する。

use crate::{Collector, GcRef, HandleError, ObjectStore};

/// 本体を移動しない完全回収。既定では 1,024 件から割り当て時の回収を始める。
pub struct MarkSweep {
    minimum: usize,
    threshold: usize,
    collections: usize,
    last_reclaimed: usize,
}

impl Default for MarkSweep {
    fn default() -> Self {
        Self::new(1024)
    }
}

impl MarkSweep {
    /// 現在の登録数が閾値以上なら次の割り当ての前に回収する。
    pub fn new(threshold: usize) -> Self {
        Self {
            minimum: threshold,
            threshold,
            collections: 0,
            last_reclaimed: 0,
        }
    }

    /// 明示回収だけを行う。スロット数の上限は usize::MAX 未満。
    pub fn manual() -> Self {
        Self::new(usize::MAX)
    }

    pub fn collections(&self) -> usize {
        self.collections
    }

    pub fn last_reclaimed(&self) -> usize {
        self.last_reclaimed
    }
}

impl Collector for MarkSweep {
    fn should_collect(&mut self, live: usize) -> bool {
        live >= self.threshold
    }

    fn collect(&mut self, store: &mut ObjectStore, roots: &[GcRef]) -> Result<(), HandleError> {
        let marked = mark(store, roots)?;
        self.last_reclaimed = store.sweep(&marked);
        self.collections = self.collections.saturating_add(1);
        self.threshold = self.minimum.max(store.len().saturating_mul(2));
        Ok(())
    }
}

struct Marker {
    marked: Vec<bool>,
    pending: Vec<GcRef>,
}

impl Marker {
    fn new(store: &ObjectStore) -> Result<Self, HandleError> {
        let mut marked = Vec::new();
        let mut pending = Vec::new();
        marked
            .try_reserve_exact(store.slot_count())
            .map_err(|_| HandleError::AllocationFailed)?;
        marked.resize(store.slot_count(), false);
        pending
            .try_reserve_exact(store.len())
            .map_err(|_| HandleError::AllocationFailed)?;
        Ok(Self { marked, pending })
    }

    fn discover(&mut self, store: &ObjectStore, h: GcRef) -> Result<(), HandleError> {
        // 同じ添字の別世代や別ヒープを、すでにマーク済みとして見逃さない。
        store.validate(h)?;
        let seen = &mut self.marked[h.index().get() as usize];
        if !*seen {
            *seen = true;
            self.pending.push(h);
        }
        Ok(())
    }
}

pub(crate) fn mark(store: &ObjectStore, roots: &[GcRef]) -> Result<Vec<bool>, HandleError> {
    let mut marker = Marker::new(store)?;
    for &root in roots {
        marker.discover(store, root)?;
    }
    while let Some(h) = marker.pending.pop() {
        let mut valid = Ok(());
        store.trace(h, &mut |child| {
            if valid.is_ok() {
                valid = marker.discover(store, child);
            }
        })?;
        valid?;
    }
    Ok(marker.marked)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Trace;
    use std::panic::{AssertUnwindSafe, catch_unwind};

    struct Node {
        child: Option<GcRef>,
        fail: bool,
    }

    impl Trace for Node {
        fn trace(&self, visit: &mut dyn FnMut(GcRef)) {
            if let Some(child) = self.child {
                visit(child);
            }
        }
    }

    impl Drop for Node {
        fn drop(&mut self) {
            assert!(!self.fail, "injected drop failure");
        }
    }

    #[test]
    fn unwinding_sweep_finishes_removing_dead_nodes() {
        let mut store = ObjectStore::new().unwrap();
        let mut collector = MarkSweep::manual();
        let a = store
            .allocate(Node {
                child: None,
                fail: true,
            })
            .unwrap();
        let b = store
            .allocate(Node {
                child: Some(a),
                fail: false,
            })
            .unwrap();
        let c = store
            .allocate(Node {
                child: None,
                fail: false,
            })
            .unwrap();
        assert!(catch_unwind(AssertUnwindSafe(|| collector.collect(&mut store, &[c]))).is_err());
        assert!(store.is_consistent());
        assert_eq!(store.validate(a), Err(HandleError::Stale));
        assert_eq!(store.validate(b), Err(HandleError::Stale));
        assert_eq!(store.handles().collect::<Vec<_>>(), [c]);
        collector.collect(&mut store, &[]).unwrap();
        assert!(store.is_empty());
    }

    #[test]
    fn stale_root_cannot_hide_behind_a_marked_index() {
        let mut store = ObjectStore::new().unwrap();
        let node = || Node {
            child: None,
            fail: false,
        };
        let old = store.allocate(node()).unwrap();
        store.remove::<Node>(old).unwrap();
        let new = store.allocate(node()).unwrap();
        assert_eq!(old.index(), new.index());
        assert_eq!(mark(&store, &[new, old]), Err(HandleError::Stale));
    }
}

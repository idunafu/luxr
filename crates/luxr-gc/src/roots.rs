use crate::{GcRef, HandleError, Trace};
use std::fmt;
use std::marker::PhantomData;
use std::rc::{Rc, Weak};

/// スコープ終了まで保護される一時ルート。コピーは同じ登録を使う。
pub struct Root<'s, T: Trace> {
    handle: GcRef,
    // 引数と戻り値の両方に置き、スコープの寿命と対象の型を不変にする。
    marker: PhantomData<fn(&'s T) -> &'s T>,
}

impl<'s, T: Trace> Root<'s, T> {
    pub(crate) fn new(handle: GcRef) -> Self {
        Self {
            handle,
            marker: PhantomData,
        }
    }

    /// ハンドルを取り出す。スコープ終了後の生存は保証しない。
    pub fn handle(self) -> GcRef {
        self.handle
    }
}

impl<T: Trace> Copy for Root<'_, T> {}

impl<T: Trace> Clone for Root<'_, T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<T: Trace> fmt::Debug for Root<'_, T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Root").field(&self.handle).finish()
    }
}

/// スコープを跨いで対象を保護する。最後のクローンの破棄で登録が解除される。
/// ヒープ自体の寿命は延ばさず、ヒープの終了後にも破棄できる。
pub struct Persistent<T: Trace> {
    ticket: Rc<GcRef>,
    marker: PhantomData<fn(T) -> T>,
}

impl<T: Trace> Persistent<T> {
    /// ハンドルのコピーだけでは登録を維持できない。
    pub fn handle(&self) -> GcRef {
        *self.ticket
    }
}

impl<T: Trace> Clone for Persistent<T> {
    fn clone(&self) -> Self {
        Self {
            ticket: Rc::clone(&self.ticket),
            marker: PhantomData,
        }
    }
}

impl<T: Trace> fmt::Debug for Persistent<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Persistent").field(&self.ticket).finish()
    }
}

/// 同じハンドルでも登録ごとに別の Rc を作り、表は弱参照だけを保持する。
#[derive(Default)]
pub(crate) struct Registry {
    tickets: Vec<Weak<GcRef>>,
}

impl Registry {
    pub(crate) fn persist<T: Trace>(&mut self, h: GcRef) -> Result<Persistent<T>, HandleError> {
        if self.tickets.len() == self.tickets.capacity() {
            self.prune();
            self.tickets
                .try_reserve(1)
                .map_err(|_| HandleError::AllocationFailed)?;
        }
        let ticket = Rc::new(h);
        self.tickets.push(Rc::downgrade(&ticket));
        Ok(Persistent {
            ticket,
            marker: PhantomData,
        })
    }

    pub(crate) fn append_live(&mut self, out: &mut Vec<GcRef>) -> Result<(), HandleError> {
        self.prune();
        out.try_reserve(self.tickets.len())
            .map_err(|_| HandleError::AllocationFailed)?;
        out.extend(self.tickets.iter().filter_map(Weak::upgrade).map(|h| *h));
        Ok(())
    }

    pub(crate) fn len(&self) -> usize {
        self.tickets
            .iter()
            .filter(|t| t.strong_count() != 0)
            .count()
    }

    fn prune(&mut self) {
        self.tickets.retain(|t| t.strong_count() != 0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ObjectStore;

    struct Value;

    impl Trace for Value {
        fn trace(&self, _: &mut dyn FnMut(GcRef)) {}
    }

    #[test]
    fn clones_share_one_registration_until_last_drop() {
        let mut store = ObjectStore::new().unwrap();
        let root = Root::<Value>::new(store.allocate(Value).unwrap());
        let mut registry = Registry::default();
        let first = registry.persist::<Value>(root.handle()).unwrap();
        let clone = first.clone();
        assert_eq!(registry.len(), 1);
        drop(first);
        assert_eq!(clone.handle(), root.handle());
        let other = store.allocate(Value).unwrap();
        let mut out = vec![other];
        registry.append_live(&mut out).unwrap();
        assert_eq!(out, [other, root.handle()]);
        drop(clone);
        assert_eq!(registry.len(), 0);
        out.clear();
        registry.append_live(&mut out).unwrap();
        assert!(out.is_empty());
        assert!(registry.tickets.is_empty());
    }

    #[test]
    fn expired_registrations_are_reused_even_without_scanning() {
        let mut store = ObjectStore::new().unwrap();
        let h = store.allocate(Value).unwrap();
        let mut registry = Registry::default();
        let kept = registry.persist::<Value>(h).unwrap();
        let second = registry.persist::<Value>(h).unwrap();
        assert_eq!(registry.len(), 2);
        drop(second);
        let capacity = registry.tickets.capacity();
        for _ in 0..2 * capacity {
            drop(registry.persist::<Value>(h).unwrap());
        }
        assert_eq!(registry.tickets.capacity(), capacity);
        assert_eq!(registry.len(), 1);
        drop(registry);
        drop(store);
        assert_eq!(kept.handle(), h);
    }
}

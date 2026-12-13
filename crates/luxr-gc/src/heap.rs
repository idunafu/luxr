//! 停止中にだけヒープをコレクタに貸し出す、単一スレッドの実行境界。

use crate::roots::Registry;
use crate::{GcRef, HandleError, HeapId, ObjectStore, Persistent, Root, Trace};

/// 回収方式を静的に選ぶ。回収中に Mutator は実行されない。
pub trait Collector {
    /// 各割り当ての直前に呼ぶ。明示回収はこの判定を経由しない。
    fn should_collect(&mut self, _live: usize) -> bool {
        false
    }

    /// 無効なルートは変更前に拒否する。ルートと、そこから強参照で到達できる対象を維持する。
    fn collect(&mut self, store: &mut ObjectStore, roots: &[GcRef]) -> Result<(), HandleError>;

    /// 参照列は重複を含む。失敗時は本体を変更せず、記録も残さないこと。
    fn write_barrier(
        &mut self,
        _owner: GcRef,
        _old: &[GcRef],
        _new: &[GcRef],
    ) -> Result<(), HandleError> {
        Ok(())
    }
}

/// 回収を行わない比較用の方針。
#[derive(Default)]
pub struct NoGc;

impl Collector for NoGc {
    fn collect(&mut self, store: &mut ObjectStore, roots: &[GcRef]) -> Result<(), HandleError> {
        store.validate_roots(roots)
    }
}

/// ハンドル表、本体、永続ルート、回収方針を所有する。
pub struct GlobalHeap<C> {
    store: ObjectStore,
    persistent: Registry,
    collector: C,
}

impl<C: Collector> GlobalHeap<C> {
    pub fn new(collector: C) -> Result<Self, HandleError> {
        Ok(Self {
            store: ObjectStore::new()?,
            persistent: Registry::default(),
            collector,
        })
    }

    pub fn heap_id(&self) -> HeapId {
        self.store.heap_id()
    }

    pub fn len(&self) -> usize {
        self.store.len()
    }

    pub fn is_empty(&self) -> bool {
        self.store.is_empty()
    }

    pub fn persistent_count(&self) -> usize {
        self.persistent.len()
    }

    pub fn collector(&self) -> &C {
        &self.collector
    }

    /// 借用中は新しい Mutator や Safepoint を開始できない。
    pub fn store(&self) -> &ObjectStore {
        &self.store
    }

    pub fn mutator(&mut self) -> Mutator<'_, C> {
        Mutator {
            heap: self,
            roots: Vec::new(),
        }
    }
}

/// スレッド側の一時ルートをまとめる。ヒープには排他的に接続する。
pub struct Mutator<'h, C> {
    heap: &'h mut GlobalHeap<C>,
    roots: Vec<GcRef>,
}

impl<C: Collector> Mutator<'_, C> {
    /// スコープを閉じた後はハンドルを再検査してから使う。
    ///
    /// ```
    /// use luxr_gc::{GcRef, GlobalHeap, HandleError, NoGc, Trace};
    /// struct Leaf(u32);
    /// impl Trace for Leaf { fn trace(&self, _: &mut dyn FnMut(GcRef)) {} }
    /// let mut heap = GlobalHeap::new(NoGc)?;
    /// let mut m = heap.mutator();
    /// let saved = m.scope(|s| {
    ///     let root = s.alloc(Leaf(42))?;
    ///     s.persist(root)
    /// })?;
    /// m.scope(|s| {
    ///     let root = s.restore(&saved)?;
    ///     s.collect()?;
    ///     assert_eq!(s.get(root)?.0, 42);
    ///     Ok::<(), HandleError>(())
    /// })?;
    /// # Ok::<(), HandleError>(())
    /// ```
    ///
    /// ```compile_fail
    /// use luxr_gc::{GcRef, GlobalHeap, NoGc, Trace};
    /// struct Leaf;
    /// impl Trace for Leaf { fn trace(&self, _: &mut dyn FnMut(GcRef)) {} }
    /// let mut heap = GlobalHeap::new(NoGc).unwrap();
    /// let escaped = heap.mutator().scope(|s| s.alloc(Leaf).unwrap());
    /// ```
    pub fn scope<R>(&mut self, f: impl for<'s> FnOnce(&mut Scope<'s, C>) -> R) -> R {
        enter(self.heap, &mut self.roots, f)
    }
}

fn enter<C, R>(
    heap: &mut GlobalHeap<C>,
    roots: &mut Vec<GcRef>,
    f: impl for<'s> FnOnce(&mut Scope<'s, C>) -> R,
) -> R {
    let base = roots.len();
    f(&mut Scope { heap, roots, base })
}

/// 一時ルートはネスト、早期リターン、巻き戻しでもこの範囲に限って有効。
pub struct Scope<'s, C> {
    heap: &'s mut GlobalHeap<C>,
    roots: &'s mut Vec<GcRef>,
    base: usize,
}

impl<C> Drop for Scope<'_, C> {
    fn drop(&mut self) {
        self.roots.truncate(self.base);
    }
}

impl<'s, C: Collector> Scope<'s, C> {
    pub fn scope<R>(&mut self, f: impl for<'inner> FnOnce(&mut Scope<'inner, C>) -> R) -> R {
        enter(self.heap, self.roots, f)
    }

    /// VM の実行スタック等のスナップショットをスコープの終わりまで保護する。
    pub fn add_roots(&mut self, handles: &[GcRef]) -> Result<(), HandleError> {
        self.heap.store.validate_roots(handles)?;
        self.roots
            .try_reserve(handles.len())
            .map_err(|_| HandleError::AllocationFailed)?;
        self.roots.extend_from_slice(handles);
        Ok(())
    }

    pub fn protect<T: Trace>(&mut self, h: GcRef) -> Result<Root<'s, T>, HandleError> {
        self.heap.store.location::<T>(h)?;
        self.add_roots(&[h])?;
        Ok(Root::new(h))
    }

    pub fn persist<T: Trace>(&mut self, root: Root<'_, T>) -> Result<Persistent<T>, HandleError> {
        self.heap.store.location::<T>(root.handle())?;
        self.heap.persistent.persist(root.handle())
    }

    pub fn restore<T: Trace>(&mut self, saved: &Persistent<T>) -> Result<Root<'s, T>, HandleError> {
        self.protect(saved.handle())
    }

    /// 借用を持ったまま次の割り当てや回収を行えない。
    ///
    /// ```compile_fail,E0502
    /// use luxr_gc::{GcRef, GlobalHeap, NoGc, Trace};
    /// struct Leaf(u32);
    /// impl Trace for Leaf { fn trace(&self, _: &mut dyn FnMut(GcRef)) {} }
    /// let mut heap = GlobalHeap::new(NoGc).unwrap();
    /// heap.mutator().scope(|s| {
    ///     let root = s.alloc(Leaf(42)).unwrap();
    ///     let borrowed = s.get(root).unwrap();
    ///     s.alloc(Leaf(43)).unwrap();
    ///     assert_eq!(borrowed.0, 42);
    /// });
    /// ```
    pub fn get<T: Trace>(&self, root: Root<'_, T>) -> Result<&T, HandleError> {
        self.read(root.handle())
    }

    /// ルートに登録せずに現在の本体を短く借りる。割り当てや GC を跨げない。
    ///
    /// ```compile_fail,E0502
    /// use luxr_gc::{GcRef, GlobalHeap, Moving, Trace};
    /// struct Leaf(u32);
    /// impl Trace for Leaf { fn trace(&self, _: &mut dyn FnMut(GcRef)) {} }
    /// let mut heap = GlobalHeap::new(Moving).unwrap();
    /// heap.mutator().scope(|s| {
    ///     let h = s.alloc(Leaf(42)).unwrap().handle();
    ///     let body = s.read::<Leaf>(h).unwrap();
    ///     s.collect().unwrap();
    ///     assert_eq!(body.0, 42);
    /// });
    /// ```
    pub fn read<T: Trace>(&self, h: GcRef) -> Result<&T, HandleError> {
        self.heap.store.get(h)
    }

    /// ハンドルのヒープと世代を検査する。生存期間は延長しない。
    pub fn validate(&self, h: GcRef) -> Result<(), HandleError> {
        self.heap.store.validate(h)
    }

    /// 初期化に使う子も回収対象から保護し、公開とルート登録を一緒に行う。
    pub fn alloc<T: Trace>(&mut self, value: T) -> Result<Root<'s, T>, HandleError> {
        let children = edges(&self.heap.store, &value)?;
        self.roots
            .try_reserve(1)
            .map_err(|_| HandleError::AllocationFailed)?;
        if self.heap.collector.should_collect(self.heap.len()) {
            self.collect_with(children)?;
            // 回収中の Drop が未登録の本体と共有するデータを変更した可能性がある。
            visit_edges(&value, |h| self.heap.store.validate(h))?;
        }
        let h = self.heap.store.allocate(value)?;
        self.roots.push(h);
        Ok(Root::new(h))
    }

    /// 全参照の検査とバリアが成功した後、再入も GC も挟まず本体を交換する。
    pub fn replace<T: Trace>(&mut self, root: Root<'_, T>, mut value: T) -> Result<T, HandleError> {
        self.swap(root, &mut value)?;
        Ok(value)
    }

    /// バリア失敗時にも呼び出し側に本体の所有権を残す。成功時は以前の本体を返す。
    /// スコープ外の本体から辿る参照は次の割り当てまでに別途保護する。
    pub fn swap<T: Trace>(&mut self, root: Root<'_, T>, value: &mut T) -> Result<(), HandleError> {
        let current = self.get(root)?;
        if current.is_immutable() {
            return Err(HandleError::Immutable);
        }
        let old = edges(&self.heap.store, current)?;
        let new = edges(&self.heap.store, value)?;
        self.heap
            .collector
            .write_barrier(root.handle(), &old, &new)?;
        self.heap.store.swap(root.handle(), value)
    }

    pub fn collect(&mut self) -> Result<(), HandleError> {
        self.collect_with(Vec::new())
    }

    fn collect_with(&mut self, mut roots: Vec<GcRef>) -> Result<(), HandleError> {
        roots
            .try_reserve(self.roots.len())
            .map_err(|_| HandleError::AllocationFailed)?;
        roots.extend_from_slice(self.roots);
        self.heap.persistent.append_live(&mut roots)?;
        self.heap.collector.collect(&mut self.heap.store, &roots)?;
        self.heap.store.validate_roots(&roots)
    }
}

fn visit_edges<T: Trace>(
    value: &T,
    mut visit: impl FnMut(GcRef) -> Result<(), HandleError>,
) -> Result<(), HandleError> {
    let mut result = Ok(());
    value.trace(&mut |h| {
        if result.is_ok() {
            result = visit(h);
        }
    });
    result
}

fn edges<T: Trace>(store: &ObjectStore, value: &T) -> Result<Vec<GcRef>, HandleError> {
    let mut edges = Vec::new();
    visit_edges(value, |h| {
        store.validate(h)?;
        edges
            .try_reserve(1)
            .map_err(|_| HandleError::AllocationFailed)?;
        edges.push(h);
        Ok(())
    })?;
    Ok(edges)
}

//! 型ごとに本体のサイズが異なるため、型消去はアリーナ単位で行う。

use crate::arena::Arena;
use crate::{GcRef, HandleError, HandleTable, HeapId, Location};
use std::any::Any;

/// オブジェクトから辿れる強参照を、重複も含めて列挙する。
///
/// 走査中にオブジェクトを変更しない。内部可変性を持つ型も、登録後に
/// 参照を変更するときはヒープの更新 API を使う。
pub trait Trace: 'static {
    fn trace(&self, visit: &mut dyn FnMut(GcRef));

    /// 本体の外で所有するバッファの予約容量（バイト数）。
    fn external_bytes(&self) -> usize {
        0
    }
}

trait ErasedArena: Any {
    fn len(&self) -> usize;
    fn reserved_bytes(&self) -> usize;
    fn external_bytes(&self) -> usize;
    fn check(&self, handles: &HandleTable, kind: usize) -> bool;
    fn reserve_destinations(&mut self) -> Result<(), HandleError>;
    fn evacuate_into(&mut self, plan: &mut Vec<(Location, Location)>, handles: &mut HandleTable);
}

impl<T: Trace> ErasedArena for Arena<T> {
    fn len(&self) -> usize {
        self.len()
    }

    fn reserved_bytes(&self) -> usize {
        size_of::<Self>().saturating_add(self.reserved_bytes())
    }

    fn external_bytes(&self) -> usize {
        self.iter().fold(0usize, |total, (_, _, body)| {
            total.saturating_add(body.external_bytes())
        })
    }

    fn check(&self, handles: &HandleTable, kind: usize) -> bool {
        handles.matches_kind::<T>(kind)
            && self.is_consistent()
            && self
                .iter()
                .all(|(loc, h, _)| matches!(handles.lookup(h), Ok((p, k)) if p == loc && usize::from(k) == kind))
    }

    fn reserve_destinations(&mut self) -> Result<(), HandleError> {
        self.ensure_free(self.len())
    }

    fn evacuate_into(&mut self, plan: &mut Vec<(Location, Location)>, handles: &mut HandleTable) {
        self.evacuate(plan, |h, dest| {
            handles
                .relocate::<T>(h, dest)
                .expect("valid back-reference");
        });
    }
}

/// GC の下層で、ハンドルと本体の対応を管理する。単独では生存判定を行わない。
pub struct ObjectStore {
    handles: HandleTable,
    // 添字はハンドル表の型番号。新しい型は割り当て成功時に両方に登録する。
    arenas: Vec<Box<dyn ErasedArena>>,
}

impl ObjectStore {
    pub fn new() -> Result<Self, HandleError> {
        Ok(Self {
            handles: HandleTable::new()?,
            arenas: Vec::new(),
        })
    }

    pub fn heap_id(&self) -> HeapId {
        self.handles.heap_id()
    }

    pub fn len(&self) -> usize {
        self.handles.len()
    }

    pub fn is_empty(&self) -> bool {
        self.handles.is_empty()
    }

    /// ハンドル表、アリーナ表、ページの動的な予約容量。アロケータの管理領域は含まない。
    pub fn reserved_bytes(&self) -> usize {
        let bytes = self
            .handles
            .reserved_bytes()
            .saturating_add(self.arenas.capacity() * size_of::<Box<dyn ErasedArena>>());
        self.arenas
            .iter()
            .fold(bytes, |n, a| n.saturating_add(a.reserved_bytes()))
    }

    pub fn external_bytes(&self) -> usize {
        self.arenas
            .iter()
            .fold(0usize, |n, a| n.saturating_add(a.external_bytes()))
    }

    /// 本体を登録する。既存オブジェクトの位置を変えない。
    pub fn allocate<T: Trace>(&mut self, value: T) -> Result<GcRef, HandleError> {
        if let Some(arena) = self
            .arenas
            .iter_mut()
            .find_map(|a| (a.as_mut() as &mut dyn Any).downcast_mut::<Arena<T>>())
        {
            return Self::insert(&mut self.handles, arena, value);
        }
        self.arenas
            .try_reserve(1)
            .map_err(|_| HandleError::AllocationFailed)?;
        let mut arena = Box::new(Arena::new());
        let h = Self::insert(&mut self.handles, &mut arena, value)?;
        self.arenas.push(arena);
        Ok(h)
    }

    fn insert<T: Trace>(
        handles: &mut HandleTable,
        arena: &mut Arena<T>,
        value: T,
    ) -> Result<GcRef, HandleError> {
        arena.ensure_free(1)?;
        let loc = arena.next_free().expect("reserved a vacant cell");
        let h = handles.allocate::<T>(loc)?;
        // ここからはメモリ確保も利用側コードの呼び出しもない。
        let actual = arena.insert(h, value);
        debug_assert_eq!(loc, actual);
        Ok(h)
    }

    pub fn location<T: Trace>(&self, h: GcRef) -> Result<Location, HandleError> {
        self.handles.resolve::<T>(h)
    }

    /// 強参照を辿る際、型を知らなくてもヒープと世代を検査できる。
    pub fn validate(&self, h: GcRef) -> Result<(), HandleError> {
        self.handles.lookup(h).map(|_| ())
    }

    // バリア通知が成功した直後にだけ呼ぶ。
    pub(crate) fn replace<T: Trace>(&mut self, h: GcRef, value: T) -> Result<T, HandleError> {
        let (loc, kind) = self.handles.checked::<T>(h)?;
        let arena = Self::checked_arena::<T>(&mut self.arenas, kind, loc, h)?;
        Ok(arena.replace(loc, value))
    }

    pub fn get<T: Trace>(&self, h: GcRef) -> Result<&T, HandleError> {
        let (loc, kind) = self.handles.checked::<T>(h)?;
        let arena = (self.arenas[usize::from(kind)].as_ref() as &dyn Any)
            .downcast_ref::<Arena<T>>()
            .ok_or(HandleError::WrongType)?;
        let (_, body) = arena
            .get(loc)
            .filter(|(back, _)| *back == h)
            .ok_or(HandleError::Stale)?;
        Ok(body)
    }

    fn checked_arena<T: Trace>(
        arenas: &mut [Box<dyn ErasedArena>],
        kind: u16,
        loc: Location,
        h: GcRef,
    ) -> Result<&mut Arena<T>, HandleError> {
        let arena = (arenas[usize::from(kind)].as_mut() as &mut dyn Any)
            .downcast_mut::<Arena<T>>()
            .ok_or(HandleError::WrongType)?;
        if !matches!(arena.get(loc), Some((back, _)) if back == h) {
            return Err(HandleError::Stale);
        }
        Ok(arena)
    }

    /// 空きセルへ所有権を移し、移動後の位置を返す。ハンドルと世代は維持する。
    pub fn relocate<T: Trace>(&mut self, h: GcRef) -> Result<Location, HandleError> {
        let (loc, kind) = self.handles.checked::<T>(h)?;
        let arena = Self::checked_arena::<T>(&mut self.arenas, kind, loc, h)?;
        arena.ensure_free(1)?;
        let dest = arena.move_one(loc);
        self.handles
            .relocate::<T>(h, dest)
            .expect("validated handle");
        Ok(dest)
    }

    /// 全本体を移動前には空いていた別のセルに移し、移動した件数を返す。
    /// 予約に失敗しても移動を開始せず、それまでに増設したページは再利用する。
    pub fn relocate_all(&mut self) -> Result<usize, HandleError> {
        let largest = self.arenas.iter().map(|a| a.len()).max().unwrap_or(0);
        let mut plan = Vec::new();
        plan.try_reserve_exact(largest)
            .map_err(|_| HandleError::AllocationFailed)?;
        for arena in &mut self.arenas {
            arena.reserve_destinations()?;
        }
        // すべての型で予約が成功した。ここから先は利用側の Trace や Drop も呼ばない。
        for arena in &mut self.arenas {
            arena.evacuate_into(&mut plan, &mut self.handles);
        }
        Ok(self.len())
    }

    /// 登録を解除してから本体の所有権を返す。
    pub fn remove<T: Trace>(&mut self, h: GcRef) -> Result<T, HandleError> {
        let (loc, kind) = self.handles.checked::<T>(h)?;
        let arena = Self::checked_arena::<T>(&mut self.arenas, kind, loc, h)?;
        self.handles.free::<T>(h)?;
        Ok(arena.remove(loc).1)
    }

    /// 各本体から逆引きして元の位置と照合し、空きリストと登録数も検査する。
    pub fn is_consistent(&self) -> bool {
        self.handles.is_consistent(self.arenas.len())
            && self.arenas.iter().map(|a| a.len()).sum::<usize>() == self.len()
            && self
                .arenas
                .iter()
                .enumerate()
                .all(|(i, a)| a.check(&self.handles, i))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Value<const ID: u8>;

    impl<const ID: u8> Trace for Value<ID> {
        fn trace(&self, _: &mut dyn FnMut(GcRef)) {}
    }

    #[test]
    fn later_reservation_failure_does_not_move_earlier_arenas() {
        let mut store = ObjectStore::new().unwrap();
        // どちらも移動先のために新しいページが必要。
        let mut objects = Vec::new();
        for _ in 0..33 {
            let a = store.allocate(Value::<0>).unwrap();
            let b = store.allocate(Value::<1>).unwrap();
            objects.push((a, b, store.location::<Value<0>>(a).unwrap()));
        }
        let reserved = store.reserved_bytes();
        let second = (store.arenas[1].as_mut() as &mut dyn Any)
            .downcast_mut::<Arena<Value<1>>>()
            .unwrap();
        second.fail_next_growth = true;
        assert_eq!(store.relocate_all(), Err(HandleError::AllocationFailed));
        assert!(store.reserved_bytes() > reserved);
        assert!(store.is_consistent());
        for &(a, b, loc) in &objects {
            assert_eq!(store.location::<Value<0>>(a), Ok(loc));
            assert_eq!(store.location::<Value<1>>(b), Ok(loc));
        }
        assert_eq!(store.relocate_all(), Ok(objects.len() * 2));
        assert!(store.is_consistent());
    }

    #[test]
    fn consistency_checks_arena_order_even_when_empty() {
        let mut store = ObjectStore::new().unwrap();
        let a = store.allocate(Value::<0>).unwrap();
        let b = store.allocate(Value::<1>).unwrap();
        store.arenas.swap(0, 1);
        assert!(!store.is_consistent());
        store.arenas.swap(0, 1);
        store.remove::<Value<0>>(a).unwrap();
        store.remove::<Value<1>>(b).unwrap();
        assert!(store.is_consistent());
        store.arenas.swap(0, 1);
        assert!(!store.is_consistent());
    }
}

use crate::slot::{self, Slot};
use crate::{Generation, Location, SlotIndex};
use std::any::TypeId;
use std::collections::TryReserveError;
use std::fmt;
use std::num::NonZeroU32;
use std::sync::atomic::{AtomicU32, Ordering};

#[cfg(kani)]
mod proofs;
#[cfg(test)]
mod tests;

/// 表を破棄した後も同じ ID は発行しない。
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct HeapId(NonZeroU32);

impl HeapId {
    pub const fn get(self) -> u32 {
        self.0.get()
    }

    fn issue(counter: &AtomicU32) -> Result<Self, HandleError> {
        // 0 は枯渇を表す終端。ID の発行はオブジェクトの公開や同期には使わない。
        counter
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |id| {
                (id != 0).then(|| id.wrapping_add(1))
            })
            .ok()
            .and_then(NonZeroU32::new)
            .map(Self)
            .ok_or(HandleError::HeapIdsExhausted)
    }
}

/// 移動に耐えるハンドル。コピーしても対象の生存期間は延びない。
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct GcRef {
    heap: HeapId,
    index: SlotIndex,
    generation: Generation,
}

const _: () = {
    assert!(size_of::<GcRef>() == 12);
};

impl GcRef {
    pub const fn heap_id(self) -> HeapId {
        self.heap
    }

    pub const fn index(self) -> SlotIndex {
        self.index
    }

    pub const fn generation(self) -> Generation {
        self.generation
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HandleError {
    WrongHeap,
    OutOfBounds,
    Stale,
    WrongType,
    Immutable,
    HeapIdsExhausted,
    SlotsExhausted,
    KindsExhausted,
    AllocationFailed,
}

impl fmt::Display for HandleError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::WrongHeap => "handle belongs to a different heap",
            Self::OutOfBounds => "slot index is out of bounds",
            Self::Stale => "handle is no longer valid",
            Self::WrongType => "object type does not match",
            Self::Immutable => "object cannot be replaced after publication",
            Self::HeapIdsExhausted => "no heap IDs left",
            Self::SlotsExhausted => "no slot indices left",
            Self::KindsExhausted => "no object kind IDs left",
            Self::AllocationFailed => "cannot reserve GC storage",
        })
    }
}

impl std::error::Error for HandleError {}

/// オブジェクト本体の確保・解放・位置の重複防止は型別アリーナが担当する。
///
/// ```
/// use luxr_gc::{HandleError, HandleTable, Location};
///
/// let mut table = HandleTable::new()?;
/// let h = table.allocate::<String>(Location::new(17))?;
/// table.relocate::<String>(h, Location::new(5))?;
/// assert_eq!(table.resolve::<String>(h)?.get(), 5);
/// table.free::<String>(h)?;
/// assert_eq!(table.resolve::<String>(h), Err(HandleError::Stale));
/// # Ok::<(), HandleError>(())
/// ```
#[derive(Debug)]
pub struct HandleTable {
    heap: HeapId,
    slots: Vec<Slot>,
    free_head: SlotIndex,
    occupied: usize,
    // スロットには型表への u16 添字だけを置く。
    kinds: Vec<TypeId>,
}

impl HandleTable {
    /// 空の表を生成する。ヒープ ID の枯渇後は生成できない。
    pub fn new() -> Result<Self, HandleError> {
        static NEXT_ID: AtomicU32 = AtomicU32::new(1);
        Ok(Self {
            heap: HeapId::issue(&NEXT_ID)?,
            slots: Vec::new(),
            free_head: SlotIndex::END,
            occupied: 0,
            kinds: Vec::new(),
        })
    }

    pub fn heap_id(&self) -> HeapId {
        self.heap
    }

    /// 解放済みと使用停止中のスロットを除いた件数。
    pub fn len(&self) -> usize {
        self.occupied
    }

    pub fn is_empty(&self) -> bool {
        self.occupied == 0
    }

    pub(crate) fn reserved_bytes(&self) -> usize {
        self.slots.capacity() * size_of::<Slot>() + self.kinds.capacity() * size_of::<TypeId>()
    }

    pub(crate) fn matches_kind<T: 'static>(&self, kind: usize) -> bool {
        self.kinds.get(kind) == Some(&TypeId::of::<T>())
    }

    pub(crate) fn slot_count(&self) -> usize {
        self.slots.len()
    }

    pub(crate) fn occupied_at(&self, index: usize) -> Option<(GcRef, Location, u16)> {
        let Slot::Occupied {
            generation,
            location,
            kind,
        } = self.slots[index]
        else {
            return None;
        };
        let h = GcRef {
            heap: self.heap,
            index: SlotIndex(index as u32),
            generation,
        };
        Some((h, location, kind))
    }

    pub(crate) fn is_consistent(&self, kinds: usize) -> bool {
        if self.kinds.len() != kinds {
            return false;
        }
        let mut occupied = 0;
        let mut free = 0usize;
        for entry in &self.slots {
            match *entry {
                Slot::Occupied { kind, .. } if usize::from(kind) < kinds => occupied += 1,
                Slot::Occupied { .. } => return false,
                Slot::Vacant { .. } => free += 1,
                Slot::Retired => (),
            }
        }
        let mut head = self.free_head;
        for _ in 0..free {
            let Some(Slot::Vacant { next, .. }) = self.slots.get(head.get() as usize) else {
                return false;
            };
            head = *next;
        }
        head == SlotIndex::END && occupied == self.len()
    }

    /// 型と位置を登録する。失敗しても登録、空きリスト、両表の予約容量は変化しない。
    pub fn allocate<T: 'static>(&mut self, location: Location) -> Result<GcRef, HandleError> {
        let fresh = self.free_head == SlotIndex::END;
        let (index, generation, next) = if fresh {
            (new_index(self.slots.len())?, Generation(0), SlotIndex::END)
        } else {
            let head = self.free_head;
            let Slot::Vacant { generation, next } = self.slots[head.get() as usize] else {
                unreachable!("free list must point to a vacant slot")
            };
            (head, generation, next)
        };

        let ty = TypeId::of::<T>();
        let existing = self.kinds.iter().position(|&kind| kind == ty);
        let kind = u16::try_from(existing.unwrap_or(self.kinds.len()))
            .map_err(|_| HandleError::KindsExhausted)?;
        self.reserve(usize::from(fresh), usize::from(existing.is_none()))
            .map_err(|_| HandleError::AllocationFailed)?;
        if existing.is_none() {
            self.kinds.push(ty);
        }
        let entry = Slot::Occupied {
            generation,
            location,
            kind,
        };
        if fresh {
            self.slots.push(entry);
        } else {
            self.slots[index.get() as usize] = entry;
        }
        self.free_head = next;
        self.occupied += 1;
        Ok(GcRef {
            heap: self.heap,
            index,
            generation,
        })
    }

    /// 現在の位置を型で照合する。位置を GC 越しにキャッシュしてはならない。
    pub fn resolve<T: 'static>(&self, handle: GcRef) -> Result<Location, HandleError> {
        self.checked::<T>(handle).map(|(location, _)| location)
    }

    /// 登録を解除して元の位置を返す。世代の履歴は末尾でも破棄しない。
    pub fn free<T: 'static>(&mut self, handle: GcRef) -> Result<Location, HandleError> {
        let location = self.resolve::<T>(handle)?;
        let replacement = slot::release(handle.generation, self.free_head);
        self.slots[handle.index.get() as usize] = replacement;
        if let Slot::Vacant { .. } = replacement {
            self.free_head = handle.index;
        }
        self.occupied -= 1;
        Ok(location)
    }

    /// 本体の移動に合わせて格納位置だけを更新し、元の位置を返す。
    pub fn relocate<T: 'static>(
        &mut self,
        handle: GcRef,
        location: Location,
    ) -> Result<Location, HandleError> {
        let (old, kind) = self.checked::<T>(handle)?;
        self.slots[handle.index.get() as usize] = Slot::Occupied {
            generation: handle.generation,
            location,
            kind,
        };
        Ok(old)
    }

    pub(crate) fn lookup(&self, handle: GcRef) -> Result<(Location, u16), HandleError> {
        if handle.heap != self.heap {
            return Err(HandleError::WrongHeap);
        }
        let entry = self
            .slots
            .get(handle.index.get() as usize)
            .ok_or(HandleError::OutOfBounds)?;
        slot::lookup(*entry, handle.generation).ok_or(HandleError::Stale)
    }

    pub(crate) fn checked<T: 'static>(
        &self,
        handle: GcRef,
    ) -> Result<(Location, u16), HandleError> {
        let (location, kind) = self.lookup(handle)?;
        if self.kinds[usize::from(kind)] != TypeId::of::<T>() {
            return Err(HandleError::WrongType);
        }
        Ok((location, kind))
    }

    fn reserve(&mut self, slots: usize, kinds: usize) -> Result<(), TryReserveError> {
        let grow_slots = slots > self.slots.capacity() - self.slots.len();
        let grow_kinds = kinds > self.kinds.capacity() - self.kinds.len();
        match (grow_slots, grow_kinds) {
            (false, false) => Ok(()),
            (true, false) => self.slots.try_reserve(slots),
            (false, true) => self.kinds.try_reserve(kinds),
            (true, true) => {
                // 型表の交換をスロット確保の成功まで保留する。
                let mut replacement = Vec::new();
                replacement.try_reserve(self.kinds.len().saturating_add(kinds))?;
                self.slots.try_reserve(slots)?;
                replacement.extend_from_slice(&self.kinds);
                self.kinds = replacement;
                Ok(())
            }
        }
    }
}

fn new_index(len: usize) -> Result<SlotIndex, HandleError> {
    if len >= SlotIndex::END.get() as usize {
        return Err(HandleError::SlotsExhausted);
    }
    Ok(SlotIndex(len as u32))
}

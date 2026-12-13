//! luxr の GC とハンドル管理。

#![forbid(unsafe_code)]

mod arena;
mod heap;
mod mark_sweep;
mod moving;
mod roots;
mod slot;
mod storage;
mod table;

pub use heap::{Collector, GlobalHeap, Mutator, NoGc, Scope};
pub use mark_sweep::MarkSweep;
pub use moving::{Moving, StressMoving};
pub use roots::{Persistent, Root};
pub use slot::{Generation, Location, SlotIndex};
pub use storage::{ObjectStore, Trace};
pub use table::{GcRef, HandleError, HandleTable, HeapId};

/// スロット解放時に、次の割り当てで使う世代を返す。
///
/// `None` の場合はスロットを永久に使用停止にする。
/// 世代を 0 に戻すと、解放済みのハンドルが再び有効になり得る。
pub const fn next_generation(current: u32) -> Option<u32> {
    current.checked_add(1)
}

#[cfg(kani)]
#[kani::proof]
fn generation_advances_or_retires() {
    let current: u32 = kani::any();
    match next_generation(current) {
        Some(next) => assert_eq!(u64::from(next), u64::from(current) + 1),
        None => assert_eq!(current, u32::MAX),
    }
}

#[cfg(test)]
mod tests {
    use super::next_generation;

    #[test]
    fn advances_from_zero() {
        assert_eq!(next_generation(0), Some(1));
    }

    #[test]
    fn allows_last_generation_then_retires() {
        assert_eq!(next_generation(u32::MAX - 1), Some(u32::MAX));
        assert_eq!(next_generation(u32::MAX), None);
    }
}

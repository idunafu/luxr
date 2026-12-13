//! 型別アリーナの格納位置と、ハンドル表の 1 スロットの状態遷移。

use crate::next_generation;

/// ヒープ内のハンドル表の添字。オブジェクトが移動しても変わらない。
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct SlotIndex(pub(crate) u32);

impl SlotIndex {
    /// 空きリストの終端。発行するハンドルの添字には使わない。
    pub(crate) const END: Self = Self(u32::MAX);

    pub const fn get(self) -> u32 {
        self.0
    }
}

/// 同じスロットでの割り当てを区別する世代番号。
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct Generation(pub(crate) u32);

impl Generation {
    pub const fn get(self) -> u32 {
        self.0
    }
}

/// 型別アリーナ内の位置。移動後はハンドルから改めて取得する。
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct Location(u32);

impl Location {
    pub const fn new(index: u32) -> Self {
        Self(index)
    }

    pub const fn get(self) -> u32 {
        self.0
    }
}

/// 空きリストのリンクを空きスロット自身に格納し、解放時の割り当てを避ける。
#[derive(Clone, Copy, Debug)]
pub(crate) enum Slot {
    Vacant {
        generation: Generation,
        next: SlotIndex,
    },
    Occupied {
        generation: Generation,
        location: Location,
        kind: u16,
    },
    Retired,
}

/// ハンドル表がヒープと添字を検査した後の、世代による絞り込み。
pub(crate) fn lookup(entry: Slot, generation: Generation) -> Option<(Location, u16)> {
    match entry {
        Slot::Occupied {
            generation: current,
            location,
            kind,
        } if current.0 == generation.0 => Some((location, kind)),
        _ => None,
    }
}

pub(crate) fn release(generation: Generation, next: SlotIndex) -> Slot {
    match next_generation(generation.0) {
        Some(number) => Slot::Vacant {
            generation: Generation(number),
            next,
        },
        None => Slot::Retired,
    }
}

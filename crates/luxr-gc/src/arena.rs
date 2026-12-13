//! 型別の固定長ページ。空きセルが次の空き位置を、使用中のセルが逆引きを持つ。

use crate::{GcRef, HandleError, Location};
use std::mem;

const PAGE_LEN: usize = 64;

fn page_capacity(occupied: usize, free: usize) -> Result<usize, HandleError> {
    let end = occupied
        .checked_add(free)
        .and_then(|n| n.checked_next_multiple_of(PAGE_LEN))
        .ok_or(HandleError::SlotsExhausted)?;
    if end != 0 {
        u32::try_from(end - 1).map_err(|_| HandleError::SlotsExhausted)?;
    }
    Ok(end)
}

fn vacancies_before_sweep(occupied: usize, survivors: usize) -> usize {
    // スイープで空くセルも移動先として使える。生存本体の元のセルは数えない。
    survivors.saturating_sub(occupied - survivors)
}

#[cfg(kani)]
#[kani::proof]
fn evacuation_capacity_covers_disjoint_survivors() {
    let occupied = kani::any::<u32>() as usize;
    let survivors = kani::any::<u32>() as usize;
    kani::assume(survivors <= occupied);
    let free = vacancies_before_sweep(occupied, survivors);
    // スイープ直前に全本体、直後に全生存本体の移動元と移動先が必要。
    let required = occupied.max(2 * survivors);
    match page_capacity(occupied, free) {
        Ok(capacity) => {
            assert!(capacity >= required && capacity - required < PAGE_LEN);
            assert_eq!(capacity % PAGE_LEN, 0);
            assert!(capacity <= u32::MAX as usize + 1);
        }
        Err(_) => {
            assert!(required > u32::MAX as usize + 1);
        }
    }
}

enum Cell<T> {
    Vacant(Option<Location>),
    Occupied(GcRef, T),
}

pub(crate) struct Arena<T> {
    // 内側の Vec は作成後に伸縮しない。外側の再確保では本体が動かない。
    pages: Vec<Vec<Cell<T>>>,
    free_head: Option<Location>,
    occupied: usize,
    #[cfg(test)]
    pub(crate) fail_next_growth: bool,
}

impl<T> Arena<T> {
    pub(crate) fn new() -> Self {
        Self {
            pages: Vec::new(),
            free_head: None,
            occupied: 0,
            #[cfg(test)]
            fail_next_growth: false,
        }
    }

    pub(crate) fn len(&self) -> usize {
        self.occupied
    }

    pub(crate) fn reserved_bytes(&self) -> usize {
        self.pages.capacity() * size_of::<Vec<Cell<T>>>()
            + self.pages.iter().map(Vec::capacity).sum::<usize>() * size_of::<Cell<T>>()
    }

    /// count 個以上の空きを用意する。失敗時は予約容量も変更しない。
    pub(crate) fn ensure_free(&mut self, count: usize) -> Result<(), HandleError> {
        let start = self.pages.len() * PAGE_LEN;
        if count <= start - self.occupied {
            return Ok(());
        }
        let end = page_capacity(self.occupied, count)?;

        let mut pages = self.reserve_pages((end - start) / PAGE_LEN)?;
        let mut i = start;
        for page in &mut pages {
            for _ in 0..PAGE_LEN {
                i += 1;
                let next = if i == end {
                    self.free_head
                } else {
                    Some(Location::new(i as u32))
                };
                page.push(Cell::Vacant(next));
            }
        }
        self.pages.append(&mut pages);
        self.free_head = Some(Location::new(start as u32));
        Ok(())
    }

    fn reserve_pages(&mut self, extra: usize) -> Result<Vec<Vec<Cell<T>>>, HandleError> {
        #[cfg(test)]
        if mem::take(&mut self.fail_next_growth) {
            return Err(HandleError::AllocationFailed);
        }
        // 全ページの確保が成功するまで、既存のページ表の拡張を保留する。
        let mut pages = Vec::new();
        pages
            .try_reserve_exact(extra)
            .map_err(|_| HandleError::AllocationFailed)?;
        for _ in 0..extra {
            let mut page = Vec::new();
            page.try_reserve_exact(PAGE_LEN)
                .map_err(|_| HandleError::AllocationFailed)?;
            pages.push(page);
        }
        self.pages
            .try_reserve(extra)
            .map_err(|_| HandleError::AllocationFailed)?;
        Ok(pages)
    }

    pub(crate) fn next_free(&self) -> Option<Location> {
        self.free_head
    }

    pub(crate) fn reserve_moves(&mut self, survivors: usize) -> Result<(), HandleError> {
        self.ensure_free(vacancies_before_sweep(self.len(), survivors))
    }

    fn cell(&self, loc: Location) -> Option<&Cell<T>> {
        let i = loc.get() as usize;
        self.pages.get(i / PAGE_LEN)?.get(i % PAGE_LEN)
    }

    fn cell_mut(&mut self, loc: Location) -> &mut Cell<T> {
        let i = loc.get() as usize;
        &mut self.pages[i / PAGE_LEN][i % PAGE_LEN]
    }

    pub(crate) fn get(&self, loc: Location) -> Option<(GcRef, &T)> {
        match self.cell(loc)? {
            Cell::Occupied(handle, value) => Some((*handle, value)),
            Cell::Vacant(_) => None,
        }
    }

    pub(crate) fn replace(&mut self, loc: Location, value: T) -> T {
        let Cell::Occupied(_, body) = self.cell_mut(loc) else {
            unreachable!("validated occupied cell")
        };
        mem::replace(body, value)
    }

    fn pop_free(&mut self) -> Location {
        let loc = self
            .next_free()
            .expect("ensure_free must precede allocation");
        let Some(&Cell::Vacant(next)) = self.cell(loc) else {
            unreachable!("free list must point to a vacant cell")
        };
        self.free_head = next;
        loc
    }

    pub(crate) fn insert(&mut self, handle: GcRef, value: T) -> Location {
        let loc = self.pop_free();
        *self.cell_mut(loc) = Cell::Occupied(handle, value);
        self.occupied += 1;
        loc
    }

    pub(crate) fn remove(&mut self, loc: Location) -> (GcRef, T) {
        let vacant = Cell::Vacant(self.free_head);
        let Cell::Occupied(handle, value) = mem::replace(self.cell_mut(loc), vacant) else {
            unreachable!("only occupied cells can be removed")
        };
        self.free_head = Some(loc);
        self.occupied -= 1;
        (handle, value)
    }

    /// 元のセルを空きに戻す前に移動先を取り出し、本体と逆引きを一緒に移す。
    pub(crate) fn move_one(&mut self, old: Location) -> Location {
        let dest = self.pop_free();
        self.move_to(old, dest);
        dest
    }

    fn move_to(&mut self, old: Location, dest: Location) -> GcRef {
        let vacant = Cell::Vacant(self.free_head);
        let entry = mem::replace(self.cell_mut(old), vacant);
        let Cell::Occupied(h, _) = entry else {
            unreachable!("only occupied cells can be moved")
        };
        *self.cell_mut(dest) = entry;
        self.free_head = Some(old);
        h
    }

    /// 全移動先を空きリストから先に外し、元のセルを同じ回で再利用しない。
    /// 呼び出し側で全型の移動先と、最大の型に必要な作業領域を予約しておく。
    pub(crate) fn evacuate(
        &mut self,
        plan: &mut Vec<(Location, Location)>,
        mut publish: impl FnMut(GcRef, Location),
    ) {
        plan.clear();
        debug_assert!(plan.capacity() >= self.len());
        let mut free = self.free_head;
        for (old, _, _) in self.iter() {
            let dest = free.expect("reserved a destination per object");
            let Some(&Cell::Vacant(next)) = self.cell(dest) else {
                unreachable!("free list must point to a vacant cell")
            };
            plan.push((old, dest));
            free = next;
        }
        self.free_head = free;
        for &(old, dest) in plan.iter() {
            let h = self.move_to(old, dest);
            publish(h, dest);
        }
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = (Location, GcRef, &T)> {
        self.pages
            .iter()
            .flatten()
            .enumerate()
            .filter_map(|(i, cell)| match cell {
                Cell::Occupied(handle, value) => Some((Location::new(i as u32), *handle, value)),
                Cell::Vacant(_) => None,
            })
    }

    pub(crate) fn is_consistent(&self) -> bool {
        if self.pages.iter().any(|page| page.len() != PAGE_LEN)
            || self.iter().count() != self.occupied
        {
            return false;
        }
        // 全空きセルの個数を上限にすれば、訪問済みの集合を作らずに循環も検出できる。
        let mut head = self.free_head;
        for _ in 0..self.pages.len() * PAGE_LEN - self.occupied {
            let Some(&Cell::Vacant(next)) = head.and_then(|loc| self.cell(loc)) else {
                return false;
            };
            head = next;
        }
        head.is_none()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::HandleTable;
    use std::ptr;

    #[test]
    fn growth_preserves_addresses_and_all_free_cells() {
        let mut arena = Arena::new();
        let mut table = HandleTable::new().unwrap();
        arena.ensure_free(0).unwrap();
        assert_eq!(arena.reserved_bytes(), 0);
        assert_eq!(arena.next_free(), None);
        arena.ensure_free(1).unwrap();
        let loc = arena.next_free().unwrap();
        let h = table.allocate::<String>(loc).unwrap();
        assert_eq!(arena.insert(h, String::from("first")), loc);
        let address = ptr::from_ref(arena.get(loc).unwrap().1);
        let reserved = arena.reserved_bytes();
        arena.ensure_free(PAGE_LEN - 1).unwrap();
        assert_eq!(arena.reserved_bytes(), reserved);

        // 既存ページにも空きがある状態で、ページ表の再確保を発生させる。
        let count = arena.pages.capacity() * PAGE_LEN;
        arena.ensure_free(count).unwrap();
        assert!(arena.reserved_bytes() > reserved);
        assert_eq!(ptr::from_ref(arena.get(loc).unwrap().1), address);
        assert_eq!(arena.get(Location::new(u32::MAX)), None);
        assert!(arena.is_consistent());
        let total = count + PAGE_LEN;
        for _ in 1..total {
            let next = arena.next_free().unwrap();
            let handle = table.allocate::<String>(next).unwrap();
            assert_eq!(arena.insert(handle, String::new()), next);
        }
        assert_eq!(arena.next_free(), None);
        assert_eq!(arena.len(), total);
        assert_eq!(arena.iter().count(), total);
        assert!(arena.is_consistent());

        arena.ensure_free(1).unwrap();
        let reserved = arena.reserved_bytes();
        let dest = arena.next_free().unwrap();
        assert_eq!(arena.move_one(loc), dest);
        assert_eq!(arena.get(loc), None);
        let (owner, value) = arena.get(dest).unwrap();
        assert_eq!(owner, h);
        assert_eq!(value, "first");
        assert_ne!(ptr::from_ref(value), address);
        assert_eq!(arena.next_free(), Some(loc));
        assert_eq!(arena.len(), total);
        assert_eq!(arena.remove(dest), (h, String::from("first")));
        assert_eq!(arena.next_free(), Some(dest));
        assert_eq!(arena.len(), total - 1);
        assert_eq!(arena.reserved_bytes(), reserved);
        assert!(arena.is_consistent());
    }

    #[test]
    fn reservation_failures_preserve_pages_and_free_list() {
        let mut arena = Arena::new();
        arena.ensure_free(1).unwrap();
        let loc = arena.next_free().unwrap();
        let h = HandleTable::new().unwrap().allocate::<()>(loc).unwrap();
        arena.insert(h, ());
        let before = (arena.reserved_bytes(), arena.next_free());
        assert_eq!(
            arena.ensure_free(usize::MAX),
            Err(HandleError::SlotsExhausted)
        );
        assert_eq!(
            arena.ensure_free((u32::MAX as usize).saturating_add(1)),
            Err(HandleError::SlotsExhausted)
        );
        assert!(matches!(
            arena.reserve_pages(usize::MAX),
            Err(HandleError::AllocationFailed)
        ));
        assert_eq!((arena.reserved_bytes(), arena.next_free()), before);
        assert_eq!(arena.get(loc), Some((h, &())));
        assert!(arena.is_consistent());
    }

    #[test]
    fn consistency_check_rejects_broken_links_and_cycles() {
        let mut arena = Arena::<()>::new();
        arena.ensure_free(1).unwrap();
        let loc = arena.next_free().unwrap();
        for next in [None, Some(Location::new(u32::MAX)), Some(loc)] {
            *arena.cell_mut(loc) = Cell::Vacant(next);
            assert!(!arena.is_consistent());
        }
    }
}

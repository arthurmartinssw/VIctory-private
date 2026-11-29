//! Command allocators shared by host lists.
//!
//! Each host list and each prelude had an allocator of its own. On an RX 7600
//! one costs 1.00 MB of the memory the card shares with the PC as soon as a
//! list is opened with it, whatever the list records
//! (`examples/allocator_cost.rs`): 1,100 to 1,600 of them held up to 1.6 GB of
//! the 7.4 GB a 16 GB PC may share, and the game died for want of it entering
//! the world (census, 2026-11-29). Lists recorded one after another may share
//! an allocator: only one of them may be open at a time, and it is reset once
//! all of them have run.

use std::sync::{Arc, Mutex};

use windows::Win32::Graphics::Direct3D12::*;

use super::{Host, allocator_trim, now_ms, retire};

/// Lists that share an allocator (`VICTORY_ALLOCATOR_SHARE`; 8 on a small
/// host, else 1: each its own).
pub(crate) fn share() -> u32 {
    static SHARE: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
    *SHARE.get_or_init(|| {
        let set = std::env::var("VICTORY_ALLOCATOR_SHARE").ok().and_then(|v| v.trim().parse::<u64>().ok());
        crate::residency::scaled_default(set, 8, 1).clamp(1, 64) as u32
    })
}

/// An allocator and when it was made.
struct Shelf(ID3D12CommandAllocator, u64);

// SAFETY: a D3D12 object, recorded through by one thread at a time (a shelf
// is taken out while a list is open with it).
unsafe impl Send for Shelf {}
// SAFETY: as above.
unsafe impl Sync for Shelf {}

/// The shelves no list is open with, and the lists recorded into each since
/// its last reset. A list holds its shelf until it is reset or goes (all its
/// submissions have run then): one only this holds has nothing that runs.
static SHELVES: Shelves = Mutex::new(Vec::new());
type Shelves = Mutex<Vec<(Arc<Shelf>, u32)>>;

/// The most shelves kept that nothing runs from.
const EMPTY_KEPT: usize = 48;

/// A list's hold on an allocator.
pub(crate) struct Lease {
    home: &'static Shelves,
    shelf: Arc<Shelf>,
    lists: u32,
    /// Whether the list is open: nobody else records through it meanwhile.
    out: bool,
}

impl Lease {
    /// An allocator a list may be opened with.
    pub(crate) fn take(host: &Host) -> windows::core::Result<Lease> {
        Lease::take_from(host, &SHELVES, share())
    }

    fn take_from(host: &Host, home: &'static Shelves, share: u32) -> windows::core::Result<Lease> {
        let mut gone = Vec::new();
        let found = {
            let mut shelves = home.lock().unwrap_or_else(|e| e.into_inner());
            let mut i = 0;
            let mut empty = 0;
            let old = allocator_trim().map(|s| now_ms().saturating_sub(s * 1000));
            while i < shelves.len() {
                if Arc::strong_count(&shelves[i].0) == 1 {
                    empty += 1;
                    if empty > EMPTY_KEPT || old.is_some_and(|old| shelves[i].0.1 < old) {
                        gone.push(shelves.swap_remove(i).0);
                        empty -= 1;
                        continue;
                    }
                }
                i += 1;
            }
            // The fullest with room, so that others empty; else an empty one.
            let with_room = (0..shelves.len())
                .filter(|&i| shelves[i].1 < share && Arc::strong_count(&shelves[i].0) > 1)
                .max_by_key(|&i| shelves[i].1);
            let at = with_room.or_else(|| shelves.iter().position(|s| Arc::strong_count(&s.0) == 1));
            at.map(|i| shelves.swap_remove(i))
        };
        // Behind the submissions still running, as every list's was.
        for shelf in gone {
            if let Ok(Shelf(allocator, _)) = Arc::try_unwrap(shelf) {
                retire(allocator);
            }
        }
        if let Some((shelf, lists)) = found {
            let reset = Arc::strong_count(&shelf) == 1;
            if reset {
                // SAFETY: every list recorded through it has run and was reset
                // or went; nobody else has it now.
                unsafe { shelf.0.Reset()? };
            }
            return Ok(Lease { home, shelf, lists: if reset { 1 } else { lists + 1 }, out: true });
        }
        // SAFETY: plain object creation.
        let allocator = unsafe { host.device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT)? };
        Ok(Lease { home, shelf: Arc::new(Shelf(allocator, now_ms())), lists: 1, out: true })
    }

    pub(crate) fn allocator(&self) -> &ID3D12CommandAllocator {
        &self.shelf.0
    }

    /// The list is closed: others may be opened with the allocator.
    pub(crate) fn closed(&mut self) {
        if std::mem::take(&mut self.out) {
            self.home.lock().unwrap_or_else(|e| e.into_inner()).push((self.shelf.clone(), self.lists));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Lists opened one after another share an allocator; two open at once do
    /// not; one is reset once every list recorded through it let go.
    #[test]
    fn closed_lists_share_an_allocator() {
        use windows::core::Interface;
        let Some(host) = crate::host::host() else { return };
        static HOME: Shelves = Mutex::new(Vec::new());
        const SHARE: u32 = 4;
        let take = || Lease::take_from(host, &HOME, SHARE).unwrap();
        let raw = |l: &Lease| l.allocator().as_raw() as usize;
        let mut a = take();
        let b = take();
        assert_ne!(raw(&a), raw(&b), "both open");
        a.closed();
        let mut held = vec![a];
        let first = raw(&held[0]);
        while held.len() < SHARE as usize {
            let mut next = take();
            assert_eq!(raw(&next), first, "room on the shelf");
            next.closed();
            held.push(next);
        }
        assert_ne!(raw(&take()), first, "full");
        held.clear();
        assert_eq!(raw(&take()), first, "empty again");
    }
}

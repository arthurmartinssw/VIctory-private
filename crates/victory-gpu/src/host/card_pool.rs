//! Card buffers of 32 to 256 KiB placed together (`VICTORY_CARD_POOL=0`: each
//! committed, as before).
//!
//! The driver of an RX 7600 (Windows, 2026-12-02, a thousand committed
//! unordered-access buffers of each size) gives a buffer of 32 KiB or less its
//! own size of the card, and one of 64 KiB or more a multiple of 256 KiB: 64
//! and 128 KiB took 256 each, 320 KiB took 512. Every title buffer of up to
//! 64 KiB has a card copy of 64 KiB (`crate::ahead`), and each list's indirect
//! budget and batches are 64 KiB: four times their size.
//!
//! Here they lie in heaps of [`BLOCK`] bytes at [`SLOT`] multiples. A slot is
//! used once: a heap is made zeroed and a buffer from it is as new as a
//! committed one (callers count on the zeros). A heap goes once all its
//! buffers are let go, so it never costs more than the committed buffers it
//! holds would have. After lobomfz/VIctory-xmem 4e6fdc0 (Bushyon, GPL-3.0),
//! which reuses slots in heaps of 4 MiB.

use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::AtomicU64;

use super::*;

/// Bytes of one heap: what the driver gives a committed buffer of 64 KiB.
const BLOCK: u64 = 256 << 10;
/// A buffer's placement alignment.
const SLOT: u64 = 64 << 10;
const SLOTS: u32 = (BLOCK / SLOT) as u32;
/// At or under this a committed buffer costs its own size: left as it is.
const LEAST: u64 = 32 << 10;

struct Block {
    heap: ID3D12Heap,
    /// The first slot never used.
    next: u32,
    /// Buffers of it still held.
    live: u32,
}

#[derive(Default)]
struct Pool {
    blocks: HashMap<u64, Block>,
    /// The block new buffers go to while it has room.
    open: Option<u64>,
    made: u64,
    /// Each buffer placed, the pool's own reference to it, and its block.
    buffers: Vec<(ID3D12Resource, u64)>,
    reclaimed: Option<std::time::Instant>,
}

// SAFETY: D3D12 heaps and resources are free-threaded.
unsafe impl Send for Pool {}

static POOL: Mutex<Option<Pool>> = Mutex::new(None);

/// Since the start: buffers placed here, heaps made, heaps let go.
pub(crate) static CARD_POOL: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];

fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_CARD_POOL").is_none_or(|v| v != "0"))
}

/// Slots a buffer of `size` takes here, or `None` if it is not placed here.
fn slots_for(size: u64) -> Option<u32> {
    (LEAST < size && size <= BLOCK).then(|| size.div_ceil(SLOT) as u32)
}

impl Pool {
    /// Lets go of the pool's reference to buffers nothing else holds, and of
    /// blocks with none left that take no more.
    fn reclaim(&mut self) {
        self.reclaimed = Some(std::time::Instant::now());
        let blocks = &mut self.blocks;
        self.buffers.retain(|(buffer, block)| {
            if references(buffer) > 1 {
                return true;
            }
            if let Some(b) = blocks.get_mut(block) {
                b.live -= 1;
            }
            false
        });
        let open = self.open;
        let before = blocks.len();
        blocks.retain(|id, b| b.live > 0 || Some(*id) == open);
        CARD_POOL[2].fetch_add((before - blocks.len()) as u64, Ordering::Relaxed);
    }

    /// The open block if `n` slots fit it, else a new one.
    fn room(&mut self, host: &Host, n: u32) -> Option<u64> {
        if let Some(id) = self.open
            && self.blocks.get(&id).is_some_and(|b| b.next + n <= SLOTS)
        {
            return Some(id);
        }
        let desc = D3D12_HEAP_DESC {
            SizeInBytes: BLOCK,
            Properties: D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() },
            Alignment: SLOT,
            Flags: D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS | buffer_not_resident(),
        };
        let mut heap: Option<ID3D12Heap> = None;
        // SAFETY: plain creation of a zeroed heap.
        unsafe { host.device.CreateHeap(&desc, &mut heap) }.ok()?;
        let heap = heap?;
        let ready = if wait_resident_buffers() { resident_soon(&host.device, &heap, true) } else { buffer_mapped(&host.device) };
        if ready.is_err() {
            return None;
        }
        hot(&host.device, &heap);
        // The old open block goes once its buffers do.
        if let Some(old) = self.open.take()
            && self.blocks.get(&old).is_some_and(|b| b.live == 0)
        {
            self.blocks.remove(&old);
            CARD_POOL[2].fetch_add(1, Ordering::Relaxed);
        }
        self.made += 1;
        let id = self.made;
        self.blocks.insert(id, Block { heap, next: 0, live: 0 });
        self.open = Some(id);
        CARD_POOL[1].fetch_add(1, Ordering::Relaxed);
        Some(id)
    }
}

/// A card buffer of `size` bytes as [`Host::uav_buffer_now`] makes one (zeroed,
/// unordered access, common state), placed with others; `None` if its size
/// is not placed here, the pool is off, or it could not be made.
pub(super) fn buffer(host: &Host, size: u64) -> Option<ID3D12Resource> {
    let n = slots_for(size).filter(|_| on())?;
    let mut guard = POOL.lock().unwrap_or_else(|e| e.into_inner());
    let pool = guard.get_or_insert_with(Pool::default);
    if pool.reclaimed.is_none_or(|t| t.elapsed() >= std::time::Duration::from_secs(1)) {
        pool.reclaim();
    }
    let id = pool.room(host, n)?;
    let block = pool.blocks.get_mut(&id)?;
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: size,
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
        ..Default::default()
    };
    let mut buffer: Option<ID3D12Resource> = None;
    // SAFETY: a buffer over slots of the heap no buffer had before.
    unsafe {
        host.device.CreatePlacedResource(
            &block.heap,
            u64::from(block.next) * SLOT,
            &desc,
            D3D12_RESOURCE_STATE_COMMON,
            None,
            &mut buffer,
        )
    }
    .ok()?;
    let buffer = buffer?;
    block.next += n;
    block.live += 1;
    if block.next == SLOTS {
        pool.open = None;
    }
    pool.buffers.push((buffer.clone(), id));
    let placed = CARD_POOL[0].fetch_add(1, Ordering::Relaxed) + 1;
    if placed == 1 || placed.is_multiple_of(20_000) {
        tracing::info!(
            placed,
            heaps_made = CARD_POOL[1].load(Ordering::Relaxed),
            heaps_now = pool.blocks.len(),
            held = pool.buffers.len(),
            "card buffers of 32 to 256 KiB placed in shared heaps of 256 KiB (VICTORY_CARD_POOL)"
        );
    }
    Some(buffer)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_placed_here() {
        assert_eq!(slots_for(32 << 10), None);
        assert_eq!(slots_for((32 << 10) + 1), Some(1));
        assert_eq!(slots_for(64 << 10), Some(1));
        assert_eq!(slots_for(65 << 10), Some(2));
        assert_eq!(slots_for(256 << 10), Some(4));
        assert_eq!(slots_for((256 << 10) + 1), None);
    }

    /// Four buffers of 64 KiB take one heap's worth of the card, zeroed, and
    /// the heap goes with them.
    #[test]
    fn four_buffers_of_64_kib_share_a_heap() {
        let Some(host) = host() else { return };
        let at = |r: &ID3D12Resource| unsafe { r.GetGPUVirtualAddress() };
        std::thread::sleep(std::time::Duration::from_millis(300));
        let before = host.video_memory().unwrap()[1];
        let bufs: Vec<_> = (0..1000).map(|_| host.uav_buffer_now(64 << 10).expect("buffer")).collect();
        std::thread::sleep(std::time::Duration::from_millis(300));
        let each = host.video_memory().unwrap()[1].saturating_sub(before) / 1000;
        assert!(each <= 80 << 10, "{} KiB of the card each", each >> 10);
        assert!(bufs.windows(2).any(|w| at(&w[1]) == at(&w[0]) + SLOT), "neighbours in one heap");
        let made = CARD_POOL[1].load(Ordering::Relaxed);
        drop(bufs);
        let mut guard = POOL.lock().unwrap();
        let pool = guard.as_mut().unwrap();
        pool.reclaim();
        assert!(pool.blocks.len() <= 1, "{} heaps left of {made}", pool.blocks.len());
    }
}

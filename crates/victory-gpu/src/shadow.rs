//! Host copies of title buffers (decision 0007, step 3 and "Copies of title
//! memory"). Title buffers are title memory, which the host GPU cannot
//! read, so a buffer a draw uses gets a persistent host buffer of its size
//! on first use (system memory shaders may also write), and the ranges each
//! submission reads (vertex, index and constant data, buffer views) are
//! brought up to date from title memory before it runs: the 64 KiB pages
//! the title wrote since they were last copied ([`crate::watch`]: read-only
//! guards and the runtime's reports), all of it where the memory is not the
//! runtime's. A title GPU address inside the buffer is the same offset
//! in its copy. Ranges shaders write go back to title memory after the
//! submission ([`Shadow::gpu_writes`]).
//!
//! The ranges brought up to date are those draws are known to read (vertex
//! and index buffer views, constant buffers in tables, root descriptors,
//! buffer views in tables) and, for shaders that index the heap
//! themselves, every buffer range the heap's views reach
//! (`crate::bindless`).

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, RwLock};

use windows::Win32::Graphics::Direct3D12::{ID3D12CommandList, ID3D12GraphicsCommandList, ID3D12Resource};

use crate::host::{HostList, host};
use crate::watch::PAGE;

fn merge_writeback(title: &mut [u8], host: &mut [u8], old: &[u8]) -> bool {
    let mut changed = 0;
    for ((title_byte, host_byte), old_byte) in title.iter_mut().zip(host).zip(old) {
        let mask = 0u8.wrapping_sub(u8::from(*host_byte != *old_byte));
        let delta = (*title_byte ^ *host_byte) & mask;
        *title_byte ^= delta;
        *host_byte = *title_byte;
        changed |= delta;
    }
    changed != 0
}

#[test]
fn writeback_merge_matches_bytewise_oracle() {
    for len in [0, 1, 63, 64, 65, 193, 65_536] {
        let old = vec![0x11; len];
        for stride in [1, 5, 67, len + 1] {
            let mut title = old.clone();
            let mut host = old.clone();
            for index in (0..len).step_by(3) {
                title[index] = 0x22;
            }
            for index in (0..len).step_by(stride) {
                host[index] = if index % 2 == 0 { 0x22 } else { 0x33 };
            }
            let expected: Vec<_> = host
                .iter()
                .zip(&old)
                .zip(&title)
                .map(|((&gpu, &previous), &cpu)| if gpu == previous { cpu } else { gpu })
                .collect();
            let changed = expected != title;
            assert_eq!(merge_writeback(&mut title, &mut host, &old), changed);
            assert_eq!(title, expected);
            assert_eq!(host, expected);
        }
    }
}

/// A title buffer's host copy.
pub(crate) struct Shadow {
    pub(crate) buffer: ID3D12Resource,
    data: *mut u8,
    gpu: u64,
    /// Where the title buffer starts and how long it is.
    start: u64,
    len: u64,
    /// The pages changed since the copy took them (none: the memory is not
    /// the runtime's, copied whole each time).
    tracked: Option<crate::watch::Tracked>,
    /// Ranges shaders of a submission not yet copied back may be writing:
    /// title memory there is older than the copy.
    pending: Mutex<std::collections::HashSet<(usize, usize)>>,
    /// The copy's bytes before the submission ran where its shaders write:
    /// what the GPU wrote differs.
    before: Mutex<Snapshot>,
    /// Its first bit in the buffer views' written-pages bitmap, one per
    /// 64 KiB title page it touches (tracked memory only): writes through
    /// views of it are marked there ([`Shadow::mark_entry`]).
    marks: Option<u32>,
    /// Where it starts in `buffer` (0 but for copies sharing a buffer), and
    /// the run of the shared buffer it holds ([`Arena`]), given back when it
    /// goes.
    base: u64,
    slice: Option<Slice>,
    /// Its twin in video memory, where shaders read and write it
    /// ([`Twin`]): `buffer` and `gpu` are then the twin's.
    twin: Option<Twin>,
    /// Itself, for [`STALE`].
    this: std::sync::Weak<Shadow>,
}

/// A copy's twin in video memory (`VICTORY_VRAM_COPIES`). Shaders read the
/// twin at the card's speed instead of system memory across the bus (6.7
/// GB/s on PCIe 3.0 x8 against 134 GB/s, `examples/bus_bench`); the CPU
/// keeps working on the system memory copy (`data`, mapped). Each
/// submission first brings what the CPU wrote there into the twins
/// ([`twin_uploads`]), and after it has run, what shaders wrote (declared
/// ranges and marked pages) comes back before anything reads it
/// ([`twin_downloads`]). Shaders write a copy only where they declare or
/// mark it, which copy-back already relies on.
///
/// Where the host has GPU upload heaps (video memory the CPU maps: Resizable
/// BAR, Windows 11), twins are made there and the CPU writes them directly,
/// with no copy list; what shaders wrote still comes back by GPU copies (CPU
/// reads of such memory are slow). Copies of single views ([`exact`]) are
/// runs of twins of the shared buffers they are runs of.
struct Twin {
    /// The system memory buffer the CPU maps (the copy is at `base` in it,
    /// as in the twin).
    staging: ID3D12Resource,
    /// Video memory it holds against the budget (none for a run of a
    /// shared buffer, counted with the buffer).
    bytes: u64,
    /// The twin's mapping at the copy's start, in a GPU upload heap.
    mapped: Option<usize>,
    /// Offsets in the copy the CPU wrote since the twin last took them.
    stale: Mutex<Vec<(usize, usize)>>,
}

/// Within less than 1 GiB, only copies this large get twins.
const LARGE_TWIN: u64 = 16 << 20;

/// Twins by default, in MiB, on cards with at least [`ROOMY`] MB of budget:
/// the large copies only (8 in Grand Theft Auto VI, 426 MB; the world's GPU
/// time fell by 14-22 % on an 8 GB card, runs vram-1 and rapido-1).
const DEFAULT_TWINS: u64 = 450;
const ROOMY: f64 = 6000.0;

/// Video memory twins may take: `VICTORY_VRAM_COPIES` in MiB (0: none,
/// shaders read every copy across the bus).
fn twin_budget() -> u64 {
    #[cfg(test)]
    if FORCE_TWINS.get() {
        return u64::MAX;
    }
    static BUDGET: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *BUDGET.get_or_init(|| {
        let mib = std::env::var("VICTORY_VRAM_COPIES")
            .ok()
            .and_then(|v| v.trim().parse::<u64>().ok())
            .unwrap_or_else(|| {
                let roomy = !cfg!(test) && crate::host::video_memory().is_some_and(|[(_, budget), _]| budget >= ROOMY);
                if roomy { DEFAULT_TWINS } else { 0 }
            });
        if mib > 0 {
            tracing::info!(mib, "host copies of title memory get twins in video memory");
        }
        mib << 20
    })
}

#[cfg(test)]
thread_local! {
    /// Twins for the copies this test thread makes, whatever the
    /// environment says.
    static FORCE_TWINS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Whether any copy ever got a twin ([`Twin`]).
pub(crate) fn any_twins() -> bool {
    ANY_TWINS.load(std::sync::atomic::Ordering::Acquire)
}

/// Bytes the live twins take.
static TWIN_BYTES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// The copies with twins that the CPU wrote since the last submission (a
/// submission visits these, not the thousands that have twins).
static STALE: Mutex<Vec<std::sync::Weak<Shadow>>> = Mutex::new(Vec::new());

/// Whether a copy ever got a twin.
static ANY_TWINS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// A video memory buffer of `bytes` for twins, within the budget, and its
/// mapping where it is in a GPU upload heap.
fn video_twin(bytes: u64) -> Option<(ID3D12Resource, Option<usize>)> {
    use std::sync::atomic::Ordering::Relaxed;
    let budget = twin_budget();
    if budget == 0 {
        return None;
    }
    if TWIN_BYTES.fetch_add(bytes, Relaxed) + bytes > budget {
        TWIN_BYTES.fetch_sub(bytes, Relaxed);
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| tracing::info!(budget, "video memory for twins used up: later copies are read across the bus"));
        return None;
    }
    let Some((twin, mapped)) = host().and_then(|h| h.video_buffer(bytes)) else {
        TWIN_BYTES.fetch_sub(bytes, Relaxed);
        return None;
    };
    crate::host::name(&twin, || "title memory copy (video memory)".into());
    Some((twin, mapped.map(|p| p as usize)))
}

/// A twin for a copy in a buffer of its own, `staging`.
fn twin_for(staging: &ID3D12Resource) -> Option<(ID3D12Resource, Twin)> {
    // SAFETY: a live buffer.
    let bytes = unsafe { staging.GetDesc() }.Width;
    // A small budget goes to the large copies: else the menu took all of it
    // and none was left for the buffers of the ray tracing structures.
    if twin_budget() < 1 << 30 && bytes < LARGE_TWIN {
        return None;
    }
    let (video, mapped) = video_twin(bytes)?;
    let stale = Mutex::new(vec![(0, bytes as usize)]);
    Some((video, Twin { staging: staging.clone(), bytes, mapped, stale }))
}

/// Sorted runs `[from, to)` with those that overlap or touch joined.
fn joined(mut runs: Vec<(usize, usize)>) -> Vec<(usize, usize)> {
    runs.sort_unstable();
    let mut out: Vec<(usize, usize)> = Vec::with_capacity(runs.len());
    for (a, b) in runs.into_iter().filter(|(a, b)| a < b) {
        match out.last_mut() {
            Some(last) if a <= last.1 => last.1 = last.1.max(b),
            _ => out.push((a, b)),
        }
    }
    out
}

#[test]
fn joined_runs_merge_where_they_overlap_or_touch() {
    assert_eq!(joined(vec![(8, 12), (0, 4), (4, 6), (10, 20), (30, 30), (25, 26)]), [(0, 6), (8, 20), (25, 26)]);
    assert_eq!(joined(Vec::new()), []);
}

/// Our own list for the twins' copies, reset at each use (one submission
/// runs at a time, and its lists are done by the next use).
fn twin_list(record: impl FnOnce(&ID3D12GraphicsCommandList)) -> Option<ID3D12CommandList> {
    use windows::Win32::Graphics::Direct3D12::{ID3D12CommandAllocator, D3D12_COMMAND_LIST_TYPE_DIRECT};
    use windows::core::Interface;
    type Pair = (ID3D12CommandAllocator, ID3D12GraphicsCommandList);
    static LIST: Mutex<Option<Pair>> = Mutex::new(None);
    let mut guard = LIST.lock().unwrap_or_else(|e| e.into_inner());
    if guard.is_none() {
        let device = &host()?.device;
        // SAFETY: plain object creation.
        let made = unsafe {
            device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT).and_then(|a: ID3D12CommandAllocator| {
                let l: ID3D12GraphicsCommandList = device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &a, None)?;
                l.Close()?;
                Ok((a, l))
            })
        };
        *guard = Some(made.inspect_err(|e| tracing::warn!(error = %e, "no list for the twins' copies")).ok()?);
    }
    let (allocator, list) = guard.as_ref()?;
    // SAFETY: the list's last use has run (see above).
    let recorded = unsafe {
        allocator.Reset().and_then(|()| list.Reset(allocator, None)).map(|()| {
            record(list);
        })
    }
    // SAFETY: an open list.
    .and_then(|()| unsafe { list.Close() });
    match recorded {
        Ok(()) => list.cast().ok(),
        Err(e) => {
            tracing::warn!(error = %e, "the twins' copies did not record");
            None
        }
    }
}

/// A copy and runs `[from, to)` of offsets in it.
type CopyRuns = (Arc<Shadow>, Vec<(usize, usize)>);

/// The live copies with twins that the CPU wrote since the last call.
fn written_copies() -> Vec<Arc<Shadow>> {
    let written = std::mem::take(&mut *STALE.lock().unwrap_or_else(|e| e.into_inner()));
    written.iter().filter_map(std::sync::Weak::upgrade).collect()
}

/// At submission, once the CPU has brought the copies up to date: what it
/// wrote goes into the twins, directly where they are mapped, else by a
/// list returned to run first, which leaves them in the common state for
/// the lists after it. None when no list is needed.
pub(crate) fn twin_uploads() -> Option<ID3D12CommandList> {
    if !any_twins() {
        return None;
    }
    uploads_of(written_copies())
}

/// [`twin_uploads`] of `copies`.
fn uploads_of(copies: Vec<Arc<Shadow>>) -> Option<ID3D12CommandList> {
    let mut runs: Vec<CopyRuns> = Vec::new();
    for copy in copies {
        let Some(t) = &copy.twin else { continue };
        let stale = std::mem::take(&mut *t.stale.lock().unwrap_or_else(|e| e.into_inner()));
        if stale.is_empty() {
            continue;
        }
        let stale = joined(stale);
        match t.mapped {
            Some(at) => {
                for (a, b) in stale {
                    // SAFETY: inside both mappings (offsets in the copy); no
                    // submission runs (one at a time, and this is before the
                    // next starts).
                    unsafe { std::ptr::copy_nonoverlapping(copy.data.add(a), (at + a) as *mut u8, b - a) };
                }
            }
            None => runs.push((copy.clone(), stale)),
        }
    }
    if runs.is_empty() {
        return None;
    }
    let list = twin_list(|list| {
        use windows::Win32::Graphics::Direct3D12::{D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_COPY_DEST};
        use windows::core::Interface;
        for (copy, runs) in &runs {
            let Some(t) = &copy.twin else { continue };
            for &(a, b) in runs {
                let at = copy.base + a as u64;
                // SAFETY: an open list; the copy is at `base` in both buffers.
                unsafe { list.CopyBufferRegion(&copy.buffer, at, &t.staging, at, (b - a) as u64) };
            }
        }
        // Promoted to copy destination by the copies: back to common, from
        // which the lists after this one promote them again (once per
        // buffer: copies of views share theirs).
        let mut twins: Vec<&ID3D12Resource> = runs.iter().map(|(copy, _)| &copy.buffer).collect();
        twins.sort_by_key(|b| b.as_raw() as usize);
        twins.dedup_by_key(|b| b.as_raw() as usize);
        let barriers: Vec<_> = twins
            .into_iter()
            .map(|b| crate::host::transition(b, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_COMMON))
            .collect();
        // SAFETY: an open list; live buffers.
        unsafe { list.ResourceBarrier(&barriers) };
    });
    if list.is_none() {
        // The next submission tries again.
        for (copy, runs) in &runs {
            runs.iter().for_each(|&(a, b)| copy.stale(a, b));
        }
    }
    list
}

/// After a submission has run: a list copying what its shaders wrote
/// (`ranges`: copy, title address, bytes) from the twins back into the
/// copies, for the host to run before anything reads them. None when no
/// range is a twin's.
pub(crate) fn twin_downloads(ranges: &[(Arc<Shadow>, usize, usize)]) -> Option<ID3D12CommandList> {
    let mut by_copy: std::collections::HashMap<usize, CopyRuns> = std::collections::HashMap::new();
    for (copy, address, len) in ranges.iter().filter(|(c, _, _)| c.twin.is_some()) {
        let entry = by_copy.entry(Arc::as_ptr(copy) as usize).or_insert_with(|| (copy.clone(), Vec::new()));
        entry.1.push(copy.inside(*address, *len));
    }
    let by_copy: Vec<_> = by_copy.into_values().map(|(c, r)| (c, joined(r))).filter(|(_, r)| !r.is_empty()).collect();
    if by_copy.is_empty() {
        return None;
    }
    twin_list(|list| {
        for (copy, runs) in &by_copy {
            let Some(t) = &copy.twin else { continue };
            for &(a, b) in runs {
                let at = copy.base + a as u64;
                // SAFETY: an open list; the copy is at `base` in both
                // buffers; the submission that wrote the twin has run (the
                // twin and the system memory buffer are promoted from common).
                unsafe { list.CopyBufferRegion(&t.staging, at, &copy.buffer, at, (b - a) as u64) };
            }
        }
    })
}

/// A copy's bytes from before a submission, where its shaders write.
#[derive(Default)]
struct Snapshot {
    /// Disjoint runs of the copy in order: (offset in it, length, where its
    /// bytes start in `bytes`).
    segments: Vec<(usize, usize, usize)>,
    bytes: Vec<u8>,
    /// The 64 KiB pieces (by title address) already compared.
    compared: std::collections::HashSet<usize>,
}

impl Snapshot {
    /// The first segment ending past `at`.
    fn first(&self, at: usize) -> usize {
        self.segments.partition_point(|&(a, n, _)| a + n <= at)
    }

    /// The parts of `[from, to)` it does not hold, in order.
    fn missing(&self, from: usize, to: usize) -> Vec<(usize, usize)> {
        let (mut parts, mut at) = (Vec::new(), from);
        for &(a, n, _) in self.segments[self.first(from)..].iter().take_while(|s| s.0 < to) {
            if at < a {
                parts.push((at, a));
            }
            at = a + n;
        }
        if at < to {
            parts.push((at, to));
        }
        parts
    }

    /// Adds the bytes of the copy from `at` on, none of which it holds.
    fn add(&mut self, at: usize, bytes: &[u8]) {
        let (i, start) = (self.first(at), self.bytes.len());
        self.bytes.extend_from_slice(bytes);
        match i.checked_sub(1).map(|i| &mut self.segments[i]) {
            Some((a, n, s)) if *a + *n == at && *s + *n == start => *n += bytes.len(),
            _ => self.segments.insert(i, (at, bytes.len(), start)),
        }
    }

    /// The bytes of `[from, to)`, if it holds them all.
    fn get(&self, from: usize, to: usize) -> Option<std::borrow::Cow<'_, [u8]>> {
        let mut segments = self.segments[self.first(from)..].iter();
        let &(a, n, s) = segments.next().filter(|s| s.0 <= from)?;
        if to <= a + n {
            return Some(self.bytes[s + from - a..s + to - a].into());
        }
        let mut whole = self.bytes[s + from - a..s + n].to_vec();
        while from + whole.len() < to {
            let at = from + whole.len();
            let &(_, n, s) = segments.next().filter(|s| s.0 == at)?;
            whole.extend_from_slice(&self.bytes[s..s + n.min(to - at)]);
        }
        Some(whole.into())
    }
}

/// Snapshot memory kept for reuse (already touched, so no page faults).
static POOL: Mutex<Vec<Vec<u8>>> = Mutex::new(Vec::new());

/// An empty buffer with room for `n` bytes, from the pool if it has one.
fn pooled(n: usize) -> Vec<u8> {
    let mut pool = POOL.lock().unwrap_or_else(|e| e.into_inner());
    let fit = pool
        .iter()
        .enumerate()
        .filter(|(_, v)| v.capacity() >= n)
        .min_by_key(|(_, v)| v.capacity())
        .map(|(i, _)| i);
    let mut v = match fit {
        Some(i) => pool.swap_remove(i),
        None => Vec::with_capacity(n),
    };
    v.clear();
    v
}

/// Returns a snapshot buffer to the pool, which keeps the largest up to
/// [`POOL_BYTES`] in all: a world submission snapshots several copies, and
/// fresh buffers cost a page fault per 4 KiB touched (millions per frame).
fn give_back(v: Vec<u8>) {
    let mut pool = POOL.lock().unwrap_or_else(|e| e.into_inner());
    pool.push(v);
    pool.sort_by_key(|v| std::cmp::Reverse(v.capacity()));
    let mut total = 0;
    pool.retain(|v| {
        total += v.capacity();
        total <= POOL_BYTES
    });
}

/// Snapshot memory kept for reuse.
const POOL_BYTES: usize = 512 << 20;

// SAFETY: D3D12 resources are free-threaded; `data` is a persistent mapping
// written only on the submitting thread.
unsafe impl Send for Shadow {}
// SAFETY: as above.
unsafe impl Sync for Shadow {}

impl Shadow {
    /// The host GPU address of a title address inside the buffer.
    pub(crate) fn gpu(&self, address: u64) -> u64 {
        self.gpu + (address - self.start)
    }

    /// Bytes from a title address to the buffer's end.
    pub(crate) fn left(&self, address: u64) -> u64 {
        (self.start + self.len).saturating_sub(address)
    }

    /// `n` dwords of the copy at title address `address`, as shaders see it
    /// (tests: from its twin, where test shaders also write undeclared).
    #[cfg(test)]
    pub(crate) fn read_host(self: &Arc<Self>, address: u64, n: usize) -> Vec<u32> {
        let at = (address - self.start) as usize;
        assert!(at + 4 * n <= self.len as usize);
        if self.twin.is_some() {
            let host = host().expect("a host GPU");
            host.run_alone(|| uploads_of(vec![self.clone()]));
            let range = [(self.clone(), address as usize, 4 * n)];
            host.run_alone(|| twin_downloads(&range));
        }
        // SAFETY: inside the mapping (checked); the GPU is done with it.
        unsafe { std::slice::from_raw_parts(self.data.add(at).cast::<u32>(), n).to_vec() }
    }

    /// Writes `bytes` into the copy at title address `address`, as shaders
    /// do (tests).
    #[cfg(test)]
    pub(crate) fn write_host(&self, address: u64, bytes: &[u8]) {
        let at = (address - self.start) as usize;
        assert!(at + bytes.len() <= self.len as usize);
        // SAFETY: inside the mapping (checked).
        unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), self.data.add(at), bytes.len()) };
        self.stale(at, at + bytes.len());
    }

    /// The CPU wrote offsets `[from, to)` of the copy: its twin takes them
    /// at the next submission.
    fn stale(&self, from: usize, to: usize) {
        if let Some(t) = &self.twin
            && from < to
        {
            let mut stale = t.stale.lock().unwrap_or_else(|e| e.into_inner());
            stale.push((from, to));
            // Named once until a submission takes its runs.
            if stale.len() == 1 {
                STALE.lock().unwrap_or_else(|e| e.into_inner()).push(self.this.clone());
            }
        }
    }

    /// Up to 64 bytes of the copy at title address `address`, as floats, and
    /// which copy it is (diagnostics: what shaders see there).
    #[cfg(feature = "diagnostics")]
    pub(crate) fn peek(&self, address: u64, len: u64) -> String {
        let at = address.saturating_sub(self.start) as usize;
        let n = (len.min(64) as usize).min((self.len as usize).saturating_sub(at)) / 4;
        // SAFETY: inside the mapping (checked); a racing GPU write only makes
        // the logged value stale.
        let v = unsafe { std::slice::from_raw_parts(self.data.add(at).cast::<f32>(), n) };
        format!("copy {:#x}+{:#x} {v:?}", self.start, self.len)
    }

    /// Offset of a title address from the buffer's start.
    pub(crate) fn offset(&self, address: u64) -> u64 {
        address - self.start + self.base
    }

    /// Where the title memory it copies starts, and its length.
    pub(crate) fn range(&self) -> (u64, u64) {
        (self.start, self.len)
    }

    /// After a submission whose shaders wrote title memory at addresses they
    /// computed (`crate::memory`), somewhere in the 64 KiB page at `page`:
    /// the bytes of the page (cut to the copy) that differ from title memory
    /// go back into it, when the title has not written the page since the
    /// copy took it (then title memory is the copy as it was before the
    /// submission, and what differs is what the GPU wrote). Returns the
    /// bytes written; a page the title wrote meanwhile keeps the title's
    /// bytes (logged once).
    // shortcut: a page the copy holds only in part (at its ends) has no
    // "copied" mark and is compared without the title-write check.
    pub(crate) fn copy_back_page(&self, page: usize) -> usize {
        let (start, end) = (self.start as usize, (self.start + self.len) as usize);
        let (from, to) = (page.max(start), (page + PAGE).min(end));
        if from >= to {
            return 0;
        }
        if let Some(t) = &self.tracked
            && t.changed(page / PAGE)
        {
            static ONCE: std::sync::Once = std::sync::Once::new();
            ONCE.call_once(|| {
                tracing::warn!(
                    page = format_args!("{page:#x}"),
                    "the title and translated shaders both wrote a page of title memory in one submission: the title's bytes kept (logged once)"
                )
            });
            return 0;
        }
        let n = to - from;
        // SAFETY: inside the mapping; only the submitting thread writes it.
        let host = unsafe { std::slice::from_raw_parts(self.data.add(from - start), n) };
        let mut title = vec![0u8; n];
        if !crate::host::read_into(from as *const u8, &mut title) || title == host {
            return 0;
        }
        {
            let _writing = crate::watch::writing(from, n);
            crate::host::write_mapped(from as *mut u8, host.as_ptr(), n);
        }
        // Our write is not the title's: the copy holds the page as it is.
        if let Some(t) = &self.tracked {
            t.taken(&[page / PAGE]);
        }
        n
    }

    /// Brings `len` bytes at `address` up to date when `list` is submitted,
    /// and keeps the copy alive until the list is reset.
    pub(crate) fn refresh(self: &Arc<Self>, list: &HostList, address: u64, len: u64) {
        let len = len.min(self.start + self.len - address);
        list.defer_refresh(self, address as usize, len as usize);
    }

    /// A copy in a buffer of its own (`data` its mapping, `gpu` its host
    /// address), with a twin in video memory where the budget allows.
    fn new(buffer: ID3D12Resource, data: *mut u8, gpu: u64, start: u64, len: u64) -> Arc<Shadow> {
        let Some((video, twin)) = twin_for(&buffer) else {
            return Shadow::make(buffer, data, gpu, start, len, None, None, None);
        };
        // SAFETY: a live buffer.
        let video_gpu = unsafe { video.GetGPUVirtualAddress() };
        Shadow::make(video, data, video_gpu, start, len, None, Some(twin), None)
    }

    /// A copy of `[start, start + len)` in `buffer`, or in the run `slice` of
    /// it, where `data` and `gpu` are. `within`: the copy holding its memory,
    /// for a copy of a single view's bytes.
    #[allow(clippy::too_many_arguments)]
    fn make(
        buffer: ID3D12Resource,
        data: *mut u8,
        gpu: u64,
        start: u64,
        len: u64,
        slice: Option<Slice>,
        twin: Option<Twin>,
        within: Option<&Shadow>,
    ) -> Arc<Shadow> {
        let tracked = match within {
            Some(w) => crate::watch::track_part(start as usize, len as usize, w.tracked.as_ref()),
            None => crate::watch::track_copy(start as usize, len as usize, true),
        };
        let marks = tracked.as_ref().and_then(|_| marks().take(pages(start, len)));
        let twinned = twin.is_some();
        let shadow = Arc::new_cyclic(|this| Shadow {
            this: this.clone(),
            buffer,
            data,
            gpu,
            start,
            len,
            tracked,
            pending: Mutex::default(),
            before: Mutex::default(),
            marks,
            base: slice.map_or(0, |s| s.offset),
            slice,
            twin,
        });
        if let Some(base) = marks {
            self::marks().owners.insert(base, Arc::downgrade(&shadow));
        }
        if twinned {
            ANY_TWINS.store(true, std::sync::atomic::Ordering::Release);
            // All of it, which its twin was made to take.
            STALE.lock().unwrap_or_else(|e| e.into_inner()).push(Arc::downgrade(&shadow));
        }
        shadow
    }

    /// The view-mark entry (`victory_shader::emit`, "Write marks") of a
    /// view of this copy whose first byte is at title address `start`: the
    /// bit of that byte's page and its offset in the page. None where
    /// writes through it are not marked (memory not tracked, or no bits
    /// left): such views declare what they write ([`Shadow::gpu_writes`]).
    pub(crate) fn mark_entry(&self, start: u64) -> Option<(u32, u32)> {
        let base = self.marks?;
        let page = (start >> 16).checked_sub(self.start >> 16)?;
        Some((base + u32::try_from(page).ok()?, (start & 0xFFFF) as u32))
    }

    /// Whether writes through views of this copy are marked.
    pub(crate) fn marked(&self) -> bool {
        self.marks.is_some()
    }

    /// `[address, address + len)` cut to the buffer, as offsets in the copy.
    fn inside(&self, address: usize, len: usize) -> (usize, usize) {
        let (start, end) = (self.start as usize, (self.start + self.len) as usize);
        let from = address.clamp(start, end);
        (from - start, (address + len).clamp(from, end) - start)
    }

    /// Shaders of `list` may write `[address, address + len)` of the copy
    /// (unordered access): after the list's submission has run, the range
    /// is copied back into title memory, where the title reads it; until
    /// then no refresh copies title memory over it. Call after the
    /// [`Shadow::refresh`] that gives the shaders the title's data.
    ///
    /// shortcut: what shaders wrote is found by keeping the range's bytes
    /// before the submission (a copy per declared range and submission);
    /// a GPU-side dirty mask would save that if big ranges make it slow.
    ///
    /// `marked`: the shaders mark the pages they write through this copy's
    /// views (`victory_shader::emit`, "Write marks"): no snapshot then, only
    /// the pages they marked are compared ([`Shadow::copy_back_marked`]).
    pub(crate) fn gpu_writes(self: &Arc<Self>, list: &HostList, address: u64, len: u64, marked: bool) {
        let len = len.min(self.left(address));
        list.defer_gpu_write(self, address as usize, len as usize, marked && self.marked());
    }

    /// At submission, after the range's refresh: a submitted list's shaders
    /// write this range. Its bytes are kept to tell later what the GPU wrote:
    /// per copy and submission, segments covering the ranges the submission
    /// declares (the world declares overlapping views of its 174 MB heap
    /// dozens of times), in reused memory (fresh snapshots cost ~2.3 million page
    /// faults per world frame).
    ///
    /// With `marked`, nothing is kept: the pages are armed instead, so that
    /// a title write there before the copy-back keeps the page's bytes from
    /// before it ([`crate::watch::Tracked::arm`]).
    pub(crate) fn writing(&self, address: usize, len: usize, marked: bool) {
        self.pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert((address, address + len));
        if marked && let Some(t) = &self.tracked {
            t.arm(address, address + len);
            return;
        }
        let (from, to) = self.inside(address, len);
        if from >= to {
            return;
        }
        // SAFETY: inside the mapping.
        let host = |a: usize, b: usize| unsafe { std::slice::from_raw_parts(self.data.add(a), b - a) };
        let mut before = self.before.lock().unwrap_or_else(|e| e.into_inner());
        // Only what earlier ranges left out: a world list declares hundreds
        // of overlapping ranges of one 40 MB buffer (root UAVs), and rebuilt
        // for each, its snapshot copied over 1 GB per frame.
        for (a, b) in before.missing(from, to) {
            #[cfg(feature = "diagnostics")]
            let _timed = crate::watch::Timed(std::time::Instant::now(), crate::copystat::C::SnapshotUs);
            #[cfg(feature = "diagnostics")]
            crate::copystat::add(crate::copystat::C::SnapshotBytes, (b - a) as u64);
            #[cfg(feature = "diagnostics")]
            crate::copystat::snapshot(self.start, self.len, (b - a) as u64);
            if before.bytes.capacity() == 0 {
                before.bytes = pooled(self.len as usize);
            }
            before.add(a, host(a, b));
        }
    }

    /// `[address, address + len)` expanded outward to 64 KiB page
    /// boundaries and cut to the copy (`[start, start + len)`): whole pages
    /// so [`crate::watch::Tracked::take`] guards them for
    /// [`Shadow::copy_back_marked`].
    pub(crate) fn page_range(&self, address: u64, len: u64) -> (u64, u64) {
        let end = self.start.saturating_add(self.len);
        let from = address.clamp(self.start, end);
        let to = address.saturating_add(len).clamp(from, end);
        if from >= to {
            return (from, 0);
        }
        let page = PAGE as u64;
        let from = (from & !(page - 1)).max(self.start);
        let to = to.checked_next_multiple_of(page).unwrap_or(end).min(end);
        (from, to - from)
    }

    /// After the submission ran: copies the bytes its shaders wrote back
    /// into title memory (unmapped pages left alone), and only those: the
    /// title's threads write the same buffers while the GPU runs (its
    /// command memory shares the big GPU heap with what shaders write), and
    /// putting back the copy's older bytes there broke the title's own
    /// records (a fence list read as -1, title+0x4e9b54a). Returns the bytes
    /// written.
    pub(crate) fn copy_back(&self, address: usize, len: usize) -> usize {
        let mut snapshot = self.before.lock().unwrap_or_else(|e| e.into_inner());
        let mut written = 0;
        let (from, to) = self.inside(address, len);
        let start = self.start as usize;
        if from < to {
            #[cfg(feature = "diagnostics")]
            let _timed = crate::watch::Timed(std::time::Instant::now(), crate::copystat::C::CompareUs);
            // By 64 KiB piece: the copy compared with its bytes before the
            // submission, title memory read only where the GPU wrote.
            const PIECE: usize = 64 << 10;
            let mut title = vec![0u8; PIECE];
            let mut synced = Vec::new();
            let mut at = from;
            while at < to {
                let n = (PIECE - (start + at) % PIECE).min(to - at);
                // SAFETY: inside the mapping; only the submitting thread
                // writes it.
                let host = unsafe { std::slice::from_raw_parts_mut(self.data.add(at), n) };
                let title = &mut title[..n];
                // A whole piece is compared once per submission, whichever
                // declared ranges overlap it: then what the GPU wrote there
                // went back.
                if n == PIECE && !snapshot.compared.insert(start + at) {
                    at += n;
                    continue;
                }
                let Some(old) = snapshot.get(at, at + n) else {
                    at += n;
                    continue;
                };
                let old = &*old;
                #[cfg(feature = "diagnostics")]
                crate::copystat::add(crate::copystat::C::CompareBytes, n as u64);
                if host != old && crate::host::read_into((start + at) as *const u8, title) {
                    // Title memory with the GPU's bytes put in; the copy
                    // takes the title's bytes in turn.
                    if merge_writeback(title, host, old) {
                        let _writing = crate::watch::writing(start + at, n);
                        crate::host::write_mapped((start + at) as *mut u8, title.as_ptr(), n);
                        written += n;
                    }
                    // The merge gave the copy the title's bytes.
                    self.stale(at, at + n);
                    synced.push((start + at) / PAGE);
                }
                at += n;
            }
            // Pages made equal to title memory are current in the copy, so
            // our own write is not taken for the title's; others keep what
            // they had (a title write there shows at the next refresh).
            let (first, last) = ((start + from).div_ceil(PAGE), (start + to) / PAGE);
            if let Some(t) = &self.tracked {
                let whole: Vec<usize> = synced.into_iter().filter(|p| (first..last).contains(p)).collect();
                t.taken(&whole);
            }
        }
        self.written(snapshot, address, len);
        written
    }

    /// After the submission ran: what its shaders wrote in the range stays
    /// in the copy and does not go into title memory (they computed it
    /// from memory with no copy, `crate::memory`). Returns the runs of whole
    /// title pages they may have written (start, bytes), but for ranges whose
    /// shaders mark the pages they write (`marked`).
    #[must_use = "the copy keeps the writes until they are dropped"]
    pub(crate) fn keep_writes(&self, address: usize, len: usize, marked: bool) -> Vec<(usize, usize)> {
        let mut snapshot = self.before.lock().unwrap_or_else(|e| e.into_inner());
        let (from, to) = self.inside(address, len);
        let start = self.start as usize;
        let mut runs: Vec<(usize, usize)> = Vec::new();
        let mut at = if marked { to } else { from };
        while at < to {
            let n = (PAGE - (start + at) % PAGE).min(to - at);
            // A page the range has in part may be written past it by shaders
            // that find it by address.
            let kept = n == PAGE
                && (!snapshot.compared.insert(start + at)
                    || snapshot.get(at, at + n).is_some_and(|old| {
                        // SAFETY: inside the mapping; only the submitting
                        // thread writes it.
                        *old == *unsafe { std::slice::from_raw_parts(self.data.add(at), n) }
                    }));
            if !kept {
                let page = (start + at) & !(PAGE - 1);
                match runs.last_mut() {
                    Some((a, m)) if *a + *m == page => *m += PAGE,
                    _ => runs.push((page, PAGE)),
                }
            }
            at += n;
        }
        self.written(snapshot, address, len);
        runs
    }

    /// Every submitted step that declared the range is done with it (one
    /// submission runs at a time), and the snapshot with the last range.
    fn written(&self, mut snapshot: std::sync::MutexGuard<'_, Snapshot>, address: usize, len: usize) {
        let mut pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        pending.remove(&(address, address + len));
        if pending.is_empty() {
            snapshot.compared.clear();
            snapshot.segments.clear();
            let bytes = std::mem::take(&mut snapshot.bytes);
            if bytes.capacity() > 0 {
                give_back(bytes);
            }
            if let Some(t) = &self.tracked {
                t.disarm();
            }
        }
    }

    /// After a submission whose shaders marked the 64 KiB title page at
    /// `page` as written through views of this copy: the bytes they changed
    /// go into title memory, and the copy takes the title's others. What
    /// they changed is what differs from the copy's bytes before the
    /// submission: title memory where the title has not written the page
    /// since the copy took it, else what the page held when the title first
    /// wrote it ([`crate::watch::Tracked::saved`], if the page was armed).
    /// Returns the bytes written.
    // shortcut: a page the title wrote that was not armed (a write through
    // the heap's views no list declared) keeps the title's bytes, losing
    // the shaders' there (counted).
    pub(crate) fn copy_back_marked(&self, page: usize) -> usize {
        let Some(t) = &self.tracked else {
            return 0;
        };
        let (start, end) = (self.start as usize, (self.start + self.len) as usize);
        let (from, to) = (page.max(start), (page + PAGE).min(end));
        if from >= to {
            return 0;
        }
        // Our own write below must not save the page for this copy again.
        t.unarm(page / PAGE);
        let saved = t.saved(page / PAGE);
        if saved.is_none() && t.changed(page / PAGE) {
            #[cfg(feature = "diagnostics")]
            crate::copystat::add(crate::copystat::C::MarkedKept, 1);
            return 0;
        }
        let n = to - from;
        // SAFETY: inside the mapping; only the submitting thread writes it.
        let host = unsafe { std::slice::from_raw_parts_mut(self.data.add(from - start), n) };
        // The thread's own page: fresh memory for each was a fault per 4 KB.
        thread_local! {
            static TITLE: std::cell::RefCell<Vec<u8>> = const { std::cell::RefCell::new(Vec::new()) };
        }
        let written = TITLE.with_borrow_mut(|title| {
            title.resize(PAGE, 0);
            let title = &mut title[..n];
            if !crate::host::read_into(from as *const u8, title) {
                return None;
            }
            let written = match &saved {
                // The title's bytes are the copy's from before: what differs is
                // the shaders'.
                None => (*host != *title).then_some(host.as_ptr()),
                Some(before) => {
                    let before = &before[from - page..to - page];
                    let merged = merge_writeback(title, host, before).then_some(title.as_ptr());
                    // The merge gave the copy the title's bytes.
                    self.stale(from - start, to - start);
                    merged
                }
            };
            let guarded = written.is_none_or(|bytes| crate::watch::write_for_gpu(from, bytes, n, t));
            Some((written.is_some(), guarded))
        });
        let Some((written, guarded)) = written else { return 0 };
        // Equal to title memory now: taken, unless it holds the page in part
        // (or has been all along).
        if from == page && to == page + PAGE && !(guarded && saved.is_none()) {
            t.taken(&[page / PAGE]);
        }
        if written { n } else { 0 }
    }

    /// Whether the title wrote none of the copy's memory since the copy took
    /// it (tracked memory only): [`Shadow::update`] would copy nothing.
    pub(crate) fn clean(&self) -> bool {
        self.tracked.as_ref().is_some_and(crate::watch::Tracked::clean)
    }

    /// Its tracker's bit: `crate::watch::clean_bit` of it is
    /// [`Shadow::clean`] (none for memory that is not tracked: never clean).
    pub(crate) fn dirty_bit(&self) -> Option<u32> {
        self.tracked.as_ref().and_then(crate::watch::Tracked::bit)
    }

    /// At submission: copies what changed of `[address, address + len)`
    /// since it was last copied (all of it if the memory is not
    /// write-watched). Returns the bytes copied.
    pub(crate) fn update(&self, address: usize, len: usize) -> usize {
        if self.clean() {
            return 0;
        }
        let (start, end) = (self.start as usize, (self.start + self.len) as usize);
        let (from, to) = (address.max(start), (address + len).min(end));
        if from >= to {
            return 0;
        }
        let mut busy: Vec<(usize, usize)> = self
            .pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .copied()
            .filter(|&(a, e)| a < to && e > from)
            .collect();
        if self.tracked.is_some() {
            return self.update_tracked(from, to, !busy.is_empty());
        }
        if !busy.is_empty() {
            // Around ranges shaders are writing: the gaps, each as below
            // (in the world most submissions have such ranges; copying the
            // gaps whole cost ~1 s per frame). Under them nothing: what the
            // title wrote there is not known.
            busy.sort_unstable();
            let (mut at, mut bytes) = (from, 0);
            for (a, e) in busy {
                let (a, e) = (a.max(from), e.min(to));
                if a > at {
                    bytes += self.update_untracked(at, a);
                }
                at = at.max(e);
            }
            if at < to {
                bytes += self.update_untracked(at, to);
            }
            return bytes;
        }
        self.update_untracked(from, to)
    }

    /// [`Shadow::update`] of `[from, to)` (inside the buffer) where the
    /// memory is tracked: the pages the title wrote since they were taken,
    /// in one [`crate::watch::Tracked::take`], so that a page wholly in the
    /// range is guarded even where shaders write part of it (split at those
    /// ranges it stayed changed, and [`Shadow::copy_back_marked`] dropped
    /// what they wrote).
    ///
    /// `busy`: a list submitted earlier declared that shaders write in the
    /// range. A submission waits for the one before it, so none of this
    /// submission's shaders has run yet: the pages the title wrote are
    /// copied as anywhere else. Skipped, the title's constants there stayed
    /// stale for the whole submission (a dispatch read its sizes as zeros
    /// and looped until the device was removed). The same bytes go into the
    /// snapshot `writing` took, so copy-back neither takes them for the
    /// GPU's nor puts them back over a later title write.
    fn update_tracked(&self, from: usize, to: usize, busy: bool) -> usize {
        let Some(t) = &self.tracked else {
            return 0;
        };
        #[cfg(feature = "diagnostics")]
        let started = std::time::Instant::now();
        let (runs, unmapped) = t.take_split(from, to);
        #[cfg(feature = "diagnostics")]
        crate::copystat::add(crate::copystat::C::WatchUs, started.elapsed().as_micros() as u64);
        let start = self.start as usize;
        let mut before = busy.then(|| self.before.lock().unwrap_or_else(|e| e.into_inner()));
        let mut sync_before = |a: usize, b: usize| {
            let Some(before) = &mut before else { return };
            let (a, b) = (a - start, b - start);
            let first = before.first(a);
            let Snapshot { segments, bytes, .. } = &mut **before;
            for &(at, n, kept) in segments[first..].iter().take_while(|s| s.0 < b) {
                let (s, e) = (at.max(a), (at + n).min(b));
                // SAFETY: inside the mapping.
                let host = unsafe { std::slice::from_raw_parts(self.data.add(s), e - s) };
                bytes[kept + s - at..kept + e - at].copy_from_slice(host);
            }
        };
        let mut copied = 0;
        for (a, b) in runs {
            copied += self.copy(a, b);
            sync_before(a, b);
        }
        for (a, b) in unmapped {
            // SAFETY: inside the mapping (`take_split` cuts to the buffer).
            unsafe { self.data.add(a - start).write_bytes(0, b - a) };
            self.stale(a - start, b - start);
            sync_before(a, b);
            #[cfg(feature = "diagnostics")]
            crate::copystat::add(crate::copystat::C::Unmapped, (b - a) as u64);
        }
        // Parts on memory that is not the runtime's: whole, as below.
        for (a, b) in t.untracked(from, to) {
            #[cfg(feature = "diagnostics")]
            let started = std::time::Instant::now();
            copied += self.copy(a, b);
            sync_before(a, b);
            #[cfg(feature = "diagnostics")]
            {
                use crate::copystat::{C, add};
                add(C::WholeBytes, (b - a) as u64);
                add(C::WholeUs, started.elapsed().as_micros() as u64);
            }
        }
        #[cfg(feature = "diagnostics")]
        {
            use crate::copystat::{C, add};
            add(C::Watches, 1);
            add(C::Checked, (to - from) as u64);
            add(C::Unchanged, (to - from).saturating_sub(copied) as u64);
        }
        copied
    }

    /// [`Shadow::update`] of untracked `[from, to)` (inside the buffer).
    fn update_untracked(&self, from: usize, to: usize) -> usize {
        #[cfg(feature = "diagnostics")]
        let started = std::time::Instant::now();
        self.copy(from, to);
        #[cfg(feature = "diagnostics")]
        {
            use crate::copystat::{C, add};
            add(C::WholeBytes, (to - from) as u64);
            add(C::WholeUs, started.elapsed().as_micros() as u64);
        }
        to - from
    }

    /// Copies title memory `[from, to)`, cut to the buffer, into the copy.
    fn copy(&self, from: usize, to: usize) -> usize {
        let (start, end) = (self.start as usize, (self.start + self.len) as usize);
        let (from, to) = (from.max(start), to.min(end));
        // SAFETY: inside the mapping (`from` and `to` are within the buffer).
        let at = unsafe { self.data.add(from - start) };
        crate::host::copy_mapped(at, from as *const u8, to - from, false);
        self.stale(from - start, to - start);
        if let Some(t) = &self.tracked {
            // SAFETY: `to - from` bytes inside the mapping, just copied.
            t.refreshed(from, unsafe { std::slice::from_raw_parts(at, to - from) });
        }
        to - from
    }
}

impl Drop for Shadow {
    fn drop(&mut self) {
        if let Some(slice) = self.slice {
            arena().give_back(slice);
        }
        if let Some(t) = &self.twin {
            TWIN_BYTES.fetch_sub(t.bytes, std::sync::atomic::Ordering::Relaxed);
        }
        if let Some(base) = self.marks {
            let mut m = marks();
            m.owners.remove(&base);
            m.give_back(base, pages(self.start, self.len));
        }
    }
}

/// The 64 KiB title pages `[start, start + len)` touches.
fn pages(start: u64, len: u64) -> u32 {
    ((start + len.max(1) - 1) >> 16).saturating_sub(start >> 16) as u32 + 1
}

/// The bits of the buffer views' written-pages bitmap (`victory_shader::
/// emit`, "Write marks"): a run per tracked copy, a bit per title page it
/// touches, for as long as it lives.
#[derive(Default)]
struct Marks {
    /// Free runs below `end`, by first bit: their length.
    free: BTreeMap<u32, u32>,
    /// Bits handed out at some time: those past it are clear.
    end: u32,
    /// The copy holding each run, by its first bit.
    owners: BTreeMap<u32, std::sync::Weak<Shadow>>,
}

static MARKS: Mutex<Marks> = Mutex::new(Marks {
    free: BTreeMap::new(),
    end: 0,
    owners: BTreeMap::new(),
});

fn marks() -> std::sync::MutexGuard<'static, Marks> {
    MARKS.lock().unwrap_or_else(|e| e.into_inner())
}

impl Marks {
    /// A run of `n` bits: its first. None when the bitmap is full (the last
    /// bit takes the marks of offsets past it, so it is never handed out).
    fn take(&mut self, n: u32) -> Option<u32> {
        if let Some((&at, &len)) = self.free.iter().find(|&(_, &len)| len >= n) {
            self.free.remove(&at);
            if len > n {
                self.free.insert(at + n, len - n);
            }
            return Some(at);
        }
        if self.end + n < victory_shader::emit::VIEW_WRITE_BITS {
            self.end += n;
            return Some(self.end - n);
        }
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| tracing::warn!("no bits left in the views' written-pages bitmap: copies made now declare their shaders' writes"));
        None
    }

    /// The run of `n` bits at `at` is free again (joined to its neighbours).
    fn give_back(&mut self, mut at: u32, mut n: u32) {
        if let Some((&before, &len)) = self.free.range(..at).next_back()
            && before + len == at
        {
            self.free.remove(&before);
            (at, n) = (before, n + len);
        }
        if let Some(len) = self.free.remove(&(at + n)) {
            n += len;
        }
        self.free.insert(at, n);
    }
}

/// The buffer views' written-pages bitmap: the buffer, its mapping (bits
/// as dwords) and host GPU address.
struct Bitmap {
    _buffer: ID3D12Resource,
    data: usize,
    gpu: u64,
}

// SAFETY: D3D12 resources are free-threaded; the mapping is read and cleared
// only between submissions, which run one at a time.
unsafe impl Send for Bitmap {}
// SAFETY: as above.
unsafe impl Sync for Bitmap {}

/// The bitmap of other shaders, or (`memory`) of shaders that use title
/// memory, whose marks go back only while it is not withheld
/// (`crate::memory::withholding`).
fn bitmap(memory: bool) -> Option<&'static Bitmap> {
    static BITMAPS: [std::sync::OnceLock<Option<Bitmap>>; 2] = [const { std::sync::OnceLock::new() }; 2];
    BITMAPS[usize::from(memory)]
        .get_or_init(|| {
            // Written pages, then one read mark per heap index.
            let bits = victory_shader::emit::VIEW_READS + victory_shader::emit::HEAP_VIEWS;
            let bytes = u64::from(bits / 8);
            let (buffer, data) = host()?.shared_buffer(bytes)?;
            crate::host::name(&buffer, || "views' written pages and read slots".into());
            // SAFETY: our mapped buffer of `bytes` bytes.
            unsafe { std::ptr::write_bytes(data, 0, bytes as usize) };
            // SAFETY: a live buffer.
            let gpu = unsafe { buffer.GetGPUVirtualAddress() };
            Some(Bitmap {
                _buffer: buffer,
                data: data as usize,
                gpu,
            })
        })
        .as_ref()
}

/// The host GPU address of the buffer views' written-pages bitmap, for the
/// root UAV of shaders that mark their writes (`memory`: shaders that use
/// title memory, see [`bitmap`]).
pub(crate) fn view_writes(memory: bool) -> Option<u64> {
    bitmap(memory).map(|b| b.gpu)
}

/// Heap slots whose texture views shaders read: the marks seen so far (a
/// slot's stays set in the bitmap until [`forget_read`]), and the slots to
/// clear at the next [`take_reads`].
static READS: Mutex<(Vec<u32>, Vec<u32>)> = Mutex::new((Vec::new(), Vec::new()));

/// After a submission: the heap slots its shaders first read texture views
/// at (`victory_shader::emit`, "Read marks"), each once until
/// [`forget_read`]. Clears the slots forgotten since first.
pub(crate) fn take_reads() -> Vec<u32> {
    let words = (victory_shader::emit::HEAP_VIEWS / 32) as usize;
    let first = (victory_shader::emit::VIEW_READS / 32) as usize;
    // Both bitmaps: shaders that use title memory mark their reads in theirs.
    let mut maps: Vec<&mut [u32]> = [false, true]
        .into_iter()
        .filter_map(bitmap)
        // SAFETY: the mapped bitmap's read marks; the GPU is done with them
        // (one submission runs at a time).
        .map(|b| unsafe { std::slice::from_raw_parts_mut((b.data as *mut u32).add(first), words) })
        .collect();
    if maps.is_empty() {
        return Vec::new();
    }
    let mut reads = READS.lock().unwrap_or_else(|e| e.into_inner());
    let (seen, forgotten) = &mut *reads;
    seen.resize(words, 0);
    for slot in forgotten.drain(..) {
        let (w, bit) = ((slot / 32) as usize, 1u32 << (slot % 32));
        if w < words {
            maps.iter_mut().for_each(|bits| bits[w] &= !bit);
            seen[w] &= !bit;
        }
    }
    let mut new = Vec::new();
    for (w, s) in seen.iter_mut().enumerate() {
        let mut fresh = maps.iter().fold(0, |x, bits| x | bits[w]) & !*s;
        *s |= fresh;
        while fresh != 0 {
            new.push(w as u32 * 32 + fresh.trailing_zeros());
            fresh &= fresh - 1;
        }
    }
    new
}

/// The heap slots shaders read texture views at since the last call (both
/// bitmaps), whose marks are cleared: what the title used (eviction stamps,
/// `crate::resource::evict`). Between submissions, after [`take_reads`]
/// has seen every mark: its own record of slots seen keeps a slot read
/// again from being reported as new.
pub(crate) fn reads_since() -> Vec<u32> {
    let words = (victory_shader::emit::HEAP_VIEWS / 32) as usize;
    let first = (victory_shader::emit::VIEW_READS / 32) as usize;
    let mut slots = Vec::new();
    for b in [false, true].into_iter().filter_map(bitmap) {
        // SAFETY: the mapped bitmap's read marks; no submission runs.
        let bits = unsafe { std::slice::from_raw_parts_mut((b.data as *mut u32).add(first), words) };
        for (w, word) in bits.iter_mut().enumerate() {
            let mut x = std::mem::take(word);
            while x != 0 {
                slots.push(w as u32 * 32 + x.trailing_zeros());
                x &= x - 1;
            }
        }
    }
    slots.sort_unstable();
    slots.dedup();
    slots
}

/// Heap slot `slot` now holds a texture view left null: its next read is
/// marked again.
pub(crate) fn forget_read(slot: u32) {
    READS.lock().unwrap_or_else(|e| e.into_inner()).1.push(slot);
}

/// After a submission: every page its shaders marked as written through
/// views goes back ([`Shadow::copy_back_marked`]), but for pages in
/// `withheld` (ranges of copies that lists whose writes stay out of title
/// memory declared) and, with `memory_withheld`, pages that shaders using
/// title memory marked; the bitmaps are cleared. Before the copy-backs of
/// declared ranges, which disarm the copies.
// shortcut: marks do not tell lists apart: a page that a withheld list and
// another both wrote through views goes back unless the withheld list
// declared it.
pub(crate) fn copy_back_marks(withheld: &[(Arc<Shadow>, usize, usize)], memory_withheld: bool) {
    let (mut marked, mut held) = (Vec::new(), Vec::new());
    for memory in [false, true] {
        let Some(b) = bitmap(memory) else {
            continue;
        };
        let words = (victory_shader::emit::VIEW_WRITE_BITS / 32) as usize;
        // SAFETY: the mapped bitmap; the GPU is done with it (one submission
        // runs at a time).
        let bits = unsafe { std::slice::from_raw_parts_mut(b.data as *mut u32, words) };
        // Marks of offsets past the bitmap land in its last bit, no copy's.
        bits[words - 1] = 0;
        let used = (marks().end as usize).div_ceil(32).min(words);
        for (w, word) in bits[..used].iter_mut().enumerate() {
            let mut x = std::mem::take(word);
            let into = if memory && memory_withheld { &mut held } else { &mut marked };
            while x != 0 {
                into.push((w * 32) as u32 + x.trailing_zeros());
                x &= x - 1;
            }
        }
    }
    #[cfg(feature = "diagnostics")]
    let _timed = crate::watch::Timed(std::time::Instant::now(), crate::copystat::C::MarkedUs);
    marked.sort_unstable();
    marked.dedup();
    // Held back: dropped from the copies (`crate::memory::drop_withheld`).
    if !held.is_empty() {
        let m = marks();
        for (_, page) in held.into_iter().filter_map(|n| page_of(&m, n)) {
            crate::memory::drop_withheld(page, PAGE);
        }
    }
    if marked.is_empty() {
        return;
    }
    let pages: Vec<(Arc<Shadow>, usize)> = {
        let m = marks();
        marked.iter().filter_map(|&n| page_of(&m, n)).collect()
    };
    let (dropped, mut pages): (Vec<_>, Vec<_>) = pages.into_iter().partition(|(copy, page)| {
        withheld
            .iter()
            .any(|(c, a, n)| Arc::ptr_eq(c, copy) && *a < page + PAGE && *page < a + n)
    });
    for (_, page) in dropped {
        crate::memory::drop_withheld(page, PAGE);
    }
    // Several pages at once (one after another, the world's ~1,400 took 44 ms
    // a frame), but one page's copies in turn: each merges into what the
    // title's memory holds.
    pages.sort_by_key(|&(_, page)| page);
    let same: Vec<&[(Arc<Shadow>, usize)]> = pages.chunk_by(|a, b| a.1 == b.1).collect();
    let back = |i: usize| {
        for (copy, page) in same[i] {
            let written = copy.copy_back_marked(*page);
            #[cfg(feature = "diagnostics")]
            {
                crate::copystat::add(crate::copystat::C::MarkedPages, 1);
                crate::copystat::add(crate::copystat::C::MarkedBytes, written as u64);
            }
            #[cfg(not(feature = "diagnostics"))]
            let _ = written;
        }
    };
    // Fewer cost less than waking the threads (a page is ~30 us).
    const SEVERAL: usize = 8;
    if same.len() < SEVERAL {
        (0..same.len()).for_each(back);
    } else {
        crate::texture::in_parallel(same.len(), back);
    }
}

/// The copy and title page bit `n` of the written-pages bitmap stands for.
fn page_of(m: &Marks, n: u32) -> Option<(Arc<Shadow>, usize)> {
    let (&base, copy) = m.owners.range(..=n).next_back()?;
    let copy = copy.upgrade()?;
    let k = n - base;
    (k < pages(copy.start, copy.len)).then(|| {
        let page = (((copy.start >> 16) + u64::from(k)) << 16) as usize;
        (copy, page)
    })
}

/// After a submission, before [`copy_back_marks`]: the pages its shaders
/// marked as written through views of copies with twins (both bitmaps,
/// left as they are), as (copy, title address, bytes) for
/// [`twin_downloads`].
pub(crate) fn marked_twin_pages() -> Vec<(Arc<Shadow>, usize, usize)> {
    if !any_twins() {
        return Vec::new();
    }
    let words = (victory_shader::emit::VIEW_WRITE_BITS / 32) as usize;
    let used = (marks().end as usize).div_ceil(32).min(words);
    let mut bits = Vec::new();
    for b in [false, true].into_iter().filter_map(bitmap) {
        // SAFETY: the mapped bitmap; the GPU is done with it (one submission
        // runs at a time). Read only.
        let words = unsafe { std::slice::from_raw_parts(b.data as *const u32, words) };
        for (w, &word) in words[..used].iter().enumerate() {
            let mut x = word;
            while x != 0 {
                bits.push((w * 32) as u32 + x.trailing_zeros());
                x &= x - 1;
            }
        }
    }
    let m = marks();
    bits.into_iter()
        .filter_map(|n| page_of(&m, n))
        .filter(|(copy, _)| copy.twin.is_some())
        .map(|(copy, page)| (copy, page, PAGE))
        .collect()
}

struct Entry {
    end: u64,
    shadow: Option<Arc<Shadow>>,
}

/// Title buffers by (start address, resource), with their copy once made.
static BUFFERS: RwLock<BTreeMap<(u64, usize), Entry>> = RwLock::new(BTreeMap::new());

fn buffers() -> std::sync::RwLockWriteGuard<'static, BTreeMap<(u64, usize), Entry>> {
    BUFFERS.write().unwrap_or_else(|e| e.into_inner())
}

/// Counts copies made and title buffers released: [`all`] may differ when
/// it changed.
static GENERATION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// The generation of [`all`]: read it before calling that.
pub(crate) fn generation() -> u64 {
    GENERATION.load(std::sync::atomic::Ordering::Acquire)
}

pub(crate) fn changed() {
    GENERATION.fetch_add(1, std::sync::atomic::Ordering::Release);
}

/// A title buffer exists at `start` (`len` bytes).
pub(crate) fn register(resource: usize, start: u64, len: u64) {
    buffers().insert(
        (start, resource),
        Entry {
            end: start + len,
            shadow: None,
        },
    );
    new_version(start, len);
}

/// The title released it; lists that still hold its copy keep it alive.
pub(crate) fn unregister(resource: usize, start: u64) {
    let Some(e) = buffers().remove(&(start, resource)) else { return };
    new_version(start, e.end - start);
    if e.shadow.is_some() {
        changed();
    }
}

/// The copy of the innermost title buffer holding `[address, address +
/// len)`, made on first use.
pub(crate) fn find(address: u64, len: u64) -> Option<Arc<Shadow>> {
    let end = address.checked_add(len.max(1))?;
    // The thread's last answers: a heap sync asks three times for each of the
    // ~20,000 views it makes a frame, and lists for the same buffers draw
    // after draw; looked up, each is a walk back over up to 64 buffers.
    /// An address asked for, its end, the version answered at and the answer.
    type Answer = (u64, u64, u64, std::sync::Weak<Shadow>);
    thread_local! {
        static FOUND: std::cell::RefCell<Vec<Answer>> = const { std::cell::RefCell::new(Vec::new()) };
    }
    const KEPT: usize = 1 << 10;
    let slot = ((address >> 4) ^ (address >> 14) ^ (len << 3)) as usize % KEPT;
    let version = version(address);
    let kept = FOUND.with_borrow(|f| {
        f.get(slot).filter(|f| (f.0, f.1, f.2) == (address, end, version)).and_then(|f| f.3.upgrade())
    });
    if kept.is_some() {
        return kept;
    }
    let found = look_up(address, end);
    if let Some(shadow) = &found {
        FOUND.with_borrow_mut(|f| {
            if f.is_empty() {
                f.resize(KEPT, (0, 0, 0, std::sync::Weak::new()));
            }
            f[slot] = (address, end, version, Arc::downgrade(shadow));
        });
    }
    found
}

/// Counts, by the MiB of title memory (several share one), the title buffers
/// that came and went there: what [`find`] answered may differ when it
/// changed.
static VERSIONS: [std::sync::atomic::AtomicU64; 1 << 12] = [const { std::sync::atomic::AtomicU64::new(0) }; 1 << 12];

fn version(address: u64) -> u64 {
    VERSIONS[(address >> 20) as usize % VERSIONS.len()].load(std::sync::atomic::Ordering::Acquire)
}

fn new_version(start: u64, len: u64) {
    let (first, last) = (start >> 20, (start + len.max(1) - 1) >> 20);
    for mib in (first..=last).take(VERSIONS.len()) {
        VERSIONS[mib as usize % VERSIONS.len()].fetch_add(1, std::sync::atomic::Ordering::Release);
    }
}

fn look_up(address: u64, end: u64) -> Option<Arc<Shadow>> {
    // Read by every title thread recording draws and by heap syncs; written
    // only as buffers and copies come and go.
    let found = {
        let map = BUFFERS.read().unwrap_or_else(|e| e.into_inner());
        map.range(..=(address, usize::MAX))
            .rev()
            .take(64)
            .find(|(_, e)| e.end >= end)
            .map(|(k, e)| (*k, e.shadow.clone()))
    };
    let key = match found {
        None => return loose(address, end),
        Some((_, Some(shadow))) => return Some(shadow),
        Some((key, None)) => key,
    };
    // Made without the lock, which every thread recording draws and the heap
    // syncs wait for (a buffer takes the kernel up to a millisecond).
    let len = {
        let map = BUFFERS.read().unwrap_or_else(|e| e.into_inner());
        match map.get(&key) {
            Some(e) => e.end - key.0,
            // Released meanwhile: as if never found.
            None => return loose(address, end),
        }
    };
    let made = if len <= SMALL {
        // Views ending in the buffer's last 256 bytes fit; its elements are
        // whole from its start.
        slice_copy(key.0, len, len.next_multiple_of(256), len, None)?
    } else {
        // Rounded up so that views ending in the buffer's last 256 bytes fit.
        // Shaders write some buffers (unordered access), so not upload memory.
        let (buffer, data) = host()?.shared_buffer(len.next_multiple_of(1 << 16))?;
        crate::host::name(&buffer, || format!("title buffer {:#x}+{len:#x}", key.0));
        // SAFETY: a live buffer.
        let gpu = unsafe { buffer.GetGPUVirtualAddress() };
        if len >= 16 << 20 {
            tracing::info!(
                start = format_args!("{:#x}", key.0),
                len,
                "large buffer copied to the host"
            );
        } else {
            tracing::debug!(
                start = format_args!("{:#x}", key.0),
                len,
                "buffer copied to the host"
            );
        }
        Shadow::new(buffer, data, gpu, key.0, len)
    };
    let mut map = buffers();
    // Released meanwhile: as if never found.
    let Some(entry) = map.get_mut(&key) else {
        drop(map);
        return loose(address, end);
    };
    if entry.shadow.is_none() {
        entry.shadow = Some(made);
        if len > SMALL {
            changed();
        }
    }
    entry.shadow.clone()
}

/// Buffers up to this long share others' memory ([`Arena`]): the title makes
/// ~90 a frame of 64 to 600 bytes, each 64 KiB of memory and a kernel call to
/// make, with one of their own. Shaders do not find them by address ([`all`]).
const SMALL: u64 = 1 << 10;

/// A copy of `[address, address + len)` in `room` bytes of a shared buffer,
/// from a whole number of `element`s in it.
fn slice_copy(address: u64, len: u64, room: u64, element: u64, within: Option<&Shadow>) -> Option<Arc<Shadow>> {
    let (buffer, data, gpu, slice, twin) = arena().take(room, element)?;
    Some(match twin {
        // A run of the shared buffer's twin, counted with it.
        Some((video, video_gpu, mapped)) => {
            let stale = Mutex::new(vec![(0, len as usize)]);
            let twin = Twin { staging: buffer, bytes: 0, mapped, stale };
            Shadow::make(video, data, video_gpu, address, len, Some(slice), Some(twin), within)
        }
        None => Shadow::make(buffer, data, gpu, address, len, Some(slice), None, within),
    })
}

/// Titles also use memory outside any buffer object as GPU memory (Grand
/// Theft Auto VI's interface vertices, from its own allocator). Such memory
/// gets copies of the aligned windows it touches (of 4 MiB, they took 1 GB
/// more of the intro's 5.8 GB).
/// shortcut: copies of windows are never freed; key them to the title's
/// allocations if memory use grows.
const WINDOW: u64 = 1 << 20;

/// Bytes across two windows that get a copy of their own pages; more get
/// one of whole windows.
const ACROSS: u64 = 1 << 20;

/// Copies of title memory outside buffers, by (start, length).
static LOOSE: RwLock<BTreeMap<(u64, u64), Arc<Shadow>>> = RwLock::new(BTreeMap::new());

fn loose(address: u64, end: u64) -> Option<Arc<Shadow>> {
    let start = address & !(WINDOW - 1);
    if end <= start + WINDOW
        && let Some(shadow) = LOOSE.read().unwrap_or_else(|e| e.into_inner()).get(&(start, WINDOW))
    {
        return Some(shadow.clone());
    }
    let mut map = LOOSE.write().unwrap_or_else(|e| e.into_inner());
    if end <= start + WINDOW || end - address > ACROSS {
        return window(&mut map, start, end.next_multiple_of(WINDOW) - start);
    }
    // Across two windows: a copy of the pages it touches (copies of both
    // windows took 560 MB of the world's 4.4 GB). The windows are made too,
    // as shaders find title memory by address in any copy.
    for at in [start, start + WINDOW] {
        window(&mut map, at, WINDOW);
    }
    if let Some((_, shadow)) = map.range(..=(address, u64::MAX)).rev().take(64).find(|((at, len), _)| at + len >= end) {
        return Some(shadow.clone());
    }
    let start = address & !(PAGE as u64 - 1);
    let len = end.next_multiple_of(PAGE as u64) - start;
    window(&mut map, start, len)
}

/// A copy of the 64 KiB page at `page` (in no copy yet), for shaders that
/// find it by address.
pub(crate) fn page_copy(page: u64) {
    let mut map = LOOSE.write().unwrap_or_else(|e| e.into_inner());
    let _ = window(&mut map, page, PAGE as u64);
}

/// The copy of `[start, start + len)` in `map`, made on first use.
fn window(map: &mut BTreeMap<(u64, u64), Arc<Shadow>>, start: u64, len: u64) -> Option<Arc<Shadow>> {
    if let Some(shadow) = map.get(&(start, len)) {
        return Some(shadow.clone());
    }
    let (buffer, data) = host()?.shared_buffer(len)?;
    crate::host::name(&buffer, || format!("title memory {start:#x}+{len:#x}"));
    // SAFETY: a live buffer.
    let gpu = unsafe { buffer.GetGPUVirtualAddress() };
    tracing::debug!(
        start = format_args!("{start:#x}"),
        len,
        "loose memory copied to the host"
    );
    let shadow = Shadow::new(buffer, data, gpu, start, len);
    map.insert((start, len), shadow.clone());
    changed();
    Some(shadow)
}

/// The copy a buffer view of `len` bytes at `address`, whose elements are
/// `element` bytes, reads: the innermost title buffer's ([`find`]), unless
/// the view does not start on an element of that copy. A host view counts
/// its first element from its buffer's start; a console view starts at any
/// address, and the title places structured views at ring positions inside
/// its big GPU heap (the meshlet culling's 456-byte constants, the colour
/// bakes' parameter blocks: refused, their slots read zeros, every meshlet
/// culled). Such a view gets a copy of its own bytes, starting at its
/// address (`true` with it), which lives while a heap slot made from the
/// view or a list holds it.
pub(crate) fn for_view(address: u64, len: u64, element: u64) -> Option<(Arc<Shadow>, bool)> {
    let shadow = find(address, len)?;
    if element == 0 || shadow.offset(address).is_multiple_of(element) {
        return Some((shadow, false));
    }
    #[cfg(feature = "diagnostics")]
    VIEWS[0].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    exact(address, len, element, &shadow).map(|s| (s, true))
}

/// Asks for, and copies made of, views off their copy's elements, the
/// copies' bytes and the largest (diagnostics).
#[cfg(feature = "diagnostics")]
static VIEWS: [std::sync::atomic::AtomicU64; 4] = [const { std::sync::atomic::AtomicU64::new(0) }; 4];

/// Logs [`VIEWS`] per frame over `frames`.
#[cfg(feature = "diagnostics")]
pub(crate) fn log_views(frames: f64) {
    use std::sync::atomic::Ordering::Relaxed;
    let [asks, made, bytes, largest] = [0, 1, 2, 3].map(|i| VIEWS[i].swap(0, Relaxed));
    let live = EXACT
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .1
        .values()
        .filter(|w| w.strong_count() > 0)
        .count();
    let (chunks, held) = {
        let a = arena();
        // SAFETY: live buffers.
        let size = |c: &Chunk| unsafe { c.0.GetDesc() }.Width;
        let held: u64 = a.chunks.iter().map(|c| size(c) - c.3.values().sum::<u64>()).sum();
        (a.chunks.len(), held)
    };
    if asks > 0 {
        tracing::info!(
            "buffer views off their copy's elements: {:.0} asked for/frame, {:.0} copies made/frame ({:.1} KB), largest {largest} bytes, {live} live in {chunks} shared buffers ({:.1} MB held)",
            asks as f64 / frames,
            made as f64 / frames,
            bytes as f64 / frames / 1e3,
            held as f64 / 1e6
        );
    }
}

/// Copies of single views' bytes ([`for_view`]), by (start, length), held
/// by the heap slots made from them and the lists that use them: a copy is
/// found again for as long as a slot shows it, so draws refresh the copy
/// the GPU reads (a capped cache dropped copies slots still showed, and a
/// new copy of the same bytes took the refreshes). With the size the map
/// is next pruned of dead entries at.
#[allow(clippy::type_complexity)]
static EXACT: Mutex<(usize, BTreeMap<(u64, u64, u64), std::sync::Weak<Shadow>>)> = Mutex::new((0, BTreeMap::new()));

fn exact(address: u64, len: u64, element: u64, within: &Shadow) -> Option<Arc<Shadow>> {
    let mut guard = EXACT.lock().unwrap_or_else(|e| e.into_inner());
    let (prune_at, map) = &mut *guard;
    if let Some(shadow) = map.get(&(address, len, element)).and_then(std::sync::Weak::upgrade) {
        return Some(shadow);
    }
    // Ring positions change every frame: entries die by the hundred.
    if map.len() >= *prune_at {
        map.retain(|_, w| w.strong_count() > 0);
        *prune_at = (2 * map.len()).max(1024);
    }
    // A run of a shared buffer, its start a whole number of elements in.
    let shadow = slice_copy(address, len, len, element, Some(within))?;
    map.insert((address, len, element), Arc::downgrade(&shadow));
    #[cfg(feature = "diagnostics")]
    {
        use std::sync::atomic::Ordering::Relaxed;
        VIEWS[1].fetch_add(1, Relaxed);
        VIEWS[2].fetch_add(len, Relaxed);
        VIEWS[3].fetch_max(len, Relaxed);
    }
    Some(shadow)
}

/// A run of an [`Arena`] buffer: the buffer, where the run starts, its
/// bytes.
#[derive(Clone, Copy)]
struct Slice {
    chunk: usize,
    offset: u64,
    len: u64,
}

/// Shared buffers for the copies of single views ([`exact`]): they are
/// small (~2 KB on average) and come and go by the hundred a frame, and a
/// buffer of their own each cost a kernel call to make and one to free on
/// the title's threads and the submitting one (300-820 a frame), and 64 KiB
/// of memory each (~5,000 live).
#[derive(Default)]
struct Arena {
    /// Each buffer, its mapping and host address, its free runs (offset →
    /// bytes), and its twin ([`Twin`]) if it has one.
    chunks: Vec<Chunk>,
}

/// An [`Arena`] buffer: see [`Arena::chunks`].
type Chunk = (ID3D12Resource, usize, u64, BTreeMap<u64, u64>, Option<ChunkTwin>);

/// A twin in video memory: the buffer, its host address and its mapping
/// (in a GPU upload heap), at the start of the buffer or of a run of it.
type ChunkTwin = (ID3D12Resource, u64, Option<usize>);

/// Bytes of each arena buffer (a larger copy gets one of its size).
const CHUNK: u64 = 16 << 20;

static ARENA: Mutex<Arena> = Mutex::new(Arena { chunks: Vec::new() });

fn arena() -> std::sync::MutexGuard<'static, Arena> {
    ARENA.lock().unwrap_or_else(|e| e.into_inner())
}

impl Arena {
    /// A run of `len` bytes starting at a multiple of `element` (and of 256)
    /// in a shared buffer: the buffer, the run's mapping and host address,
    /// and the run of the buffer's twin.
    fn take(&mut self, len: u64, element: u64) -> Option<(ID3D12Resource, *mut u8, u64, Slice, Option<ChunkTwin>)> {
        let gcd = |mut a: u64, mut b: u64| {
            while b != 0 {
                (a, b) = (b, a % b);
            }
            a
        };
        let align = 256 / gcd(256, element.max(1)) * element.max(1);
        let len = len.max(1).next_multiple_of(4);
        let fits = |free: &BTreeMap<u64, u64>| {
            free.iter().find_map(|(&at, &n)| {
                let start = at.next_multiple_of(align);
                (start + len <= at + n).then_some((at, n, start))
            })
        };
        let found = self.chunks.iter().enumerate().find_map(|(c, chunk)| fits(&chunk.3).map(|f| (c, f)));
        let (chunk, (at, n, start)) = match found {
            Some(found) => found,
            None => {
                let size = CHUNK.max((len + align).next_multiple_of(1 << 16));
                let (buffer, data) = host()?.shared_buffer(size)?;
                crate::host::name(&buffer, || format!("title views {size:#x}"));
                // SAFETY: a live buffer.
                let gpu = unsafe { buffer.GetGPUVirtualAddress() };
                let free = BTreeMap::from([(0, size)]);
                let twin = video_twin(size).map(|(video, mapped)| {
                    // SAFETY: a live buffer.
                    (video.clone(), unsafe { video.GetGPUVirtualAddress() }, mapped)
                });
                self.chunks.push((buffer, data as usize, gpu, free, twin));
                let c = self.chunks.len() - 1;
                (c, fits(&self.chunks[c].3)?)
            }
        };
        let (buffer, data, gpu, free, twin) = &mut self.chunks[chunk];
        free.remove(&at);
        if start > at {
            free.insert(at, start - at);
        }
        if at + n > start + len {
            free.insert(start + len, at + n - start - len);
        }
        let slice = Slice { chunk, offset: start, len };
        let twin = twin.as_ref().map(|(video, at, mapped)| (video.clone(), at + start, mapped.map(|m| m + start as usize)));
        Some((buffer.clone(), (*data + start as usize) as *mut u8, *gpu + start, slice, twin))
    }

    /// A run goes back, joined to its free neighbours.
    fn give_back(&mut self, slice: Slice) {
        let Some((_, _, _, free, _)) = self.chunks.get_mut(slice.chunk) else { return };
        let (mut at, mut n) = (slice.offset, slice.len);
        if let Some((&before, &m)) = free.range(..at).next_back()
            && before + m == at
        {
            free.remove(&before);
            (at, n) = (before, n + m);
        }
        if let Some(m) = free.remove(&(at + n)) {
            n += m;
        }
        free.insert(at, n);
    }
}

/// Every host copy of title memory made so far (buffers, but for small ones
/// in shared memory, and windows).
pub(crate) fn all() -> Vec<Arc<Shadow>> {
    let mut all: Vec<Arc<Shadow>> =
        buffers().values().filter_map(|e| e.shadow.clone()).filter(|s| s.slice.is_none()).collect();
    all.extend(LOOSE.read().unwrap_or_else(|e| e.into_inner()).values().cloned());
    all
}

/// For device-removed reports: the copy of title memory whose host range
/// starts closest below host GPU address `va`, and where `va` is in it.
pub(crate) fn near(va: u64) -> String {
    let mut all: Vec<(u64, u64, u64)> = buffers()
        .values()
        .filter_map(|e| e.shadow.as_deref().map(|s| (s.gpu, s.start, s.len)))
        .collect();
    all.extend(
        LOOSE
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .map(|s| (s.gpu, s.start, s.len)),
    );
    let below = all.iter().filter(|c| c.0 <= va).max();
    let above = all.iter().filter(|c| c.0 > va).min();
    let mut text = match below {
        Some(&(gpu, start, len)) => format!(
            "; the nearest title memory copy below it: {start:#x}+{len:#x} at host {gpu:#x}, offset {:#x}",
            va - gpu
        ),
        None => "; no title memory copy below it".into(),
    };
    if let Some(&(gpu, start, len)) = above {
        text.push_str(&format!(
            "; the nearest above: {start:#x}+{len:#x} at host {gpu:#x} ({} copies in all)",
            all.len()
        ));
    }
    text
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A shader's read mark of heap slot `slot` in the bitmap of shaders
    /// that use title memory (`memory`) or of the others.
    pub(crate) fn mark_read(memory: bool, slot: u32) {
        let b = bitmap(memory).expect("a host GPU");
        let bit = victory_shader::emit::VIEW_READS + slot;
        // SAFETY: a bit of the mapped bitmap; no submission runs (the caller
        // holds the submission lock).
        unsafe { *(b.data as *mut u32).add((bit / 32) as usize) |= 1 << (bit % 32) };
    }

    /// The title writes a constant under a range an earlier list of the
    /// submission declared as written by shaders: the refresh before the
    /// submission runs still brings it to the copy, a shader's write still
    /// goes back, and a title write made after the refresh is not undone.
    #[test]
    fn title_writes_under_a_busy_range_are_copied() {
        let p = crate::watch::tests::pool(2);
        let len = 2 * PAGE;
        register(p, p as u64, len as u64);
        let Some(copy) = find(p as u64, len as u64) else {
            unregister(p, p as u64);
            return; // no host GPU here
        };
        let title = |at: usize| (p + at) as *mut u8;
        let host = |at: usize| copy.read_host((p + at) as u64 & !3, 1)[0].to_le_bytes()[at % 4];
        copy.update(p, len);
        // An earlier list declares all of it as written by shaders.
        copy.writing(p, len, false);
        // SAFETY: (all title reads and writes below) bytes of our pool.
        unsafe { title(PAGE + 20).write_volatile(0x55) };
        assert!(copy.update(p + PAGE + 16, 16) > 0, "the title's write is copied");
        assert_eq!(host(PAGE + 20), 0x55, "the title's constant reaches the copy");
        // The shaders run: one byte written. The title writes meanwhile.
        copy.write_host((p + 10) as u64, &[0xaa]);
        // SAFETY: a byte of our pool.
        unsafe { title(PAGE + 20).write_volatile(0x66) };
        copy.copy_back(p, len);
        // SAFETY: bytes of our pool.
        unsafe {
            assert_eq!(title(10).read_volatile(), 0xaa, "the shader's write goes back");
            assert_eq!(title(PAGE + 20).read_volatile(), 0x66, "the title's later write stays");
        }
        unregister(p, p as u64);
    }

    /// A title buffer over a pool and, after it, a plain allocation (memory
    /// that is not the runtime's): the pool is tracked and guarded; the
    /// plain allocation's bytes are copied at each use and never guarded,
    /// so a value the title keeps there reaches the copy, and again after
    /// the title changes it.
    #[test]
    fn bytes_off_the_runtimes_memory_are_copied_at_each_use() {
        use crate::watch::tests::{MEM_WRITE_WATCH, free};
        use windows_sys::Win32::System::Memory::{
            MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, MEMORY_BASIC_INFORMATION, PAGE_READONLY, PAGE_READWRITE,
            VirtualAlloc, VirtualFree, VirtualQuery,
        };
        // A pool page and a plain one right after it, in two pages found free
        // (other tests allocate meanwhile: tried again if taken).
        let (pool, plain) = (0..8)
            .find_map(|_| {
                // SAFETY: a fresh reservation, released at once; then
                // allocations where it was, freed below.
                unsafe {
                    let p = VirtualAlloc(std::ptr::null(), 2 * PAGE, MEM_RESERVE, PAGE_READWRITE) as usize;
                    VirtualFree(p as *mut _, 0, MEM_RELEASE);
                    let at = |q: usize, kind: u32| {
                        VirtualAlloc(q as *const _, PAGE, MEM_RESERVE | MEM_COMMIT | kind, PAGE_READWRITE) as usize
                    };
                    let (pool, plain) = (at(p, MEM_WRITE_WATCH), at(p + PAGE, 0));
                    if p != 0 && pool == p && plain == p + PAGE {
                        return Some((pool, plain));
                    }
                    [pool, plain].into_iter().filter(|&q| q != 0).for_each(free);
                    None
                }
            })
            .expect("two free pages");
        let len = 2 * PAGE;
        register(pool, pool as u64, len as u64);
        let Some(copy) = find(pool as u64, len as u64) else {
            unregister(pool, pool as u64);
            [pool, plain].into_iter().for_each(free);
            return; // no host GPU here
        };
        let word = (plain + 64) as *mut u32;
        let protection = |p: usize| {
            // SAFETY: plain data filled in by the query.
            let mut info: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
            // SAFETY: a valid out pointer of the right size.
            unsafe { VirtualQuery(p as *const _, &mut info, size_of_val(&info)) };
            info.Protect
        };
        // SAFETY: a word of our plain allocation.
        unsafe { word.write_volatile(0x1234) };
        copy.update(pool, len);
        assert_eq!(copy.read_host(word as u64, 1), [0x1234]);
        assert!(!copy.clean(), "never clean: part of it is not tracked");
        // SAFETY: as above.
        unsafe { word.write_volatile(0x5678) };
        copy.update(pool, len);
        assert_eq!(copy.read_host(word as u64, 1), [0x5678], "the title's change reaches the copy");
        assert_eq!(protection(pool), PAGE_READONLY, "the pool is guarded");
        assert_eq!(protection(plain), PAGE_READWRITE, "the plain allocation is not");
        unregister(pool, pool as u64);
        // The pages stay allocated (as the other tests' pools): a copy some
        // page table still holds must not name memory reused meanwhile.
    }

    /// Bytes across two windows of memory outside buffers get a copy of
    /// their pages, found again for bytes inside it; the windows have theirs.
    #[test]
    fn bytes_across_windows_get_their_pages() {
        if host().is_none() {
            return; // no host GPU here
        }
        let memory = vec![0u8; 4 * WINDOW as usize];
        let edge = (memory.as_ptr() as u64 + WINDOW).next_multiple_of(WINDOW);
        let page = PAGE as u64;
        let across = find(edge - 100, 200).expect("a copy");
        assert_eq!(across.range(), (edge - page, 2 * page));
        assert!(Arc::ptr_eq(&across, &find(edge - 8, 16).expect("a copy")));
        for (address, window) in [(edge - 8, edge - WINDOW), (edge, edge)] {
            assert_eq!(find(address, 8).expect("a copy").range(), (window, WINDOW));
        }
        let long = find(edge - ACROSS, 2 * ACROSS).expect("a copy");
        assert_eq!(long.range(), (edge - WINDOW, 2 * WINDOW));
        LOOSE.write().unwrap().retain(|(at, _), _| !(edge - WINDOW..edge + WINDOW).contains(at));
        changed();
    }

    /// A copy with a twin in video memory: shaders get the copy's buffer
    /// and address as the twin's; what the CPU copied from title memory
    /// reaches the twin with the upload list, and the download list brings
    /// the twin's bytes back over what the CPU has in the copy.
    #[test]
    fn twins_take_the_cpus_bytes_and_give_them_back() {
        let Some(host) = host() else {
            return; // no host GPU here
        };
        let p = crate::watch::tests::pool(2);
        let len = 2 * PAGE;
        register(p, p as u64, len as u64);
        FORCE_TWINS.set(true);
        let copy = find(p as u64, len as u64);
        FORCE_TWINS.set(false);
        let copy = copy.expect("a copy");
        let twin = copy.twin.as_ref().expect("a twin");
        assert_ne!(copy.buffer, twin.staging, "views name the twin");
        // SAFETY: a live buffer.
        assert_eq!(copy.gpu(p as u64), unsafe { copy.buffer.GetGPUVirtualAddress() });
        // SAFETY: bytes of our pool.
        unsafe {
            (p as *mut u32).add(25).write_volatile(0x1234_5678);
            ((p + PAGE + 8) as *mut u32).write_volatile(0x9abc_def0);
        }
        copy.update(p, len);
        // (A submission of another test may take the copy's bytes up first.)
        host.run_alone(|| uploads_of(vec![copy.clone()]));
        assert!(copy.twin.as_ref().unwrap().stale.lock().unwrap().is_empty(), "the CPU's bytes went up");
        // The CPU's copy changes, unknown to the twin, which still has the
        // title's bytes (as where shaders wrote the twin).
        // SAFETY: inside the mapping.
        unsafe {
            copy.data.add(100).cast::<u32>().write(0);
            copy.data.add(PAGE + 8).cast::<u32>().write(0);
        }
        assert!(host.run_alone(|| twin_downloads(&[(copy.clone(), p, len)])), "the twin's bytes come down");
        assert_eq!(copy.read_host(p as u64 + 100, 1), [0x1234_5678]);
        assert_eq!(copy.read_host((p + PAGE + 8) as u64, 1), [0x9abc_def0]);
        unregister(p, p as u64);
    }

    /// A copy the CPU wrote is named once for the next submission, however
    /// often it was written, and again after its runs were taken.
    #[test]
    fn written_copies_are_named_once() {
        if host().is_none() {
            return; // no host GPU here
        }
        let p = crate::watch::tests::pool(1);
        register(p, p as u64, PAGE as u64);
        FORCE_TWINS.set(true);
        let copy = find(p as u64, PAGE as u64);
        FORCE_TWINS.set(false);
        let copy = copy.expect("a copy");
        // Held: submissions of other tests take no runs meanwhile.
        let mut stale = copy.twin.as_ref().expect("a twin").stale.lock().unwrap();
        stale.clear();
        let named = || {
            let all = STALE.lock().unwrap();
            all.iter().filter(|w| std::ptr::eq(w.as_ptr(), Arc::as_ptr(&copy))).count()
        };
        let before = named();
        drop(stale);
        host().unwrap().alone(|| {
            copy.stale(0, 4);
            copy.stale(8, 12);
            assert!(named() <= before + 1, "named once");
            let (ours, others): (Vec<_>, Vec<_>) = written_copies().into_iter().partition(|c| Arc::ptr_eq(c, &copy));
            assert!(!ours.is_empty());
            // Other tests' copies stay named.
            STALE.lock().unwrap().extend(others.iter().map(Arc::downgrade));
            assert_eq!(named(), 0);
            copy.twin.as_ref().unwrap().stale.lock().unwrap().clear();
            copy.stale(0, 4);
            assert_eq!(named(), 1, "again");
        });
        unregister(p, p as u64);
    }

    /// A copy of a single view is a run of a shared buffer with a twin: its
    /// views name the twin's run, and its bytes go up and come back as a
    /// copy's of its own.
    #[test]
    fn views_get_runs_of_a_twin() {
        let Some(host) = host() else {
            return; // no host GPU here
        };
        // Larger than a shared buffer: a buffer (and twin) of its own.
        let pages = (CHUNK as usize).div_ceil(PAGE) + 1;
        let p = crate::watch::tests::pool(pages);
        let len = CHUNK + 8;
        // A buffer's copy: the windows found without one are never freed.
        register(p, p as u64, (pages * PAGE) as u64);
        let within = find(p as u64, len).expect("a copy");
        unregister(p, p as u64);
        FORCE_TWINS.set(true);
        let copy = exact(p as u64 + 4, len, 4, &within);
        FORCE_TWINS.set(false);
        let copy = copy.expect("a copy");
        let twin = copy.twin.as_ref().expect("a twin");
        assert_eq!(twin.bytes, 0, "counted with its shared buffer");
        assert_ne!(copy.buffer, twin.staging, "views name the twin");
        // SAFETY: bytes of our pool.
        unsafe { ((p + 4 + 1000) as *mut u32).write_volatile(0x0bad_cafe) };
        copy.update(p + 4, len as usize);
        host.run_alone(|| uploads_of(vec![copy.clone()]));
        // SAFETY: inside the mapping.
        unsafe { copy.data.add(1000).cast::<u32>().write(0) };
        assert_eq!(copy.read_host(p as u64 + 4 + 1000, 1), [0x0bad_cafe], "the twin's bytes");
    }

    /// Where the host has GPU upload heaps (Windows 11, Resizable BAR), a
    /// twin is mapped: the CPU's bytes reach it with no list, and come back
    /// by a GPU copy.
    #[test]
    fn mapped_twins_take_the_cpus_bytes_without_a_list() {
        let Some(host) = host().filter(|h| h.gpu_upload_heap()) else {
            return; // no GPU upload heaps here
        };
        let p = crate::watch::tests::pool(1);
        register(p, p as u64, PAGE as u64);
        FORCE_TWINS.set(true);
        let copy = find(p as u64, PAGE as u64);
        FORCE_TWINS.set(false);
        let copy = copy.expect("a copy");
        assert!(copy.twin.as_ref().expect("a twin").mapped.is_some(), "mapped");
        // SAFETY: bytes of our pool.
        unsafe { ((p + 64) as *mut u32).write_volatile(0x5151_5151) };
        copy.update(p, PAGE);
        assert!(!host.run_alone(|| uploads_of(vec![copy.clone()])), "no list: the CPU wrote the twin");
        // SAFETY: inside the mapping.
        unsafe { copy.data.add(64).cast::<u32>().write(0) };
        assert!(host.run_alone(|| twin_downloads(&[(copy.clone(), p, PAGE)])));
        assert_eq!(copy.read_host(p as u64 + 64, 1), [0x5151_5151]);
        unregister(p, p as u64);
    }

    /// Runs of the shared buffers start a whole number of elements (and of
    /// 256 bytes) in, do not overlap, and join again when given back.
    #[test]
    fn arena_runs_are_aligned_to_their_elements_and_join_again() {
        if host().is_none() {
            return; // no host GPU here
        }
        let mut arena = Arena::default();
        let (_, _, _, a, _) = arena.take(100, 456).unwrap();
        let (_, _, _, b, _) = arena.take(5000, 16).unwrap();
        let (_, _, _, c, _) = arena.take(4, 4).unwrap();
        assert!(a.offset % 456 == 0 && a.offset % 256 == 0 && b.offset % 256 == 0);
        let mut runs = [a, b, c].map(|s| (s.offset, s.offset + s.len));
        runs.sort_unstable();
        assert!(runs.windows(2).all(|w| w[0].1 <= w[1].0), "{runs:?}");
        for s in [b, a, c] {
            arena.give_back(s);
        }
        assert_eq!(arena.chunks.len(), 1);
        assert_eq!(arena.chunks[0].3.len(), 1, "one free run again");
        // Larger than a buffer: one of its own.
        let (_, _, _, d, _) = arena.take(CHUNK + 1, 4).unwrap();
        assert_eq!((arena.chunks.len(), d.chunk), (2, 1));
    }

    /// A snapshot takes each byte once, whichever order overlapping ranges
    /// come in, and gives a range back only if it holds all of it.
    #[test]
    fn a_snapshot_holds_each_byte_once() {
        let copy: Vec<u8> = (0..100).collect();
        let mut s = Snapshot::default();
        for (from, to) in [(40, 50), (10, 20), (15, 45), (50, 60), (0, 5), (80, 90), (30, 85)] {
            for (a, b) in s.missing(from, to) {
                s.add(a, &copy[a..b]);
            }
            assert_eq!(s.get(from, to).as_deref(), Some(&copy[from..to]));
        }
        assert_eq!(s.bytes.len(), 5 + 80);
        assert_eq!(s.get(10, 90).as_deref(), Some(&copy[10..90]));
        assert_eq!((s.get(4, 11), s.get(0, 6), s.get(89, 91), s.get(5, 8)), (None, None, None, None));
    }

    /// Ranges shaders write far apart are kept apart (not the copy between
    /// them); what the GPU wrote goes back once, whichever overlapping
    /// ranges declared it, and nothing else does.
    #[test]
    fn snapshots_cover_the_declared_ranges_and_writes_go_back_once() {
        let p = crate::watch::tests::pool(4);
        let len = 4 * PAGE;
        register(p, p as u64, len as u64);
        let Some(copy) = find(p as u64, len as u64) else {
            unregister(p, p as u64);
            return; // no host GPU here
        };
        copy.update(p, len);
        let bytes = |s: &Shadow| {
            let before = s.before.lock().unwrap();
            assert_eq!(before.bytes.len(), before.segments.iter().map(|s| s.1).sum::<usize>());
            before.bytes.len()
        };
        copy.writing(p + 16, 64, false);
        copy.writing(p + 3 * PAGE, 100, false);
        assert_eq!(bytes(&copy), 164, "two segments");
        copy.writing(p + PAGE, 2 * PAGE, false);
        copy.writing(p + PAGE, PAGE, false);
        copy.writing(p + 80, 8, false);
        assert_eq!(bytes(&copy), 72 + 2 * PAGE + 100, "no byte twice");
        // The GPU writes inside two ranges.
        copy.write_host((p + 20) as u64, &[1, 2, 3]);
        copy.write_host((p + PAGE + 5) as u64, &[9]);
        assert_eq!(copy.copy_back(p + 16, 64), 64, "the range's part of the piece");
        assert_eq!(copy.copy_back(p + PAGE, 2 * PAGE), PAGE, "the piece written");
        assert_eq!(copy.copy_back(p + PAGE, PAGE), 0, "compared once");
        assert_eq!(copy.copy_back(p + 3 * PAGE, 100), 0);
        assert_eq!(copy.copy_back(p + 80, 8), 0);
        // SAFETY: our pool.
        let title = |at: usize| unsafe { (at as *const u8).read_volatile() };
        assert_eq!([title(p + 20), title(p + 21), title(p + 22), title(p + PAGE + 5)], [1, 2, 3, 9]);
        assert_eq!(bytes(&copy), 0, "the snapshot goes with the last range");
        unregister(p, p as u64);
    }

    /// Pages shaders marked (`copy_back_marks`, `victory_shader::emit`
    /// "Write marks") go back by the bytes the GPU changed. The title writes
    /// a marked page after the copy took it (the guard saves its bytes from
    /// before) and a page nobody marked: the shader's byte and the title's
    /// both stay in the first; the second keeps the title's, and the copy's
    /// byte there (no mark) is not put back. The bits are cleared.
    #[test]
    fn marked_pages_go_back_by_the_bytes_the_gpu_changed() {
        let p = crate::watch::tests::pool(3);
        let len = 3 * PAGE;
        register(p, p as u64, len as u64);
        let (Some(copy), Some(b)) = (find(p as u64, len as u64), bitmap(false)) else {
            unregister(p, p as u64);
            return; // no host GPU here
        };
        let base = copy.marks.expect("tracked memory gets mark bits") as usize;
        assert_eq!(copy.mark_entry(p as u64 + PAGE as u64 + 8), Some((base as u32 + 1, 8)));
        copy.update(p, len);
        copy.writing(p, len, true);
        assert!(copy.before.lock().unwrap().bytes.is_empty(), "no snapshot");
        // The shaders write a byte in each page; the title writes pages 1
        // and 2 meanwhile.
        copy.write_host((p + 10) as u64, &[0xaa]);
        copy.write_host((p + PAGE + 20) as u64, &[0xbb]);
        copy.write_host((p + 2 * PAGE + 30) as u64, &[0xcc]);
        let title = |at: usize| (p + at) as *mut u8;
        // SAFETY: (title writes and reads below) bytes of our pool.
        unsafe {
            title(PAGE + 40).write_volatile(0x11);
            title(2 * PAGE + 50).write_volatile(0x22);
        }
        // The shaders marked pages 0 and 1.
        let bits = b.data as *mut u32;
        for n in [base, base + 1] {
            // SAFETY: a dword of the mapped bitmap.
            unsafe { *bits.add(n / 32) |= 1 << (n % 32) };
        }
        copy_back_marks(&[], false);
        // SAFETY: bytes of our pool.
        let read = |at: usize| unsafe { title(at).read_volatile() };
        assert_eq!(read(10), 0xaa, "the shader's byte, page 0");
        assert_eq!((read(PAGE + 20), read(PAGE + 40)), (0xbb, 0x11), "both writers' bytes, page 1");
        assert_eq!((read(2 * PAGE + 30), read(2 * PAGE + 50)), (0, 0x22), "page 2 not marked");
        // SAFETY: dwords of the mapped bitmap.
        let left: u32 = (base / 32..=(base + 1) / 32).map(|w| unsafe { *bits.add(w) }).fold(0, |a, w| a | w);
        assert_eq!(left, 0, "bits cleared");
        assert_eq!(copy.copy_back(p, len), 0, "nothing kept to compare");
        unregister(p, p as u64);
    }

    /// Marks of shaders using title memory stay out of title memory while
    /// their results are held back, and are cleared; the other shaders'
    /// marks of the same submission go back.
    #[test]
    fn marks_of_shaders_using_title_memory_are_held_back() {
        let p = crate::watch::tests::pool(2);
        let len = 2 * PAGE;
        register(p, p as u64, len as u64);
        let (Some(copy), Some(others), Some(memory)) = (find(p as u64, len as u64), bitmap(false), bitmap(true)) else {
            unregister(p, p as u64);
            return; // no host GPU here
        };
        let base = copy.marks.expect("tracked memory gets mark bits") as usize;
        copy.update(p, len);
        copy.writing(p, len, true);
        copy.write_host((p + 10) as u64, &[0xaa]);
        copy.write_host((p + PAGE + 10) as u64, &[0xbb]);
        // Page 0 marked by another shader, page 1 by one using title memory.
        for (b, n) in [(others, base), (memory, base + 1)] {
            // SAFETY: a dword of the mapped bitmap.
            unsafe { *(b.data as *mut u32).add(n / 32) |= 1 << (n % 32) };
        }
        copy_back_marks(&[], true);
        // SAFETY: bytes of our pool.
        let read = |at: usize| unsafe { ((p + at) as *const u8).read_volatile() };
        assert_eq!((read(10), read(PAGE + 10)), (0xaa, 0), "page 1 held back");
        // SAFETY: a dword of the mapped bitmap.
        assert_eq!(unsafe { *(memory.data as *const u32).add((base + 1) / 32) } & 1 << ((base + 1) % 32), 0, "cleared");
        // Marked in a range that is withheld: held back, and the copy takes
        // that page from title memory again, not the rest of the range.
        crate::memory::log_frame();
        copy.update(p, len);
        copy.writing(p, len, true);
        copy.write_host((p + 11) as u64, &[0xcc]);
        // SAFETY: a dword of the mapped bitmap.
        unsafe { *(others.data as *mut u32).add(base / 32) |= 1 << (base % 32) };
        copy_back_marks(&[(copy.clone(), p, len)], false);
        assert!(copy.keep_writes(p, len, true).is_empty(), "marks say what was written");
        assert_eq!(read(11), 0);
        crate::memory::log_frame();
        assert_eq!(copy.update(p, len), PAGE);
        assert_eq!(copy.read_host(p as u64 + 8, 1)[0] >> 24, 0);
        unregister(p, p as u64);
    }

    /// What a frame withheld leaves every host copy of its memory at the
    /// frame's end (run textures9's shape): in frame N a program using title
    /// memory writes a record into the copies and the frame misses, so it
    /// stays out of title memory but in the copies for the GPU; in frame
    /// N+1, which misses nothing, a program reading the record must see
    /// title memory's bytes, not frame N's, in a title buffer's copy and in
    /// an inner buffer's copy of the same pages alike.
    #[test]
    fn what_a_frame_withholds_leaves_the_copies_at_its_end() {
        let p = crate::watch::tests::pool(2);
        let len = 2 * PAGE;
        // SAFETY: a byte of our pool.
        unsafe { ((p + 16) as *mut u8).write_volatile(0x11) };
        register(p, p as u64, len as u64);
        register(p + 1, p as u64, PAGE as u64);
        let (Some(outer), Some(inner)) = (find(p as u64, len as u64), find(p as u64 + 16, 16)) else {
            unregister(p + 1, p as u64);
            unregister(p, p as u64);
            return; // no host GPU here
        };
        assert!(!Arc::ptr_eq(&outer, &inner));
        let byte = |c: &Arc<Shadow>| c.read_host(p as u64 + 16, 1)[0] & 0xff;
        for c in [&outer, &inner] {
            let (start, n) = c.range();
            c.update(start as usize, n as usize);
            c.writing(start as usize, n as usize, false);
            c.write_host(p as u64 + 16, &[0x22]);
            assert_eq!(c.keep_writes(start as usize, n as usize, false), [(p, PAGE)], "the page written alone");
        }
        crate::memory::drop_withheld(p + 16, 4);
        assert_eq!((byte(&outer), byte(&inner)), (0x22, 0x22), "frame N: the GPU's copies keep it");
        crate::memory::log_frame();
        for c in [&outer, &inner] {
            let (start, n) = c.range();
            c.update(start as usize, n as usize);
        }
        assert_eq!((byte(&outer), byte(&inner)), (0x11, 0x11), "frame N+1: title memory's bytes");
        // SAFETY: as above.
        assert_eq!(unsafe { ((p + 16) as *const u8).read_volatile() }, 0x11, "title memory untouched");
        unregister(p + 1, p as u64);
        unregister(p, p as u64);
    }

    /// A partial refresh of an armed page updates its saved bytes too (both
    /// under and beside a pending marked range): copy-back neither puts the
    /// refreshed byte back over a later title write nor drops a shader write
    /// back to the pre-fault value.
    #[test]
    fn partial_refresh_under_marked_range_updates_saved_bytes() {
        let p = crate::watch::tests::pool(2);
        let len = 2 * PAGE;
        register(p, p as u64, len as u64);
        let Some(copy) = find(p as u64, len as u64) else {
            unregister(p, p as u64);
            return; // no host GPU here
        };
        let write = |at: usize, v: u8| {
            // SAFETY: a byte of our pool.
            unsafe { ((p + at) as *mut u8).write_volatile(v) };
        };
        copy.update(p, len);
        // Arms both pages: page 0 is wholly busy; page 1 past +16 is free.
        copy.writing(p, PAGE + 16, true);
        for (at, v) in [(20, 0x55), (24, 0x44), (40, 0x11), (PAGE + 20, 0x55)] {
            write(at, v);
        }
        assert!(copy.update(p + 16, 16) > 0 && copy.update(p + PAGE + 16, 16) > 0);
        copy.write_host((p + 10) as u64, &[0xaa]);
        copy.write_host((p + 24) as u64, &[0x00]);
        copy.write_host((p + PAGE + 10) as u64, &[0xbb]);
        write(20, 0x66);
        write(PAGE + 20, 0x77);
        copy.copy_back_marked(p);
        copy.copy_back_marked(p + PAGE);
        // SAFETY: bytes of our pool.
        let read = |at: usize| unsafe { ((p + at) as *const u8).read_volatile() };
        assert_eq!(
            [read(10), read(20), read(24), read(40)],
            [0xaa, 0x66, 0x00, 0x11]
        );
        assert_eq!([read(PAGE + 10), read(PAGE + 20)], [0xbb, 0x77]);
        copy.copy_back(p, PAGE + 16);
        unregister(p, p as u64);
    }

    /// Mark bits are handed out in runs and come back joined.
    #[test]
    fn mark_runs_are_reused_and_joined() {
        let mut m = Marks::default();
        assert_eq!((m.take(3), m.take(2)), (Some(0), Some(3)));
        m.give_back(0, 3);
        assert_eq!(m.take(1), Some(0), "first fit");
        m.give_back(3, 2);
        assert_eq!(m.free.iter().collect::<Vec<_>>(), [(&1, &4)], "3-4 joins the free 1-2");
        m.give_back(0, 1);
        assert_eq!(m.free.iter().collect::<Vec<_>>(), [(&0, &5)], "and 0 joins them");
        assert_eq!(m.take(5), Some(0));
        assert_eq!(pages(0x1_fff0, 0x20), 2, "a range across a page boundary");
        assert_eq!(pages(0x2_0000, 0x1_0000), 1);
    }
}

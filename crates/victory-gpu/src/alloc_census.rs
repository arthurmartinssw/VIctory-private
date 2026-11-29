//! Measuring, `VICTORY_ALLOC_CENSUS=1`: what of the PC's memory shared with the card
//! and of the card's own is alive, by the place in the code that made it. The
//! device's methods that make memory are replaced by ones that note each object,
//! which tells us when it goes (private data the runtime releases with it).
//! Every 10 s: the bytes alive by kind, against what Windows says, and the places
//! that hold the most (return addresses as offsets in victory.exe).

use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT;
use windows::core::{GUID, HRESULT, Interface};

const FRAMES: usize = 9;
type Site = (u8, [usize; FRAMES]);

#[derive(Default, Clone, Copy)]
struct Alive {
    n: u64,
    bytes: u64,
    made: u64,
}

static ALIVE: OnceLock<Mutex<HashMap<Site, Alive>>> = OnceLock::new();
static ALLOCATORS: AtomicU64 = AtomicU64::new(0);

const KINDS: [&str; 6] = ["upload", "readback", "shared (L0)", "card", "card mapped", "other"];

fn kind(p: &D3D12_HEAP_PROPERTIES) -> u8 {
    match p.Type {
        D3D12_HEAP_TYPE_UPLOAD => 0,
        D3D12_HEAP_TYPE_READBACK => 1,
        D3D12_HEAP_TYPE_DEFAULT => 3,
        D3D12_HEAP_TYPE_GPU_UPLOAD => 4,
        D3D12_HEAP_TYPE_CUSTOM if p.MemoryPoolPreference == D3D12_MEMORY_POOL_L0 => 2,
        D3D12_HEAP_TYPE_CUSTOM => 3,
        _ => 5,
    }
}

/// An object of ours the runtime releases with the resource it is kept on.
#[repr(C)]
struct Note {
    table: *const [usize; 3],
    refs: AtomicU32,
    site: Site,
    bytes: u64,
}

unsafe extern "system" fn query(this: *mut c_void, _: *const GUID, out: *mut *mut c_void) -> HRESULT {
    // SAFETY: called by the runtime with our object and room for a pointer.
    unsafe {
        add_ref(this);
        out.write(this);
    }
    HRESULT(0)
}
unsafe extern "system" fn add_ref(this: *mut c_void) -> u32 {
    // SAFETY: our object.
    unsafe { (*this.cast::<Note>()).refs.fetch_add(1, Relaxed) + 1 }
}
unsafe extern "system" fn release(this: *mut c_void) -> u32 {
    // SAFETY: our object, freed with its last reference.
    unsafe {
        let left = (*this.cast::<Note>()).refs.fetch_sub(1, Relaxed) - 1;
        if left == 0 {
            let note = Box::from_raw(this.cast::<Note>());
            let mut alive = ALIVE.get_or_init(Default::default).lock().unwrap_or_else(|e| e.into_inner());
            if let Some(a) = alive.get_mut(&note.site) {
                a.n = a.n.saturating_sub(1);
                a.bytes = a.bytes.saturating_sub(note.bytes);
            }
        }
        left
    }
}

fn note(object: *mut c_void, kind: u8, bytes: u64) {
    use windows_sys::Win32::System::Diagnostics::Debug::RtlCaptureStackBackTrace;
    const ID: GUID = GUID::from_u128(0x5c0e_1d52_7b9d_4c7f_9a3c_0d7a_31f2_6a11);
    static TABLE: OnceLock<[usize; 3]> = OnceLock::new();
    let table = TABLE.get_or_init(|| [query as *const () as usize, add_ref as *const () as usize, release as *const () as usize]);
    let mut frames = [0usize; FRAMES];
    // SAFETY: room for the frames.
    unsafe { RtlCaptureStackBackTrace(2, FRAMES as u32, frames.as_mut_ptr().cast(), std::ptr::null_mut()) };
    let site = (kind, frames);
    {
        let mut alive = ALIVE.get_or_init(Default::default).lock().unwrap_or_else(|e| e.into_inner());
        let a = alive.entry(site).or_default();
        a.n += 1;
        a.made += 1;
        a.bytes += bytes;
    }
    let n = Box::into_raw(Box::new(Note { table, refs: 1.into(), site, bytes }));
    // SAFETY: a live D3D12 object; it takes a reference of its own on ours.
    unsafe {
        if let Some(o) = ID3D12Object::from_raw_borrowed(&object) {
            let _ = (Interface::vtable(o).SetPrivateDataInterface)(object, &ID, n.cast());
        }
        release(n.cast());
    }
}

static REAL: [AtomicUsize; 4] = [const { AtomicUsize::new(0) }; 4];

type Committed = unsafe extern "system" fn(*mut c_void, *const D3D12_HEAP_PROPERTIES, D3D12_HEAP_FLAGS, *const D3D12_RESOURCE_DESC, D3D12_RESOURCE_STATES, *const D3D12_CLEAR_VALUE, *const GUID, *mut *mut c_void) -> HRESULT;
type Heap = unsafe extern "system" fn(*mut c_void, *const D3D12_HEAP_DESC, *const GUID, *mut *mut c_void) -> HRESULT;
type Allocator = unsafe extern "system" fn(*mut c_void, D3D12_COMMAND_LIST_TYPE, *const GUID, *mut *mut c_void) -> HRESULT;
type Committed3 = unsafe extern "system" fn(*mut c_void, *const D3D12_HEAP_PROPERTIES, D3D12_HEAP_FLAGS, *const D3D12_RESOURCE_DESC1, D3D12_BARRIER_LAYOUT, *const D3D12_CLEAR_VALUE, *mut c_void, u32, *const DXGI_FORMAT, *const GUID, *mut *mut c_void) -> HRESULT;

static DEVICE: AtomicUsize = AtomicUsize::new(0);

fn bytes_of(desc: &D3D12_RESOURCE_DESC) -> u64 {
    if desc.Dimension == D3D12_RESOURCE_DIMENSION_BUFFER {
        return desc.Width.next_multiple_of(65536);
    }
    let raw = DEVICE.load(Relaxed) as *mut c_void;
    // SAFETY: the host device, live for good.
    unsafe { ID3D12Device::from_raw_borrowed(&raw) }.map_or(0, |d| {
        // SAFETY: a plain query.
        let i = unsafe { d.GetResourceAllocationInfo(0, &[*desc]) };
        if i.SizeInBytes == u64::MAX { 0 } else { i.SizeInBytes }
    })
}

#[allow(clippy::too_many_arguments)]
unsafe extern "system" fn committed(this: *mut c_void, p: *const D3D12_HEAP_PROPERTIES, f: D3D12_HEAP_FLAGS, d: *const D3D12_RESOURCE_DESC, s: D3D12_RESOURCE_STATES, c: *const D3D12_CLEAR_VALUE, id: *const GUID, out: *mut *mut c_void) -> HRESULT {
    // SAFETY: the caller's own arguments, passed on.
    unsafe {
        let real: Committed = std::mem::transmute(REAL[0].load(Relaxed));
        let r = real(this, p, f, d, s, c, id, out);
        if r.is_ok() && !out.is_null() && !(*out).is_null() {
            note(*out, kind(&*p), bytes_of(&*d));
        }
        r
    }
}

#[allow(clippy::too_many_arguments)]
unsafe extern "system" fn committed3(this: *mut c_void, p: *const D3D12_HEAP_PROPERTIES, f: D3D12_HEAP_FLAGS, d: *const D3D12_RESOURCE_DESC1, l: D3D12_BARRIER_LAYOUT, c: *const D3D12_CLEAR_VALUE, ps: *mut c_void, n: u32, fs: *const DXGI_FORMAT, id: *const GUID, out: *mut *mut c_void) -> HRESULT {
    // SAFETY: the caller's own arguments, passed on.
    unsafe {
        let real: Committed3 = std::mem::transmute(REAL[3].load(Relaxed));
        let r = real(this, p, f, d, l, c, ps, n, fs, id, out);
        if r.is_ok() && !out.is_null() && !(*out).is_null() {
            let d = &*d;
            let plain = D3D12_RESOURCE_DESC {
                Dimension: d.Dimension,
                Alignment: d.Alignment,
                Width: d.Width,
                Height: d.Height,
                DepthOrArraySize: d.DepthOrArraySize,
                MipLevels: d.MipLevels,
                Format: d.Format,
                SampleDesc: d.SampleDesc,
                Layout: d.Layout,
                Flags: d.Flags,
            };
            note(*out, kind(&*p), bytes_of(&plain));
        }
        r
    }
}

unsafe extern "system" fn heap(this: *mut c_void, d: *const D3D12_HEAP_DESC, id: *const GUID, out: *mut *mut c_void) -> HRESULT {
    // SAFETY: the caller's own arguments, passed on.
    unsafe {
        let real: Heap = std::mem::transmute(REAL[1].load(Relaxed));
        let r = real(this, d, id, out);
        if r.is_ok() && !out.is_null() && !(*out).is_null() {
            note(*out, kind(&(*d).Properties), (*d).SizeInBytes);
        }
        r
    }
}

unsafe extern "system" fn allocator(this: *mut c_void, t: D3D12_COMMAND_LIST_TYPE, id: *const GUID, out: *mut *mut c_void) -> HRESULT {
    // SAFETY: the caller's own arguments, passed on.
    unsafe {
        let real: Allocator = std::mem::transmute(REAL[2].load(Relaxed));
        let r = real(this, t, id, out);
        if r.is_ok() && !out.is_null() && !(*out).is_null() {
            ALLOCATORS.fetch_add(1, Relaxed);
            note(*out, 5, 1 << 20);
        }
        r
    }
}

/// Puts `new` in place of a method.
///
/// # Safety
/// `at` is an entry of a live method table of the same type as `new`.
unsafe fn patch(at: *const usize, new: usize, real: &AtomicUsize) {
    use windows_sys::Win32::System::Memory::{PAGE_EXECUTE_READWRITE, VirtualProtect};
    let mut old = 0;
    // SAFETY: the caller vouches for the entry.
    unsafe {
        real.store(at.read(), Relaxed);
        if VirtualProtect(at.cast(), 8, PAGE_EXECUTE_READWRITE, &mut old) != 0 {
            at.cast_mut().write(new);
            VirtualProtect(at.cast(), 8, old, &mut old);
        }
    }
}

/// Called with the host device, once.
pub(crate) fn install(device: &ID3D12Device) {
    if std::env::var_os("VICTORY_ALLOC_CENSUS").is_none_or(|v| v == "0") {
        return;
    }
    DEVICE.store(device.as_raw() as usize, Relaxed);
    let t = Interface::vtable(device);
    // SAFETY: the device's method table, for good.
    unsafe {
        patch((&raw const t.CreateCommittedResource).cast(), committed as *const () as usize, &REAL[0]);
        patch((&raw const t.CreateHeap).cast(), heap as *const () as usize, &REAL[1]);
        patch((&raw const t.CreateCommandAllocator).cast(), allocator as *const () as usize, &REAL[2]);
        if let Ok(d) = device.cast::<ID3D12Device10>() {
            let t = Interface::vtable(&d);
            patch((&raw const t.CreateCommittedResource3).cast(), committed3 as *const () as usize, &REAL[3]);
        }
    }
    let _ = std::thread::Builder::new().name("alloc-census".into()).spawn(|| {
        loop {
            std::thread::sleep(std::time::Duration::from_secs(10));
            report();
        }
    });
}

fn report() {
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    // SAFETY: our own module.
    let base = unsafe { GetModuleHandleW(std::ptr::null()) } as usize;
    let mut all: Vec<(Site, Alive)> = {
        let alive = ALIVE.get_or_init(Default::default).lock().unwrap_or_else(|e| e.into_inner());
        alive.iter().map(|(s, a)| (*s, *a)).collect()
    };
    let mut kinds = [(0u64, 0u64); 6];
    for (s, a) in &all {
        kinds[usize::from(s.0)].0 += a.n;
        kinds[usize::from(s.0)].1 += a.bytes;
    }
    let kinds: Vec<String> = kinds.iter().zip(KINDS).map(|(k, n)| format!("{n} {} ({} MB)", k.0, k.1 >> 20)).collect();
    let said = crate::host::host().and_then(|h| h.video_memory()).map(|v| v.map(|b| b >> 20));
    tracing::info!("census alive: {}; Windows says [card budget, used, shared budget, used] {said:?}; allocators made {}", kinds.join(", "), ALLOCATORS.load(Relaxed));
    all.sort_by_key(|(_, a)| std::cmp::Reverse(a.bytes));
    for (s, a) in all.iter().take(45) {
        let at: Vec<String> = s.1.iter().filter(|&&f| f != 0).map(|f| format!("{:x}", f.wrapping_sub(base))).collect();
        tracing::info!("census site {}: {} alive, {:.1} MB, {} made: {}", KINDS[usize::from(s.0)], a.n, a.bytes as f64 / 1e6, a.made, at.join(" "));
    }
}

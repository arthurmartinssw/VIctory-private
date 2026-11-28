//! How fast this machine's GPU reads where host copies of title memory can
//! live: system memory (where `Host::shared_buffer` puts them, read across
//! the bus), video memory, and a GPU upload heap (video memory the CPU
//! maps, Resizable BAR), plus the CPU writing and reading that heap.
//!
//! Run with `cargo run --release -p victory-gpu --example bus_bench`.

// Linked for its Agility SDK exports (`D3D12SDKVersion`): the upload heap
// needs a newer runtime than Windows 10's.
#[cfg(windows)]
extern crate victory_shader;

#[cfg(not(windows))]
fn main() {}

#[cfg(windows)]
fn main() -> windows::core::Result<()> {
    imp::main()
}

#[cfg(windows)]
mod imp {
    use std::time::Instant;

    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_0;
    use windows::Win32::Graphics::Direct3D12::*;
    use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;
    use windows::Win32::System::Threading::{CreateEventW, INFINITE, WaitForSingleObject};
    use windows::core::{Interface, Result};

    const MIB: u64 = 1 << 20;
    const SIZE: u64 = 256 * MIB;
    const ROUNDS: usize = 5;

    fn buffer(device: &ID3D12Device, heap: D3D12_HEAP_PROPERTIES) -> Result<ID3D12Resource> {
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
            Width: SIZE,
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
            ..Default::default()
        };
        let state = if heap.Type == D3D12_HEAP_TYPE_READBACK {
            D3D12_RESOURCE_STATE_COPY_DEST
        } else {
            D3D12_RESOURCE_STATE_COMMON
        };
        let mut out = None;
        // SAFETY: plain creation of a buffer.
        unsafe {
            device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, state, None, &mut out)?
        };
        out.ok_or_else(windows::core::Error::empty)
    }

    fn props(kind: D3D12_HEAP_TYPE) -> D3D12_HEAP_PROPERTIES {
        D3D12_HEAP_PROPERTIES { Type: kind, ..Default::default() }
    }

    /// Where the D3D12 runtime this process loaded is from (the Agility SDK
    /// beside it, or the system's).
    fn runtime() -> String {
        use windows::Win32::System::LibraryLoader::{GetModuleFileNameW, GetModuleHandleW};
        // SAFETY: a lookup of a module by name, and its path into our buffer.
        unsafe {
            let Ok(module) = GetModuleHandleW(windows::core::w!("D3D12Core.dll")) else {
                return "D3D12Core.dll not loaded".into();
            };
            let mut path = [0u16; 512];
            let n = GetModuleFileNameW(Some(module), &mut path) as usize;
            String::from_utf16_lossy(&path[..n])
        }
    }

    /// GB/s of `bytes` over `seconds`.
    fn rate(bytes: u64, seconds: f64) -> f64 {
        bytes as f64 / seconds / 1e9
    }

    pub fn main() -> Result<()> {
        let mut device: Option<ID3D12Device> = None;
        // SAFETY: device creation on the default adapter.
        unsafe { D3D12CreateDevice(None, D3D_FEATURE_LEVEL_12_0, &mut device)? };
        let device = device.ok_or_else(windows::core::Error::empty)?;
        println!("D3D12 runtime: {}", runtime());

        let mut options = D3D12_FEATURE_DATA_D3D12_OPTIONS16::default();
        // SAFETY: the query writes its own structure of the given size.
        let upload_heap = unsafe {
            device.CheckFeatureSupport(
                D3D12_FEATURE_D3D12_OPTIONS16,
                (&raw mut options).cast(),
                size_of_val(&options) as u32,
            )
        }
        .is_ok()
            && options.GPUUploadHeapSupported.as_bool();
        println!("GPU upload heap (Resizable BAR): {}", if upload_heap { "yes" } else { "no" });

        let system = buffer(
            &device,
            D3D12_HEAP_PROPERTIES {
                Type: D3D12_HEAP_TYPE_CUSTOM,
                CPUPageProperty: D3D12_CPU_PAGE_PROPERTY_WRITE_BACK,
                MemoryPoolPreference: D3D12_MEMORY_POOL_L0,
                ..Default::default()
            },
        )?;
        let video = buffer(&device, props(D3D12_HEAP_TYPE_DEFAULT))?;
        let target = buffer(&device, props(D3D12_HEAP_TYPE_DEFAULT))?;
        let mapped = if upload_heap {
            Some(buffer(&device, props(D3D12_HEAP_TYPE_GPU_UPLOAD))?)
        } else {
            None
        };

        // SAFETY: plain object creation.
        let (queue, allocator, list, fence, event, stamps, back) = unsafe {
            let queue: ID3D12CommandQueue = device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
                Type: D3D12_COMMAND_LIST_TYPE_DIRECT,
                ..Default::default()
            })?;
            let allocator: ID3D12CommandAllocator =
                device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT)?;
            let list: ID3D12GraphicsCommandList =
                device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None)?;
            list.Close()?;
            let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE)?;
            let event = CreateEventW(None, false, false, None)?;
            let mut stamps: Option<ID3D12QueryHeap> = None;
            device.CreateQueryHeap(
                &D3D12_QUERY_HEAP_DESC { Type: D3D12_QUERY_HEAP_TYPE_TIMESTAMP, Count: 2, NodeMask: 0 },
                &mut stamps,
            )?;
            let back = buffer(&device, props(D3D12_HEAP_TYPE_READBACK))?;
            (queue, allocator, list, fence, event, stamps.ok_or_else(windows::core::Error::empty)?, back)
        };
        // SAFETY: the queue is live.
        let frequency = unsafe { queue.GetTimestampFrequency()? } as f64;
        let mut signalled = 0;

        // The best of `ROUNDS` GPU copies of the whole of `from` into `target`.
        let mut gpu_copy = |from: &ID3D12Resource| -> Result<f64> {
            let mut best = f64::MAX;
            for _ in 0..ROUNDS {
                signalled += 1;
                // SAFETY: our own objects; each round waits for the last.
                let ticks = unsafe {
                    allocator.Reset()?;
                    list.Reset(&allocator, None)?;
                    list.EndQuery(&stamps, D3D12_QUERY_TYPE_TIMESTAMP, 0);
                    list.CopyBufferRegion(&target, 0, from, 0, SIZE);
                    list.EndQuery(&stamps, D3D12_QUERY_TYPE_TIMESTAMP, 1);
                    list.ResolveQueryData(&stamps, D3D12_QUERY_TYPE_TIMESTAMP, 0, 2, &back, 0);
                    list.Close()?;
                    queue.ExecuteCommandLists(&[Some(list.cast()?)]);
                    queue.Signal(&fence, signalled)?;
                    fence.SetEventOnCompletion(signalled, event)?;
                    WaitForSingleObject(event, INFINITE);
                    let mut data = std::ptr::null_mut();
                    back.Map(0, Some(&D3D12_RANGE { Begin: 0, End: 16 }), Some(&mut data))?;
                    let [start, end] = data.cast::<[u64; 2]>().read();
                    back.Unmap(0, Some(&D3D12_RANGE::default()));
                    end - start
                };
                best = best.min(ticks as f64 / frequency);
            }
            Ok(rate(SIZE, best))
        };

        println!("GPU reads {} MiB (best of {ROUNDS}):", SIZE / MIB);
        println!("  from system memory (today's copies): {:6.1} GB/s", gpu_copy(&system)?);
        println!("  from video memory:                  {:6.1} GB/s", gpu_copy(&video)?);
        if let Some(mapped) = &mapped {
            println!("  from the GPU upload heap:           {:6.1} GB/s", gpu_copy(mapped)?);
            let mut data = std::ptr::null_mut();
            // SAFETY: a CPU-visible buffer of `SIZE` bytes, mapped whole.
            let heap = unsafe {
                mapped.Map(0, None, Some(&mut data))?;
                std::slice::from_raw_parts_mut(data.cast::<u8>(), SIZE as usize)
            };
            let source = vec![0x5au8; SIZE as usize];
            let started = Instant::now();
            heap.copy_from_slice(&source);
            println!("CPU writes the upload heap:           {:6.1} GB/s", rate(SIZE, started.elapsed().as_secs_f64()));
            // A page's worth: reads here are uncached and slow.
            let sample = (16 * MIB) as usize;
            let mut sink = vec![0u8; sample];
            let started = Instant::now();
            sink.copy_from_slice(&heap[..sample]);
            println!(
                "CPU reads the upload heap:            {:6.2} GB/s",
                rate(sample as u64, started.elapsed().as_secs_f64())
            );
            std::hint::black_box(&sink);
            // SAFETY: mapped above.
            unsafe { mapped.Unmap(0, None) };
        }
        // SAFETY: our event.
        unsafe { CloseHandle(event)? };
        Ok(())
    }
}

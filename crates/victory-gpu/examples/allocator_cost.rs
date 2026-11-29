//! What a command allocator costs on this card: the memory Windows counts for the process, on the card and shared.
fn main() -> windows::core::Result<()> {
    use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_0;
    use windows::Win32::Graphics::Direct3D12::*;
    use windows::Win32::Graphics::Dxgi::*;
    use windows::core::Interface;
    // SAFETY: plain D3D12 calls.
    unsafe {
        let mut device: Option<ID3D12Device> = None;
        D3D12CreateDevice(None, D3D_FEATURE_LEVEL_12_0, &mut device)?;
        let device = device.unwrap();
        let factory: IDXGIFactory4 = CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0))?;
        let adapter: IDXGIAdapter3 = factory.EnumAdapterByLuid(device.GetAdapterLuid())?;
        let used = || {
            let mut m = [DXGI_QUERY_VIDEO_MEMORY_INFO::default(); 2];
            let _ = adapter.QueryVideoMemoryInfo(0, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, &mut m[0]);
            let _ = adapter.QueryVideoMemoryInfo(0, DXGI_MEMORY_SEGMENT_GROUP_NON_LOCAL, &mut m[1]);
            m.map(|m| m.CurrentUsage as f64 / 1048576.0)
        };
        let queue: ID3D12CommandQueue = device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC { Type: D3D12_COMMAND_LIST_TYPE_DIRECT, ..Default::default() })?;
        let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE)?;
        let n = 256;
        for (what, kind, record) in [
            ("direct allocators", D3D12_COMMAND_LIST_TYPE_DIRECT, 0),
            ("direct, with a list open", D3D12_COMMAND_LIST_TYPE_DIRECT, 1),
            ("direct, a list recorded (2 barriers), run and reset", D3D12_COMMAND_LIST_TYPE_DIRECT, 2),
            ("compute, with a list open", D3D12_COMMAND_LIST_TYPE_COMPUTE, 1),
        ] {
            let a = used();
            let mut kept = Vec::new();
            let t = std::time::Instant::now();
            for _ in 0..n {
                let allocator: ID3D12CommandAllocator = device.CreateCommandAllocator(kind)?;
                let list: Option<ID3D12GraphicsCommandList> = if record > 0 { Some(device.CreateCommandList(0, kind, &allocator, None)?) } else { None };
                if record == 2 {
                    let l = list.as_ref().unwrap();
                    l.Close()?;
                    queue.ExecuteCommandLists(&[Some(l.cast()?)]);
                }
                kept.push((allocator, list));
            }
            let took = t.elapsed();
            queue.Signal(&fence, 1)?;
            std::thread::sleep(std::time::Duration::from_millis(300));
            if record == 2 {
                for (al, _) in &kept {
                    al.Reset()?;
                }
                std::thread::sleep(std::time::Duration::from_millis(300));
            }
            let b = used();
            println!("{what}: each {:.2} MB on the card, {:.2} MB shared, made in {:.2} ms each", (b[0] - a[0]) / n as f64, (b[1] - a[1]) / n as f64, took.as_secs_f64() * 1e3 / n as f64);
            drop(kept);
            std::thread::sleep(std::time::Duration::from_millis(300));
            let c = used();
            println!("   after letting go: {:+.0} MB card, {:+.0} MB shared", c[0] - a[0], c[1] - a[1]);
        }
    }
    Ok(())
}

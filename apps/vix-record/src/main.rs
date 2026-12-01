//! `vix-record <process id> <window> <file.mp4>`: records the window's picture
//! and what the process plays, until its standard input ends (the game ended
//! it, or is gone). H.264 and AAC, made by the card's encoder where Windows
//! has one. The picture is the one the desktop shows, copied on the card; a
//! frame is stored as it comes, at most some 70 a second.

#[cfg(not(windows))]
fn main() {}

#[cfg(windows)]
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let parsed = match args.as_slice() {
        [pid, window, file] => pid.parse().ok().zip(window.parse().ok()).map(|(p, w)| (p, w, file)),
        _ => None,
    };
    let Some((pid, window, file)) = parsed else {
        eprintln!("vix-record <process id> <window> <file.mp4>");
        std::process::exit(2);
    };
    match recorder::record(pid, window, file) {
        Ok(said) => eprintln!("{said}"),
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(1);
        }
    }
}

/// 100 ns units in a second, as Windows counts them here.
#[cfg_attr(not(windows), allow(dead_code))]
const SECOND: i64 = 10_000_000;
#[cfg_attr(not(windows), allow(dead_code))]
const FPS: i64 = 30;
/// The least time between stored frames: generated ones of 30 fps come 8 to 33 ms apart.
#[cfg_attr(not(windows), allow(dead_code))]
const LEAST: i64 = SECOND / 70;

/// Where a packet of `frames` sound frames belonging at `at` goes after
/// `written` ones: the silence before it and how many of its first frames are
/// left out. Less than 20 ms either way is the clocks' own.
#[cfg_attr(not(windows), allow(dead_code))]
fn place(written: i64, at: i64, frames: i64) -> (i64, i64) {
    const SLACK: i64 = 960;
    match at - written {
        ahead if ahead > SLACK => (ahead, 0),
        late if late < -SLACK => (0, (-late).min(frames)),
        _ => (0, 0),
    }
}

#[cfg(windows)]
mod recorder {
    use std::error::Error;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    use victory_hle::modules::audio::loopback::{FRAME_BYTES, RATE, open};
    use windows::Graphics::Capture::{Direct3D11CaptureFrame, Direct3D11CaptureFramePool, GraphicsCaptureItem};
    use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
    use windows::Graphics::DirectX::DirectXPixelFormat;
    use windows::Win32::Foundation::{HMODULE, HWND, POINT, RECT};
    use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
    use windows::Win32::Graphics::Direct3D11::*;
    use windows::Win32::Graphics::Dwm::{DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute};
    use windows::Win32::Graphics::Dxgi::IDXGIDevice;
    use windows::Win32::Graphics::Gdi::ClientToScreen;
    use windows::Win32::Media::Audio::{AUDCLNT_BUFFERFLAGS_SILENT, IAudioCaptureClient};
    use windows::Win32::Media::MediaFoundation::*;
    use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};
    use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
    use windows::Win32::System::WinRT::Direct3D11::{CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess};
    use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
    use windows::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext};
    use windows::Win32::UI::WindowsAndMessaging::GetClientRect;
    use windows::core::{GUID, HSTRING, Interface, factory};

    use super::{FPS, LEAST, SECOND, place};

    type Done<T> = Result<T, Box<dyn Error>>;

    const VIDEO_BITS: u32 = 10_000_000;
    const AUDIO_BYTES: u32 = 20_000;

    /// Now, on the clock the captured frames and sounds are stamped with.
    fn now() -> i64 {
        let (mut count, mut a_second) = (0, 1);
        // SAFETY: plain queries.
        unsafe {
            let _ = QueryPerformanceCounter(&mut count);
            let _ = QueryPerformanceFrequency(&mut a_second);
        }
        (i128::from(count) * i128::from(SECOND) / i128::from(a_second)) as i64
    }

    fn pair(high: u32, low: u32) -> u64 {
        u64::from(high) << 32 | u64::from(low)
    }

    fn media(major: &GUID, subtype: &GUID, numbers: &[(&GUID, u32)], pairs: &[(&GUID, u64)]) -> windows::core::Result<IMFMediaType> {
        // SAFETY: sets attributes of a type made here.
        unsafe {
            let kind = MFCreateMediaType()?;
            kind.SetGUID(&MF_MT_MAJOR_TYPE, major)?;
            kind.SetGUID(&MF_MT_SUBTYPE, subtype)?;
            for (key, value) in numbers {
                kind.SetUINT32(*key, *value)?;
            }
            for (key, value) in pairs {
                kind.SetUINT64(*key, *value)?;
            }
            Ok(kind)
        }
    }

    /// The window's picture without its frame, in the captured picture.
    fn client(window: HWND) -> windows::core::Result<RECT> {
        let (mut inner, mut corner, mut outer) = (RECT::default(), POINT::default(), RECT::default());
        // SAFETY: plain queries that fill our structures.
        unsafe {
            GetClientRect(window, &mut inner)?;
            let _ = ClientToScreen(window, &mut corner);
            DwmGetWindowAttribute(window, DWMWA_EXTENDED_FRAME_BOUNDS, (&raw mut outer).cast(), size_of::<RECT>() as u32)?;
        }
        let (left, top) = ((corner.x - outer.left).max(0), (corner.y - outer.top).max(0));
        Ok(RECT { left, top, right: left + inner.right, bottom: top + inner.bottom })
    }

    struct Video {
        window: HWND,
        context: ID3D11DeviceContext,
        samples: IMFVideoSampleAllocatorEx,
        stream: u32,
        size: (u32, u32),
        /// The first frame's time and the last stored one's.
        first: Option<i64>,
        last: i64,
        frames: u64,
        /// With every buffer still at the encoder.
        dropped: u64,
    }

    impl Video {
        fn frame(&mut self, writer: &IMFSinkWriter, frame: &Direct3D11CaptureFrame) -> Done<()> {
            let at = frame.SystemRelativeTime()?.Duration;
            if self.first.is_some() && at < self.last + LEAST {
                return Ok(());
            }
            let area = client(self.window)?;
            // SAFETY: the captured texture and a sample's own, copied where both have pixels.
            unsafe {
                let sample = match self.samples.AllocateSample() {
                    Ok(sample) => sample,
                    Err(e) if e.code() == MF_E_SAMPLEALLOCATOR_EMPTY => {
                        self.dropped += 1;
                        return Ok(());
                    }
                    Err(e) => return Err(e.into()),
                };
                let from: ID3D11Texture2D = frame.Surface()?.cast::<IDirect3DDxgiInterfaceAccess>()?.GetInterface()?;
                let mut is = D3D11_TEXTURE2D_DESC::default();
                from.GetDesc(&mut is);
                let buffer = sample.GetBufferByIndex(0)?;
                let on_card: IMFDXGIBuffer = buffer.cast()?;
                let mut to: Option<ID3D11Texture2D> = None;
                on_card.GetResource(&ID3D11Texture2D::IID, (&raw mut to).cast())?;
                let to = to.ok_or("a sample without a texture")?;
                let (left, top) = (area.left as u32, area.top as u32);
                let piece = D3D11_BOX {
                    left,
                    top,
                    front: 0,
                    right: (area.right as u32).min(left + self.size.0).min(is.Width),
                    bottom: (area.bottom as u32).min(top + self.size.1).min(is.Height),
                    back: 1,
                };
                if piece.right <= left || piece.bottom <= top {
                    return Ok(());
                }
                self.context.CopySubresourceRegion(&to, on_card.GetSubresourceIndex()?, 0, 0, 0, &from, 0, Some(&piece));
                buffer.SetCurrentLength(buffer.GetMaxLength()?)?;
                sample.SetSampleTime(at - *self.first.get_or_insert(at))?;
                sample.SetSampleDuration(SECOND / FPS)?;
                writer.WriteSample(self.stream, &sample)?;
            }
            self.last = at;
            self.frames += 1;
            Ok(())
        }
    }

    struct Sound {
        capture: IAudioCaptureClient,
        stream: u32,
        /// Frames stored since the video's first picture.
        written: i64,
    }

    impl Sound {
        fn write(&mut self, writer: &IMFSinkWriter, bytes: &[u8]) -> windows::core::Result<()> {
            if bytes.is_empty() {
                return Ok(());
            }
            let frames = (bytes.len() / FRAME_BYTES) as i64;
            // SAFETY: a buffer made here, filled whole.
            unsafe {
                let buffer = MFCreateMemoryBuffer(bytes.len() as u32)?;
                let mut data = std::ptr::null_mut();
                buffer.Lock(&mut data, None, None)?;
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), data, bytes.len());
                buffer.Unlock()?;
                buffer.SetCurrentLength(bytes.len() as u32)?;
                let sample = MFCreateSample()?;
                sample.AddBuffer(&buffer)?;
                sample.SetSampleTime(self.written * SECOND / i64::from(RATE))?;
                sample.SetSampleDuration(frames * SECOND / i64::from(RATE))?;
                writer.WriteSample(self.stream, &sample)?;
            }
            self.written += frames;
            Ok(())
        }

        fn silence(&mut self, writer: &IMFSinkWriter, frames: i64) -> windows::core::Result<()> {
            let second = vec![0; RATE as usize * FRAME_BYTES];
            let mut left = frames.max(0) as usize * FRAME_BYTES;
            while left > 0 {
                let n = left.min(second.len());
                self.write(writer, &second[..n])?;
                left -= n;
            }
            Ok(())
        }

        /// What was played since the last call; `first`: when the video begins.
        fn drain(&mut self, writer: &IMFSinkWriter, first: Option<i64>) -> windows::core::Result<()> {
            let frame_of = |at: i64, first: i64| (at - first) * i64::from(RATE) / SECOND;
            // SAFETY: a buffer is read only between `GetBuffer` and `ReleaseBuffer`.
            unsafe {
                while self.capture.GetNextPacketSize()? > 0 {
                    let (mut data, mut frames, mut flags, mut at) = (std::ptr::null_mut(), 0, 0, 0);
                    self.capture.GetBuffer(&mut data, &mut frames, &mut flags, None, Some(&mut at))?;
                    let mut bytes = Vec::new();
                    if let Some(first) = first {
                        let (before, skip) = place(self.written, frame_of(at as i64, first), i64::from(frames));
                        self.silence(writer, before)?;
                        let len = (i64::from(frames) - skip) as usize * FRAME_BYTES;
                        bytes = if flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0 {
                            vec![0; len]
                        } else {
                            std::slice::from_raw_parts(data.add(skip as usize * FRAME_BYTES), len).to_vec()
                        };
                    }
                    self.capture.ReleaseBuffer(frames)?;
                    self.write(writer, &bytes)?;
                }
            }
            // Nothing played for half a second: the file's writer waits for sound otherwise.
            if let Some(first) = first {
                let behind = frame_of(now(), first) - self.written;
                if behind > i64::from(RATE / 2) {
                    self.silence(writer, behind - i64::from(RATE / 4))?;
                }
            }
            Ok(())
        }
    }

    pub fn record(pid: u32, window: isize, file: &str) -> Done<String> {
        let ended = Arc::new(AtomicBool::new(false));
        std::thread::spawn({
            let ended = ended.clone();
            move || {
                let _ = std::io::copy(&mut std::io::stdin(), &mut std::io::sink());
                ended.store(true, Ordering::Relaxed);
            }
        });
        let window = HWND(window as *mut _);
        // SAFETY: COM calls with parameters built here.
        unsafe {
            let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
            MFStartup(MF_VERSION, MFSTARTUP_FULL)?;

            let (mut device, mut context) = (None, None);
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )?;
            let (device, context) = device.zip(context).ok_or("no Direct3D 11 device")?;
            let _ = device.cast::<ID3D11Multithread>()?.SetMultithreadProtected(true);
            let (mut token, mut manager) = (0, None);
            MFCreateDXGIDeviceManager(&mut token, &mut manager)?;
            let manager = manager.ok_or("no device manager")?;
            manager.ResetDevice(&device, token)?;

            let area = client(window)?;
            // H.264's sizes are even.
            let size = ((area.right - area.left) as u32 & !1, (area.bottom - area.top) as u32 & !1);
            if size.0 == 0 || size.1 == 0 {
                return Err("the window has no picture".into());
            }

            let mut attributes = None;
            MFCreateAttributes(&mut attributes, 4)?;
            let attributes = attributes.ok_or("no attributes")?;
            attributes.SetUnknown(&MF_SINK_WRITER_D3D_MANAGER, &manager)?;
            attributes.SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, 1)?;
            attributes.SetUINT32(&MF_SINK_WRITER_DISABLE_THROTTLING, 1)?;
            let writer = MFCreateSinkWriterFromURL(&HSTRING::from(file), None, &attributes)?;

            let picture = [
                (&MF_MT_FRAME_SIZE, pair(size.0, size.1)),
                (&MF_MT_FRAME_RATE, pair(FPS as u32, 1)),
                (&MF_MT_PIXEL_ASPECT_RATIO, pair(1, 1)),
            ];
            let progressive = (&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32);
            let stored = media(&MFMediaType_Video, &MFVideoFormat_H264, &[(&MF_MT_AVG_BITRATE, VIDEO_BITS), progressive], &picture)?;
            let given = media(&MFMediaType_Video, &MFVideoFormat_ARGB32, &[progressive], &picture)?;
            let stream = writer.AddStream(&stored)?;
            writer.SetInputMediaType(stream, &given, None)?;

            // (Without sound on a Windows that cannot give a process's.)
            let sound = match open(pid) {
                Ok(opened) => Some(opened),
                Err(e) => {
                    eprintln!("no sound: {e}");
                    None
                }
            };
            let mut sound = match sound {
                Some((audio, capture)) => {
                    let pcm = [
                        (&MF_MT_AUDIO_NUM_CHANNELS, 2),
                        (&MF_MT_AUDIO_SAMPLES_PER_SECOND, RATE),
                        (&MF_MT_AUDIO_BITS_PER_SAMPLE, 16),
                    ];
                    let aac = [pcm[0], pcm[1], pcm[2], (&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, AUDIO_BYTES)];
                    let stream = writer.AddStream(&media(&MFMediaType_Audio, &MFAudioFormat_AAC, &aac, &[])?)?;
                    let given = [
                        pcm[0],
                        pcm[1],
                        pcm[2],
                        (&MF_MT_AUDIO_BLOCK_ALIGNMENT, FRAME_BYTES as u32),
                        (&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, RATE * FRAME_BYTES as u32),
                    ];
                    writer.SetInputMediaType(stream, &media(&MFMediaType_Audio, &MFAudioFormat_PCM, &given, &[])?, None)?;
                    audio.Start()?;
                    Some(Sound { capture, stream, written: 0 })
                }
                None => None,
            };
            writer.BeginWriting()?;

            let mut samples: Option<IMFVideoSampleAllocatorEx> = None;
            MFCreateVideoSampleAllocatorEx(&IMFVideoSampleAllocatorEx::IID, (&raw mut samples).cast())?;
            let samples = samples.ok_or("no sample allocator")?;
            samples.SetDirectXManager(&manager)?;
            let mut attributes = None;
            MFCreateAttributes(&mut attributes, 1)?;
            let attributes = attributes.ok_or("no attributes")?;
            attributes.SetUINT32(&MF_SA_D3D11_BINDFLAGS, (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32)?;
            samples.InitializeSampleAllocatorEx(2, 8, &attributes, &given)?;

            let item: GraphicsCaptureItem = factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()?.CreateForWindow(window)?;
            let on: IDirect3DDevice = CreateDirect3D11DeviceFromDXGIDevice(&device.cast::<IDXGIDevice>()?)?.cast()?;
            let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(&on, DirectXPixelFormat::B8G8R8A8UIntNormalized, 2, item.Size()?)?;
            let session = pool.CreateCaptureSession(&item)?;
            session.SetIsCursorCaptureEnabled(false)?;
            session.StartCapture()?;

            let mut video = Video { window, context, samples, stream, size, first: None, last: 0, frames: 0, dropped: 0 };
            let mut step = || -> Done<()> {
                // (No frame: an error too.)
                while let Ok(frame) = pool.TryGetNextFrame() {
                    // The window is gone: the game is closing.
                    if client(window).is_ok() {
                        video.frame(&writer, &frame)?;
                    }
                    frame.Close()?;
                }
                if let Some(sound) = &mut sound {
                    sound.drain(&writer, video.first)?;
                }
                Ok(())
            };
            let mut failed = None;
            while !ended.load(Ordering::Relaxed) {
                if let Err(e) = step() {
                    failed = Some(e);
                    break;
                }
                std::thread::sleep(Duration::from_millis(4));
            }
            // What came before an error is kept.
            let _ = session.Close();
            let _ = pool.Close();
            if video.frames == 0 {
                return Err(failed.unwrap_or_else(|| "no picture came".into()));
            }
            writer.Finalize()?;
            let seconds = (video.last - video.first.unwrap_or_default()) as f64 / SECOND as f64;
            let said = format!("{} pictures in {seconds:.1} s at {}x{}, {} left out", video.frames, size.0, size.1, video.dropped);
            match failed {
                Some(e) => Err(format!("ended by {e}; kept {said}").into()),
                None => Ok(said),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::place;

    #[test]
    fn sound_stays_with_the_picture() {
        assert_eq!(place(0, 0, 480), (0, 0));
        assert_eq!(place(4800, 5000, 480), (0, 0)); // the clocks' own
        assert_eq!(place(4800, 14_400, 480), (9600, 0)); // nothing was played
        assert_eq!(place(14_400, 4800, 480), (0, 480)); // wholly before
        assert_eq!(place(14_400, 13_400, 4800), (0, 1000)); // its beginning before
    }
}

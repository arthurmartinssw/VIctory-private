//! F6 starts and ends a video of the game, made by `vix-record.exe` beside
//! this program: a process of its own, so that the video is whole when the
//! game closes or crashes, and the encoder is not in the title's process.

use std::path::PathBuf;
use std::process::{ChildStdin, Command, Stdio};
use std::sync::Mutex;

/// The running recorder's process id and standard input, whose end ends it.
static RUNNING: Mutex<Option<(u32, ChildStdin)>> = Mutex::new(None);

/// Ends the video being made of `hwnd`, else starts one, on a thread of its
/// own: the window's does not wait for the process.
pub(crate) fn toggle(hwnd: windows_sys::Win32::Foundation::HWND) {
    let hwnd = hwnd as usize;
    let _ = std::thread::Builder::new().name("video recorder".into()).spawn(move || {
        if let Err(e) = run(hwnd) {
            tracing::warn!("no video recorded: {e}");
        }
    });
}

fn run(hwnd: usize) -> std::io::Result<()> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000; // nor the console's Ctrl+C
    let running = || RUNNING.lock().unwrap_or_else(|e| e.into_inner());
    let (mut child, file) = {
        let mut running = running();
        if running.take().is_some() {
            return Ok(());
        }
        let file = file()?;
        let mut child = Command::new(std::env::current_exe()?.with_file_name("vix-record.exe"))
            .args([std::process::id().to_string(), hwnd.to_string()])
            .arg(&file)
            .creation_flags(CREATE_NO_WINDOW)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()?;
        if let Some(stdin) = child.stdin.take() {
            *running = Some((child.id(), stdin));
        }
        (child, file)
    };
    tracing::info!(file = %file.display(), "recording a video (F6 ends it)");
    let id = child.id();
    let mut said = String::new();
    if let Some(mut stderr) = child.stderr.take() {
        let _ = std::io::Read::read_to_string(&mut stderr, &mut said);
    }
    let status = child.wait()?;
    // It ended by itself: the next F6 starts another.
    running().take_if(|(running, _)| *running == id);
    if status.success() {
        tracing::info!(file = %file.display(), "video recorded: {}", said.trim());
        Ok(())
    } else {
        Err(std::io::Error::other(format!("{status}: {}", said.trim())))
    }
}

/// A new file of the user's videos folder, named by the time.
fn file() -> std::io::Result<PathBuf> {
    let home = std::env::var_os("USERPROFILE").ok_or(std::io::ErrorKind::NotFound)?;
    let folder = PathBuf::from(home).join("Videos").join("VIx-dev");
    std::fs::create_dir_all(&folder)?;
    // SAFETY: fills our structure.
    let t = unsafe {
        let mut t = std::mem::zeroed();
        windows_sys::Win32::System::SystemInformation::GetLocalTime(&mut t);
        t
    };
    Ok(folder.join(format!(
        "VIx-dev {}-{:02}-{:02} {:02}-{:02}-{:02}.mp4",
        t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond
    )))
}

//! Xbox Series shaders to host shaders.
//!
//! An Xbox Series shader is a standard DXBC container ([`dxbc`]). Its `DXIL`
//! part ([`dxil`]) may carry Xbox additions around the LLVM bitcode: an
//! `XDAT` table before it indexing blobs after it, among them `xbop`
//! (compiler options) and the zlib-compressed GFX10 code. The bitcode may use
//! console-only intrinsics, so the GFX10 code is translated in general.

pub mod dxbc;
pub mod dxil;
pub mod emit;
pub mod gfx10;
pub mod io;
pub mod ir;
pub mod native;
pub mod range;
pub mod resource;
pub mod structure;

pub use dxbc::{Container, FourCC, Part};
pub use dxil::{DxilProgram, ShaderKind, XboxExtras};
pub use native::{
    HwStage, NativeProgram, ResourceType, RootParam, RootType, UsedResource, native_programs,
};

/// A hash of what this translator is built from: its sources, manifest and
/// build script, the workspace's lock file and the compiler's version. Caches
/// of translations key on it, so a changed translator never serves an old
/// translation.
pub const SOURCE_HASH: &str = env!("VICTORY_SHADER_SOURCE_HASH");

/// D3D12 Agility SDK: the runtime version every binary linking this crate
/// asks for, loaded from `D3D12\D3D12Core.dll` beside the executable when the
/// OS's own is older (Windows 10's has no shader model 6.6). Without that
/// file the OS's runtime is used. Exported by the build scripts; must match
/// the SDK copied there (`VICTORY_D3D12_SDK`, README).
#[cfg(windows)]
#[unsafe(no_mangle)]
#[allow(non_upper_case_globals)]
pub static D3D12SDKVersion: u32 = 620;

/// Where [`D3D12SDKVersion`]'s runtime is, relative to the executable.
#[cfg(windows)]
#[unsafe(no_mangle)]
#[allow(non_upper_case_globals)]
pub static D3D12SDKPath: &[u8; 9] = b".\\D3D12\\\0";

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum ShaderError {
    #[error("not a DXBC container")]
    NotDxbc,
    #[error("malformed shader: {0}")]
    Malformed(&'static str),
    #[error("GFX10 code at {offset:#x}: {reason}")]
    Isa { offset: usize, reason: &'static str },
    /// Valid code the translator cannot handle yet: an opcode name or a construct.
    #[error("GFX10 code at {offset:#x}: {what} is not supported")]
    Unsupported { offset: usize, what: &'static str },
}

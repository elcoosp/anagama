//! `tsn-cg-patch`: copy-and-patch stencil prototype (Q1 row 2, ADR-11 T0.5).
//!
//! Each LIR op shape has a fixed-size precompiled aarch64 stencil (byte
//! templates in `stencil.rs`). Compilation = memcpy stencils into an
//! executable buffer + patch immediates (slot offsets are baked in the
//! template shape, branch/call/constant addresses patched in pass 2).
//! Values live in a stack frame addressed by x19; block params are slots.
//! Supported subset (explicit `Err` otherwise): arithmetic consts/cmp/cvt,
//! internal calls, branches, return, COPY. Hosts: aarch64 only (prototype).

#[cfg(target_arch = "aarch64")]
mod exec;
#[cfg(target_arch = "aarch64")]
mod stencil;

use tsn_cg::{Backend, CompiledFn};
use tsn_lir::LirModule;

#[cfg(target_arch = "aarch64")]
pub use stencil::register_host;
#[cfg(not(target_arch = "aarch64"))]
pub fn register_host(_name: &str, _addr: usize) {}

pub struct PatchBackend;

impl Backend for PatchBackend {
    fn name(&self) -> &str {
        "copy-and-patch-stencil"
    }
    fn compile(&self, module: &LirModule) -> Result<Box<dyn CompiledFn>, String> {
        #[cfg(target_arch = "aarch64")]
        {
            crate::stencil::compile(module)
        }
        #[cfg(not(target_arch = "aarch64"))]
        {
            let _ = module;
            Err("copy-and-patch stencil backend supports aarch64 hosts only (prototype)".into())
        }
    }
}

/// Measure stencil compile time for one module (µs-scale target, ADR-11 T0.5).
pub fn compile_time_us(module: &LirModule) -> Result<(u128, Box<dyn CompiledFn>), String> {
    let t0 = std::time::Instant::now();
    let c = PatchBackend.compile(module)?;
    Ok((t0.elapsed().as_micros(), c))
}

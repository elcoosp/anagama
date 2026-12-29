//! `anagama-cg-patch`: copy-and-patch stencil backend plus a wasm module
//! emitter (ADR-11).
//!
//! Each LIR op shape has a fixed-size precompiled stencil (byte templates in
//! `stencil.rs` for aarch64 and `stencil_x86.rs` for x86_64). Compilation
//! copies stencils into an executable buffer and patches immediates (slot
//! offsets are baked into the template shape, branch/call/constant addresses
//! patched in pass 2). Values live in a stack frame addressed by the pinned
//! register; block params are slots. Ops a stencil does not cover return an
//! explicit `Err` naming the unsupported op.
//!
//! [`wasm::compile_wasm`] emits a wasm module for the same LIR subset.

#[cfg(any(target_arch = "aarch64", all(target_arch = "x86_64", not(windows))))]
mod exec;
#[cfg(target_arch = "aarch64")]
mod stencil;
#[cfg(all(target_arch = "x86_64", not(windows)))]
mod stencil_x86;

use anagama_cg::{Backend, CompiledFn};
use anagama_lir::LirModule;
use std::collections::HashMap;
use std::sync::Mutex;

static HOSTS: Mutex<Option<HashMap<String, usize>>> = Mutex::new(None);

/// Register a host function address by name (e.g. "anagama_print_num").
pub fn register_host(name: &str, addr: usize) {
    HOSTS
        .lock()
        .unwrap()
        .get_or_insert_with(HashMap::new)
        .insert(name.to_string(), addr);
}

#[allow(dead_code)] // unused on targets with no stencil backend (e.g. windows)
pub(crate) fn host_addr(name: &str) -> Result<usize, String> {
    HOSTS
        .lock()
        .unwrap()
        .as_ref()
        .and_then(|m| m.get(name).copied())
        .ok_or_else(|| format!("no host fn registered: {name}"))
}

/// LIR `REGEX_OP` aux code -> host symbol name (PAH52).
pub(crate) fn regex_host_name(aux: u32) -> Result<&'static str, String> {
    Ok(match aux {
        0 => "anagama_regex_test",
        1 => "anagama_regex_exec",
        2 => "anagama_regex_match",
        3 => "anagama_regex_search",
        4 => "anagama_regex_split",
        5 => "anagama_regex_replace",
        6 => "anagama_regex_replace_all",
        other => return Err(format!("bad REGEX_OP aux {other}")),
    })
}

pub mod wasm;

pub use wasm::compile_wasm;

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
        #[cfg(all(target_arch = "x86_64", not(any(windows, target_arch = "aarch64"))))]
        {
            crate::stencil_x86::compile(module)
        }
        #[cfg(not(any(target_arch = "aarch64", all(target_arch = "x86_64", not(windows)))))]
        {
            let _ = module;
            Err("copy-and-patch stencil backend supports aarch64 and x86_64 (non-Windows) hosts only (prototype)".into())
        }
    }
}

/// Measure stencil compile time for one module (µs-scale target, ADR-11 T0.5).
pub fn compile_time_us(module: &LirModule) -> Result<(u128, Box<dyn CompiledFn>), String> {
    let t0 = std::time::Instant::now();
    let c = PatchBackend.compile(module)?;
    Ok((t0.elapsed().as_micros(), c))
}

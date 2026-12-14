//! Executable buffer allocation via mmap (unix). MAP_JIT on macOS.

#![allow(clippy::missing_safety_doc)]

use std::os::raw::{c_int, c_void};

unsafe extern "C" {
    fn mmap(
        addr: *mut c_void,
        len: usize,
        prot: c_int,
        flags: c_int,
        fd: c_int,
        off: i64,
    ) -> *mut c_void;
    fn munmap(addr: *mut c_void, len: usize) -> c_int;
    #[cfg(target_arch = "aarch64")]
    fn mprotect(addr: *mut c_void, len: usize, prot: c_int) -> c_int;
}

const PROT_READ: c_int = 0x1;
const PROT_WRITE: c_int = 0x2;
#[cfg(target_arch = "aarch64")]
const PROT_EXEC: c_int = 0x4;
const MAP_PRIVATE: c_int = 0x02;
#[cfg(target_os = "macos")]
const MAP_ANON: c_int = 0x1000;
#[cfg(not(target_os = "macos"))]
const MAP_ANON: c_int = 0x20;
#[cfg(target_os = "macos")]
#[allow(dead_code)]
const MAP_JIT: c_int = 0x800;

pub struct ExecBuf {
    ptr: *mut c_void,
    len: usize,
}

// SAFETY: the buffer is only written before any call and executed on the
// thread that owns the handle at call time; no data races on its contents.
unsafe impl Send for ExecBuf {}

impl ExecBuf {
    pub fn alloc(len: usize) -> Result<Self, String> {
        // RW first, flip to RX after writing (Cranelift's proven pattern;
        // RWX/MAP_JIT write-protect faults on this host).
        let flags = MAP_PRIVATE | MAP_ANON;
        let page_len = len.div_ceil(0x1000) * 0x1000;
        let ptr = unsafe {
            mmap(
                std::ptr::null_mut(),
                page_len,
                PROT_READ | PROT_WRITE,
                flags,
                -1,
                0,
            )
        };
        if ptr as isize == -1 || ptr.is_null() {
            return Err("mmap executable buffer failed".into());
        }
        Ok(Self { ptr, len: page_len })
    }
    pub fn addr(&self) -> usize {
        self.ptr as usize
    }
    #[allow(dead_code)]
    pub fn as_slice(&self) -> &[u8] {
        unsafe { std::slice::from_raw_parts(self.ptr as *const u8, self.len) }
    }
    pub fn write(&self, bytes: &[u8]) {
        unsafe {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), self.ptr as *mut u8, bytes.len());
            // instruction cache sync on aarch64 (DC CVAU / IC IVAU via libkern):
            #[cfg(target_arch = "aarch64")]
            {
                unsafe extern "C" {
                    fn sys_icache_invalidate(start: *mut c_void, size: usize);
                }
                sys_icache_invalidate(self.ptr, self.len);
                let rc = mprotect(self.ptr, self.len, PROT_READ | PROT_EXEC);
                debug_assert_eq!(rc, 0);
            }
        }
    }
}

impl Drop for ExecBuf {
    fn drop(&mut self) {
        unsafe {
            munmap(self.ptr, self.len);
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn exec_ret_only() {
        let buf = super::ExecBuf::alloc(16).unwrap();
        buf.write(&0xD65F03C0u32.to_le_bytes());
        let f: extern "C" fn() = unsafe { std::mem::transmute(buf.addr()) };
        f();
    }
    #[test]
    fn exec_mov_imm_ret() {
        let buf = super::ExecBuf::alloc(16).unwrap();
        // mov x0, #42 ; ret
        let words: [u32; 2] = [0xD280_0000 | (42 << 5), 0xD65F_03C0];
        let mut bytes = Vec::new();
        for w in words {
            bytes.extend_from_slice(&w.to_le_bytes());
        }
        buf.write(&bytes);
        let f: extern "C" fn() -> i64 = unsafe { std::mem::transmute(buf.addr()) };
        assert_eq!(f(), 42);
    }
}

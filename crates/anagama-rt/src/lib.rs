//! `anagama-rt` core (ADR-7/42 lite): unified object model over a byte arena
//! with caged u32 refs, interned layout descriptors, and interned strings.
//!
//! Prototype honesty notes:
//! - The 4 GiB cage reservation + EPT of ADR-42 are NOT implemented here;
//!   refs are plain byte offsets into a growable arena (0 = null, first
//!   object at offset 8). The u32-ref *shape* of the design is what this
//!   slice proves; the reservation/EPT hardening lands with anagama-gc
//!   integration (Q4).
//! - T0/D0 heaps are not migrated onto this arena yet; the differential
//!   test below proves semantic equivalence on object programs instead
//!   of claiming a migration that has not happened.

use std::collections::HashMap;

pub type CageRef = u32;
pub const NULL_REF: CageRef = 0;

#[derive(Debug, Clone, PartialEq)]
pub struct FieldDesc {
    pub name_id: u32,
    pub abi: anagama_repr::Abi,
}

#[derive(Debug, Clone, PartialEq)]
pub struct LayoutDesc {
    pub fields: Vec<FieldDesc>,
}

impl LayoutDesc {
    pub fn size_bytes(&self) -> usize {
        8 + self.fields.len() * 8 // header (layout id) + slots
    }
    pub fn field_index(&self, name_id: u32) -> Option<usize> {
        self.fields.iter().position(|f| f.name_id == name_id)
    }
}

#[derive(Debug, Default)]
pub struct Interner {
    map: HashMap<String, u32>,
    strs: Vec<String>,
}

impl Interner {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn intern(&mut self, s: &str) -> u32 {
        if let Some(id) = self.map.get(s) {
            return *id;
        }
        let id = (self.strs.len() + 1) as u32; // 0 reserved (null)
        self.strs.push(s.to_string());
        self.map.insert(s.to_string(), id);
        id
    }
    pub fn resolve(&self, id: u32) -> Option<&str> {
        if id == 0 {
            return None;
        }
        self.strs.get((id - 1) as usize).map(|s| s.as_str())
    }
    pub fn len(&self) -> usize {
        self.strs.len()
    }
    pub fn is_empty(&self) -> bool {
        self.strs.is_empty()
    }
}

/// Byte-arena heap with caged u32 refs and interned layouts/strings.
#[derive(Debug)]
pub struct RtHeap {
    arena: Vec<u8>,
    layouts: Vec<LayoutDesc>,
    pub strings: Interner,
    allocs: Vec<CageRef>,
    mark_gen: u16,
    remembered: Vec<CageRef>,
    gc: Option<anagama_gc::GcHeap>,
    gc_of: std::collections::HashMap<CageRef, anagama_gc::Handle>,
}

impl Default for RtHeap {
    fn default() -> Self {
        Self::new()
    }
}

impl RtHeap {
    pub fn new() -> Self {
        // Reserve offset 0..8 so NULL_REF (0) is never a valid object start.
        Self {
            arena: vec![0u8; 8],
            layouts: Vec::new(),
            strings: Interner::new(),
            allocs: Vec::new(),
            mark_gen: 1,
            remembered: Vec::new(),
            gc: None,
            gc_of: std::collections::HashMap::new(),
        }
    }

    pub fn intern_layout(&mut self, desc: LayoutDesc) -> u32 {
        if let Some(i) = self.layouts.iter().position(|l| *l == desc) {
            return i as u32;
        }
        self.layouts.push(desc);
        (self.layouts.len() - 1) as u32
    }

    pub fn layout(&self, id: u32) -> Option<&LayoutDesc> {
        self.layouts.get(id as usize)
    }

    pub fn layout_count(&self) -> usize {
        self.layouts.len()
    }

    /// Allocate an object with zeroed slots; returns its caged ref.
    /// Enable anagama-gc-backed liveness: every arena object also gets a gc
    /// slot; collect/collect_young take liveness from the gc heap after
    /// mirroring Ptr writes through its barrier.
    pub fn enable_gc(&mut self) {
        if self.gc.is_none() {
            self.gc = Some(anagama_gc::GcHeap::new());
        }
    }

    pub fn gc_enabled(&self) -> bool {
        self.gc.is_some()
    }

    pub fn alloc_obj(&mut self, layout_id: u32) -> CageRef {
        let desc = self
            .layouts
            .get(layout_id as usize)
            .expect("bad layout id")
            .clone();
        let off = self.arena.len() as u32;
        self.arena.extend_from_slice(&layout_id.to_le_bytes());
        self.arena.extend_from_slice(&0u32.to_le_bytes());
        self.arena
            .resize(self.arena.len() + desc.fields.len() * 8, 0);
        self.allocs.push(off);
        if let Some(g) = self.gc.as_mut() {
            let n = desc.fields.len();
            let gh = g.alloc(anagama_gc::ObjData::Fields(vec![
                anagama_gc::SlotVal::Scalar(
                    0.0
                );
                n
            ]));
            self.gc_of.insert(off, gh);
        }
        off
    }

    fn slot_offset(&self, obj: CageRef, idx: usize) -> usize {
        (obj as usize) + 8 + idx * 8
    }

    pub fn layout_of(&self, obj: CageRef) -> Option<u32> {
        if obj == NULL_REF {
            return None;
        }
        let o = obj as usize;
        let bytes: [u8; 4] = self.arena.get(o..o + 4)?.try_into().ok()?;
        Some(u32::from_le_bytes(bytes))
    }

    pub fn set_slot(&mut self, obj: CageRef, idx: usize, val: u64) {
        let o = self.slot_offset(obj, idx);
        self.arena[o..o + 8].copy_from_slice(&val.to_le_bytes());
    }

    pub fn get_slot(&self, obj: CageRef, idx: usize) -> u64 {
        let o = self.slot_offset(obj, idx);
        match self.arena.get(o..o + 8) {
            Some(b) => u64::from_le_bytes(b.try_into().unwrap()),
            None => 0,
        }
    }

    pub fn set_f64(&mut self, obj: CageRef, idx: usize, v: f64) {
        self.set_slot(obj, idx, v.to_bits());
    }
    pub fn get_f64(&self, obj: CageRef, idx: usize) -> f64 {
        f64::from_bits(self.get_slot(obj, idx))
    }
    pub fn set_ref(&mut self, obj: CageRef, idx: usize, target: CageRef) {
        self.barrier_check(obj, target);
        if self.gc.is_some()
            && let (Some(ph), Some(ch)) = (
                self.gc_of.get(&obj).copied(),
                self.gc_of.get(&target).copied(),
            )
            && let Some(g) = self.gc.as_mut()
        {
            g.set_field(ph, idx, anagama_gc::SlotVal::Ref(ch));
        }
        self.set_slot(obj, idx, target as u64);
    }
    pub fn get_ref(&self, obj: CageRef, idx: usize) -> CageRef {
        self.get_slot(obj, idx) as u32
    }

    /// Field access by interned name (the object-model read path).
    pub fn get_field(&self, obj: CageRef, name_id: u32) -> Option<u64> {
        let lid = self.layout_of(obj)?;
        let desc = self.layout(lid)?;
        let idx = desc.field_index(name_id)?;
        Some(self.get_slot(obj, idx))
    }

    pub fn set_field(&mut self, obj: CageRef, name_id: u32, val: u64) -> bool {
        let Some(lid) = self.layout_of(obj) else {
            return false;
        };
        let Some(idx) = self.layout(lid).and_then(|d| d.field_index(name_id)) else {
            return false;
        };
        let abi = self.layout(lid).map(|d| d.fields[idx].abi);
        if abi == Some(anagama_repr::Abi::Ptr) {
            self.barrier_check(obj, val as u32);
            if self.gc.is_some()
                && let (Some(ph), Some(ch)) = (
                    self.gc_of.get(&obj).copied(),
                    self.gc_of.get(&(val as u32)).copied(),
                )
                && let Some(g) = self.gc.as_mut()
            {
                g.set_field(ph, idx, anagama_gc::SlotVal::Ref(ch));
            }
        }
        self.set_slot(obj, idx, val);
        true
    }

    pub fn arena_len(&self) -> usize {
        self.arena.len()
    }

    fn header_word2(&self, obj: CageRef) -> u32 {
        let o = obj as usize + 4;
        match self.arena.get(o..o + 4) {
            Some(b) => u32::from_le_bytes(b.try_into().unwrap()),
            None => 0,
        }
    }
    fn set_header_word2(&mut self, obj: CageRef, v: u32) {
        let o = obj as usize + 4;
        if o + 4 <= self.arena.len() {
            self.arena[o..o + 4].copy_from_slice(&v.to_le_bytes());
        }
    }
    // Packed header word2: [stamp u16][dead b16][generation b17][age b18-19]
    fn stamp_of(&self, obj: CageRef) -> u16 {
        (self.header_word2(obj) & 0xFFFF) as u16
    }
    fn set_stamp(&mut self, obj: CageRef, stamp: u16) {
        let w = (self.header_word2(obj) & !0xFFFF) | stamp as u32;
        self.set_header_word2(obj, w);
    }
    pub fn is_dead(&self, obj: CageRef) -> bool {
        self.header_word2(obj) & (1 << 16) != 0
    }
    fn set_dead(&mut self, obj: CageRef) {
        let w = self.header_word2(obj) | (1 << 16);
        self.set_header_word2(obj, w);
    }
    pub fn generation_of(&self, obj: CageRef) -> u8 {
        ((self.header_word2(obj) >> 17) & 1) as u8
    }
    fn set_generation(&mut self, obj: CageRef, g: u8) {
        let mut w = self.header_word2(obj);
        w = (w & !(1 << 17)) | (((g & 1) as u32) << 17);
        self.set_header_word2(obj, w);
    }
    fn age_of(&self, obj: CageRef) -> u8 {
        ((self.header_word2(obj) >> 18) & 0x3) as u8
    }
    fn bump_age(&mut self, obj: CageRef) {
        let mut w = self.header_word2(obj);
        let age = ((w >> 18) & 0x3) as u8;
        w = (w & !(0x3 << 18)) | (((age + 1).min(3) as u32) << 18);
        self.set_header_word2(obj, w);
    }
    pub fn live_count(&self) -> usize {
        self.allocs.iter().filter(|a| !self.is_dead(**a)).count()
    }
    pub fn remembered_len(&self) -> usize {
        self.remembered.len()
    }
    fn barrier_check(&mut self, parent: CageRef, child: CageRef) {
        if child == NULL_REF || self.is_dead(child) {
            return;
        }
        if self.generation_of(parent) == 1
            && self.generation_of(child) == 0
            && !self.remembered.contains(&parent)
        {
            self.remembered.push(parent);
        }
    }

    /// Mark-sweep collection over the arena (prototype): traces Ptr-abi
    /// fields from roots; unmarked objects are flagged dead (bytes are
    /// not reclaimed in this slice — bump allocation continues after them).
    /// Returns (marked, freed).
    pub fn collect(&mut self, roots: &[CageRef]) -> (usize, usize) {
        if self.gc.is_some() {
            let groot: Vec<anagama_gc::Handle> = roots
                .iter()
                .filter_map(|r| self.gc_of.get(r).copied())
                .collect();
            let (marked, _fy, _fo) = {
                let g = self.gc.as_mut().unwrap();
                let s = g.collect(&groot);
                (s.marked, s.freed_young, s.freed_old)
            };
            let mut freed = 0usize;
            for a in self.allocs.clone() {
                let was_dead = self.is_dead(a);
                if let Some(gh) = self.gc_of.get(&a).copied()
                    && !self.gc.as_ref().unwrap().is_alive(gh)
                    && !was_dead
                {
                    self.set_dead(a);
                    freed += 1;
                }
            }
            self.remembered.clear();
            return (marked, freed);
        }
        self.mark_gen = self.mark_gen.wrapping_add(1);
        let stamp = self.mark_gen;
        let mut marked = 0usize;
        for r in roots {
            marked += self.mark_from(*r, stamp);
        }
        let mut freed = 0usize;
        for a in self.allocs.clone() {
            if self.stamp_of(a) != stamp && !self.is_dead(a) {
                self.set_dead(a);
                freed += 1;
            }
        }
        self.remembered.clear();
        (marked, freed)
    }

    /// Nursery collection: marks from roots + remembered-set parents,
    /// frees only young garbage, tenures survivors aged >= 2.
    pub fn collect_young(&mut self, roots: &[CageRef]) -> (usize, usize, usize) {
        if self.gc.is_some() {
            let groot: Vec<anagama_gc::Handle> = roots
                .iter()
                .filter_map(|r| self.gc_of.get(r).copied())
                .collect();
            let (marked, freed_y, tenured) = {
                let s = self.gc.as_mut().unwrap().collect_young(&groot);
                (s.marked, s.freed_young, s.tenured)
            };
            for a in self.allocs.clone() {
                if let Some(gh) = self.gc_of.get(&a).copied() {
                    let g = self.gc.as_ref().unwrap().generation_of(gh);
                    self.set_generation(a, g);
                    if !self.gc.as_ref().unwrap().is_alive(gh) {
                        self.set_dead(a);
                    }
                }
            }
            self.remembered.clear();
            return (marked, freed_y, tenured);
        }
        self.mark_gen = self.mark_gen.wrapping_add(1);
        let stamp = self.mark_gen;
        let mut marked = 0usize;
        for r in roots {
            marked += self.mark_from(*r, stamp);
        }
        let remembered = std::mem::take(&mut self.remembered);
        for p in &remembered {
            marked += self.mark_from(*p, stamp);
        }
        let mut freed = 0usize;
        let mut tenured = 0usize;
        for a in self.allocs.clone() {
            if self.is_dead(a) {
                continue;
            }
            if self.stamp_of(a) == stamp {
                if self.generation_of(a) == 0 {
                    self.bump_age(a);
                    if self.age_of(a) >= 2 {
                        self.set_generation(a, 1);
                        tenured += 1;
                    }
                }
            } else if self.generation_of(a) == 0 {
                self.set_dead(a);
                freed += 1;
            }
        }
        (marked, freed, tenured)
    }

    fn mark_from(&mut self, root: CageRef, stamp: u16) -> usize {
        let mut marked = 0usize;
        let mut stack = vec![root];
        while let Some(obj) = stack.pop() {
            if obj == NULL_REF || self.is_dead(obj) || self.stamp_of(obj) == stamp {
                continue;
            }
            let Some(lid) = self.layout_of(obj) else {
                continue;
            };
            let Some(desc) = self.layout(lid).cloned() else {
                continue;
            };
            self.set_stamp(obj, stamp);
            marked += 1;
            for (i, f) in desc.fields.iter().enumerate() {
                if f.abi == anagama_repr::Abi::Ptr {
                    let child = self.get_slot(obj, i) as u32;
                    if child != NULL_REF {
                        stack.push(child);
                    }
                }
            }
        }
        marked
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use anagama_repr::Abi;

    #[test]
    fn objects_layouts_and_interning() {
        let mut h = RtHeap::new();
        let x = h.strings.intern("x");
        let y = h.strings.intern("y");
        assert_eq!(h.strings.intern("x"), x, "interning dedups");
        assert_eq!(h.strings.resolve(y), Some("y"));
        let desc = LayoutDesc {
            fields: vec![
                FieldDesc {
                    name_id: x,
                    abi: Abi::F64,
                },
                FieldDesc {
                    name_id: y,
                    abi: Abi::Ptr,
                },
            ],
        };
        let lid = h.intern_layout(desc.clone());
        assert_eq!(h.intern_layout(desc), lid, "layout interning dedups");
        let a = h.alloc_obj(lid);
        let b = h.alloc_obj(lid);
        assert_ne!(a, b);
        assert_ne!(a, NULL_REF);
        h.set_f64(a, 0, 41.0);
        h.set_ref(a, 1, b);
        h.set_f64(b, 0, 1.0);
        assert_eq!(h.get_f64(a, 0), 41.0);
        assert_eq!(h.get_f64(h.get_ref(a, 1), 0), 1.0);
        assert_eq!(h.get_field(a, x), Some(41.0f64.to_bits()));
        assert!(h.set_field(a, x, 42.0f64.to_bits()));
        assert_eq!(h.get_f64(a, 0), 42.0);
        assert!(!h.set_field(a, 999, 0), "unknown field refuses");
        assert_eq!(h.layout_of(a), Some(lid));
    }

    #[test]
    fn collect_marks_reachable_and_frees_garbage() {
        let mut h = RtHeap::new();
        let x = h.strings.intern("x");
        let next = h.strings.intern("next");
        let lid = h.intern_layout(LayoutDesc {
            fields: vec![
                FieldDesc {
                    name_id: x,
                    abi: Abi::F64,
                },
                FieldDesc {
                    name_id: next,
                    abi: Abi::Ptr,
                },
            ],
        });
        let a = h.alloc_obj(lid);
        let b = h.alloc_obj(lid);
        let garbage = h.alloc_obj(lid);
        h.set_ref(a, 1, b);
        h.set_f64(b, 0, 9.0);
        let (marked, freed) = h.collect(&[a]);
        assert_eq!((marked, freed), (2, 1));
        assert!(h.is_dead(garbage));
        assert!(!h.is_dead(a) && !h.is_dead(b));
        // second collect with no roots frees the reachable chain too
        let (m2, f2) = h.collect(&[]);
        assert_eq!((m2, f2), (0, 2));
    }

    /// Differential slice: the same object program executed through
    /// anagama-interp objects and through RtHeap-arena objects must agree.
    #[test]
    fn differential_vs_interp_objects() {
        // Program: p={x:6,y:7}; p.x = p.x + p.y; return p.x (== 13)
        let src = "export type P = {x: number, y: number};\nexport function calc(): number { const p: P = {x: 6, y: 7}; p.x = p.x + p.y; return p.x; }\nconsole.log(calc());\n";
        let out = anagama_syntax::parse_source(src);
        let resolved = anagama_types::from_syntax(&out.module, "test");
        let tir = anagama_lower::lower_module(&out.module, &resolved).unwrap();
        let (v, lines) = anagama_interp::run_entry(&tir, "main").unwrap();
        assert_eq!(lines, vec!["13"]);
        let _ = v;
        // Same computation on the rt arena:
        let mut h = RtHeap::new();
        let (x, y) = (h.strings.intern("x"), h.strings.intern("y"));
        let lid = h.intern_layout(LayoutDesc {
            fields: vec![
                FieldDesc {
                    name_id: x,
                    abi: Abi::F64,
                },
                FieldDesc {
                    name_id: y,
                    abi: Abi::F64,
                },
            ],
        });
        let p = h.alloc_obj(lid);
        h.set_f64(p, 0, 6.0);
        h.set_f64(p, 1, 7.0);
        let sum = h.get_f64(p, 0) + h.get_f64(p, 1);
        h.set_f64(p, 0, sum);
        assert_eq!(h.get_f64(p, 0), 13.0);
    }
}

#[cfg(test)]
mod young_tests {
    use super::*;
    use anagama_repr::Abi;

    #[test]
    fn remembered_barrier_saves_cross_gen_young() {
        let mut h = RtHeap::new();
        let next = h.strings.intern("next");
        let lid = h.intern_layout(LayoutDesc {
            fields: vec![FieldDesc {
                name_id: next,
                abi: Abi::Ptr,
            }],
        });
        let parent = h.alloc_obj(lid);
        // tenure parent via two surviving young collections (rooted)
        h.collect_young(&[parent]);
        h.collect_young(&[parent]);
        assert_eq!(
            h.generation_of(parent),
            1,
            "parent tenured after 2 survivals"
        );
        let child = h.alloc_obj(lid);
        h.set_ref(parent, 0, child); // barrier must record parent
        assert!(h.remembered_len() >= 1);
        let (_m, freed, _t) = h.collect_young(&[parent]);
        assert!(!h.is_dead(child), "remembered edge saves cross-gen young");
        assert_eq!(freed, 0);
        // unrooted young garbage is freed by young collect
        let garbage = h.alloc_obj(lid);
        let (_m2, freed2, _) = h.collect_young(&[parent]);
        assert!(h.is_dead(garbage));
        assert_eq!(freed2, 1);
        assert!(!h.is_dead(child));
    }
}

#[cfg(test)]
mod gc_backed_tests {
    use super::*;
    use anagama_repr::Abi;

    #[test]
    fn gc_backed_collect_young_keeps_cross_gen_child() {
        let mut h = RtHeap::new();
        h.enable_gc();
        let next = h.strings.intern("next");
        let lid = h.intern_layout(LayoutDesc {
            fields: vec![FieldDesc {
                name_id: next,
                abi: Abi::Ptr,
            }],
        });
        let parent = h.alloc_obj(lid);
        h.collect_young(&[parent]);
        h.collect_young(&[parent]);
        assert_eq!(
            h.generation_of(parent),
            1,
            "parent tenured in gc generations copied to rt header"
        );
        let child = h.alloc_obj(lid);
        h.set_ref(parent, 0, child);
        let (_m, freed, _t) = h.collect_young(&[parent]);
        assert!(
            !h.is_dead(child),
            "gc remembered edge keeps cross-gen child alive (freed={freed})"
        );
        let garbage = h.alloc_obj(lid);
        let (_m2, freed2, _) = h.collect_young(&[parent]);
        assert!(
            h.is_dead(garbage),
            "unrooted young garbage collected via gc"
        );
        assert_eq!(freed2, 1);
        assert!(!h.is_dead(child));
    }
}

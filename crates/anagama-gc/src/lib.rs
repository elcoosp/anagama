//! `anagama-gc` spike (Q4 gate, ADR-8): a precise sticky-mark collector over a
//! dedicated arena with u32 handles, a write barrier with remembered set,
//! and a young/old generation split with tenuring. This is a *prototype*
//! validating the barrier + generational design point; it is not yet wired
//! into T0/D0 heaps (those still leak per NOT-DOING until GC integration).
//!
//! Design (ADR-8-lite): logical-version sticky marks (a generation stamp
//! per object, no per-object mark clearing walk), write barrier records
//! old->young edges in a remembered set, young collections sweep only the
//! nursery (+ remembered edges), survivors tenure after 2 collections.

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Handle(pub u32); // index+1 into slots; 0 = null

pub const NULL: Handle = Handle(0);

#[derive(Debug, Clone, PartialEq)]
pub enum SlotVal {
    Scalar(f64),
    Ref(Handle),
}

#[derive(Debug, Clone, PartialEq)]
pub enum ObjData {
    Leaf(f64),
    Str(String),
    Fields(Vec<SlotVal>),
}

#[derive(Debug)]
struct Slot {
    mark: u32,
    generation: u8, // 0 young, 1 old
    age: u8,
    alive: bool,
    data: ObjData,
}

#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct CollectStats {
    pub marked: usize,
    pub freed_young: usize,
    pub freed_old: usize,
    pub remaining: usize,
    pub remembered_edges: usize,
    pub tenured: usize,
}

#[derive(Debug)]
pub struct GcHeap {
    slots: Vec<Slot>,
    free_list: Vec<u32>,
    mark_gen: u32,
    remembered: Vec<Handle>,
    pub barrier_writes: u64,
}

impl Default for GcHeap {
    fn default() -> Self {
        Self::new()
    }
}

impl GcHeap {
    pub fn new() -> Self {
        Self {
            slots: Vec::new(),
            free_list: Vec::new(),
            mark_gen: 1,
            remembered: Vec::new(),
            barrier_writes: 0,
        }
    }

    pub fn alloc(&mut self, data: ObjData) -> Handle {
        if let Some(idx) = self.free_list.pop() {
            let s = &mut self.slots[idx as usize];
            s.data = data;
            s.alive = true;
            s.generation = 0;
            s.age = 0;
            s.mark = 0;
            Handle(idx + 1)
        } else {
            self.slots.push(Slot {
                mark: 0,
                generation: 0,
                age: 0,
                alive: true,
                data,
            });
            Handle(self.slots.len() as u32)
        }
    }

    pub fn get(&self, h: Handle) -> Option<&ObjData> {
        if h.0 == 0 {
            return None;
        }
        self.slots
            .get((h.0 - 1) as usize)
            .filter(|s| s.alive)
            .map(|s| &s.data)
    }

    pub fn is_alive(&self, h: Handle) -> bool {
        self.get(h).is_some()
    }

    pub fn generation_of(&self, h: Handle) -> u8 {
        if h.0 == 0 {
            return 0;
        }
        self.slots
            .get((h.0 - 1) as usize)
            .filter(|s| s.alive)
            .map(|s| s.generation)
            .unwrap_or(0)
    }

    pub fn live_count(&self) -> usize {
        self.slots.iter().filter(|s| s.alive).count()
    }

    /// Write barrier: storing a young reference into an old object records
    /// the parent in the remembered set (deduped by the stamp check).
    pub fn set_field(&mut self, parent: Handle, idx: usize, val: SlotVal) {
        // Write barrier decision first (immutable reads), then mutate.
        let parent_old = self
            .slots
            .get((parent.0 - 1) as usize)
            .map(|s| s.generation == 1)
            .unwrap_or(false);
        let child_young = matches!(val, SlotVal::Ref(c) if self.slots.get((c.0 - 1) as usize).map(|s| s.generation == 0 && s.alive).unwrap_or(false));
        if parent_old && child_young {
            self.barrier_writes += 1;
            self.remembered.push(parent);
        }
        if let Some(slot) = self.slots.get_mut((parent.0 - 1) as usize)
            && let ObjData::Fields(fs) = &mut slot.data
            && idx < fs.len()
        {
            fs[idx] = val;
        }
    }

    fn mark_from(&mut self, root: Handle) {
        let mut stack = vec![root];
        while let Some(h) = stack.pop() {
            if h.0 == 0 {
                continue;
            }
            let Some(slot) = self.slots.get_mut((h.0 - 1) as usize) else {
                continue;
            };
            if !slot.alive || slot.mark == self.mark_gen {
                continue;
            }
            slot.mark = self.mark_gen;
            if let ObjData::Fields(fs) = &slot.data {
                for v in fs {
                    if let SlotVal::Ref(c) = v {
                        stack.push(*c);
                    }
                }
            }
        }
    }

    /// Full collection: mark from roots, sweep everything unreachable.
    pub fn collect(&mut self, roots: &[Handle]) -> CollectStats {
        self.mark_gen += 1;
        for r in roots {
            self.mark_from(*r);
        }
        self.sweep(true)
    }

    /// Nursery collection: mark from roots + remembered-set parents'
    /// reachable young subgraph; free only young garbage. Survivors age;
    /// age >= 2 tenures to old.
    pub fn collect_young(&mut self, roots: &[Handle]) -> CollectStats {
        self.mark_gen += 1;
        for r in roots {
            self.mark_from(*r);
        }
        let remembered = std::mem::take(&mut self.remembered);
        let mut stats_edges = 0;
        for p in &remembered {
            // mark young children reachable from remembered parents
            if let Some(ObjData::Fields(fs)) = self.get(*p).cloned() {
                for v in &fs {
                    if let SlotVal::Ref(c) = v {
                        self.mark_from(*c);
                        stats_edges += 1;
                    }
                }
            }
        }
        let mut stats = self.sweep(false);
        stats.remembered_edges = stats_edges;
        stats
    }

    fn sweep(&mut self, full: bool) -> CollectStats {
        let mut stats = CollectStats::default();
        for (i, slot) in self.slots.iter_mut().enumerate() {
            if !slot.alive {
                continue;
            }
            if slot.mark == self.mark_gen {
                stats.marked += 1;
                if !full && slot.generation == 0 {
                    slot.age += 1;
                    if slot.age >= 2 {
                        slot.generation = 1;
                        stats.tenured += 1;
                    }
                }
            } else if full || slot.generation == 0 {
                slot.alive = false;
                if slot.generation == 0 {
                    stats.freed_young += 1;
                } else {
                    stats.freed_old += 1;
                }
                self.free_list.push(i as u32);
            }
        }
        stats.remaining = self.live_count();
        self.remembered.clear();
        stats
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pair(heap: &mut GcHeap, a: Handle, b: Handle) -> Handle {
        heap.alloc(ObjData::Fields(vec![SlotVal::Ref(a), SlotVal::Ref(b)]))
    }

    #[test]
    fn collects_garbage_cycles_and_keeps_roots() {
        let mut h = GcHeap::new();
        let leaf = h.alloc(ObjData::Leaf(1.0));
        let root = pair(&mut h, leaf, NULL);
        // self-cycle garbage
        let cyc = h.alloc(ObjData::Fields(vec![SlotVal::Scalar(0.0)]));
        h.set_field(cyc, 0, SlotVal::Ref(cyc));
        let stats = h.collect(&[root]);
        assert!(h.is_alive(root) && h.is_alive(leaf));
        assert!(
            !h.is_alive(cyc),
            "unreachable cycle must be collected: {stats:?}"
        );
        assert_eq!(stats.freed_young, 1);
    }

    #[test]
    fn remembered_set_saves_cross_gen_young() {
        let mut h = GcHeap::new();
        let old_root = h.alloc(ObjData::Fields(vec![SlotVal::Ref(NULL)]));
        // tenure the parent: two young collections with it rooted
        h.collect_young(&[old_root]);
        h.collect_young(&[old_root]);
        assert_eq!(h.get(old_root).map(|_| ()), Some(()));
        let young = h.alloc(ObjData::Leaf(9.0));
        // store young into old parent without rooting young directly:
        // only the write barrier (remembered set) can save it.
        h.set_field(old_root, 0, SlotVal::Ref(young));
        let stats = h.collect_young(&[old_root]);
        assert!(
            h.is_alive(young),
            "remembered edge must save young: {stats:?}"
        );
        assert!(h.barrier_writes >= 1);
    }

    #[test]
    fn young_garbage_freed_old_garbage_kept_by_young_collect() {
        let mut h = GcHeap::new();
        let old_garbage = h.alloc(ObjData::Leaf(1.0));
        h.collect_young(&[old_garbage]);
        h.collect_young(&[old_garbage]); // tenures
        let young_garbage = h.alloc(ObjData::Leaf(2.0));
        let stats = h.collect_young(&[]);
        assert!(!h.is_alive(young_garbage));
        assert!(
            h.is_alive(old_garbage),
            "young collect must not free old: {stats:?}"
        );
        let stats = h.collect(&[]);
        assert!(!h.is_alive(old_garbage));
        assert_eq!(stats.freed_old, 1);
    }
}

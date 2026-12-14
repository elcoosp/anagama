use anagama_gc::{GcHeap, NULL, ObjData, SlotVal};

#[divan::bench]
fn alloc_and_barrier() -> usize {
    let mut h = GcHeap::new();
    let parent = h.alloc(ObjData::Fields(vec![SlotVal::Ref(NULL)]));
    // tenure parent
    h.collect_young(&[parent]);
    h.collect_young(&[parent]);
    let mut acc = 0usize;
    for i in 0..1000 {
        let c = h.alloc(ObjData::Leaf(i as f64));
        h.set_field(parent, 0, SlotVal::Ref(c));
        acc += 1;
    }
    acc + h.live_count()
}

#[divan::bench]
fn leak_baseline() -> usize {
    let mut v: Vec<u64> = Vec::new();
    for i in 0..1000 {
        v.push(i);
    }
    v.len()
}

fn main() {
    divan::main();
}

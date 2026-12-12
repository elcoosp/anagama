use std::collections::HashMap;
use std::sync::Mutex;

pub type ShapeMeta = (Vec<i64>, Vec<i64>);
static REGISTRY: Mutex<Option<HashMap<u32, ShapeMeta>>> = Mutex::new(None);

pub fn set(m: HashMap<u32, (Vec<i64>, Vec<i64>)>) {
    *REGISTRY.lock().unwrap() = Some(m);
}

/// Merge entries into the registry (per-shape insert). Backends that
/// compile many small modules in one process (stencil tests) must not
/// clobber shapes registered by an earlier compile.
pub fn extend(m: HashMap<u32, (Vec<i64>, Vec<i64>)>) {
    let mut guard = REGISTRY.lock().unwrap();
    let reg = guard.get_or_insert_with(HashMap::new);
    reg.extend(m);
}

pub fn get(shape: u32) -> Option<(Vec<i64>, Vec<i64>)> {
    REGISTRY
        .lock()
        .unwrap()
        .as_ref()
        .and_then(|m| m.get(&shape).cloned())
}

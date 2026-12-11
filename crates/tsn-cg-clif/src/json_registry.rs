use std::collections::HashMap;
use std::sync::Mutex;

pub type ShapeMeta = (Vec<i64>, Vec<i64>);
static REGISTRY: Mutex<Option<HashMap<u32, ShapeMeta>>> = Mutex::new(None);

pub fn set(m: HashMap<u32, (Vec<i64>, Vec<i64>)>) {
    *REGISTRY.lock().unwrap() = Some(m);
}

pub fn get(shape: u32) -> Option<(Vec<i64>, Vec<i64>)> {
    REGISTRY
        .lock()
        .unwrap()
        .as_ref()
        .and_then(|m| m.get(&shape).cloned())
}

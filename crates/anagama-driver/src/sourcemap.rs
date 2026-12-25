//! Virtual-source / source-map mapping for D0 stack positions.
//!
//! D0 parses TypeScript directly and records positions against the
//! module path it was given, so normal file runs already print TS
//! source paths in `Error.stack`. A host can still execute a module
//! under a virtual path (a generated or served name) whose real TS
//! source is known to the driver; this table maps such paths back to
//! their TS source paths (optionally shifting line numbers) and can
//! rewrite Node-style `at fn (path:line:column)` frames.

/// One virtual path mapped to its TS source path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VirtualSource {
    pub virtual_path: String,
    pub source_path: String,
    /// Added to a frame's line number (0 for line-preserving sources).
    pub line_offset: i64,
}

/// Virtual-source path map used by dev/driver tooling.
#[derive(Debug, Clone, Default)]
pub struct SourceMap {
    entries: Vec<VirtualSource>,
}

impl SourceMap {
    pub fn new() -> Self {
        Self::default()
    }

    /// Register a virtual path whose line numbers match the TS source.
    pub fn register(&mut self, virtual_path: impl Into<String>, source_path: impl Into<String>) {
        self.register_with_line_offset(virtual_path, source_path, 0);
    }

    /// Register a virtual path with a line shift to its TS source.
    pub fn register_with_line_offset(
        &mut self,
        virtual_path: impl Into<String>,
        source_path: impl Into<String>,
        line_offset: i64,
    ) {
        self.entries.push(VirtualSource {
            virtual_path: virtual_path.into(),
            source_path: source_path.into(),
            line_offset,
        });
    }

    pub fn source_for(&self, path: &str) -> Option<&VirtualSource> {
        self.entries.iter().find(|e| e.virtual_path == path)
    }

    /// Map a virtual path/line/column to its TS source position.
    /// Unknown paths return `None` (callers keep the original frame).
    pub fn map_position(&self, path: &str, line: u32, column: u32) -> Option<(String, u32, u32)> {
        let entry = self.source_for(path)?;
        let mapped = i64::from(line) + entry.line_offset;
        if mapped < 1 {
            return None;
        }
        Some((entry.source_path.clone(), mapped as u32, column))
    }

    /// Rewrite positions in a Node-style stack string. Frames of the
    /// form `at fn (path:line:column)` whose path is registered move
    /// to the mapped TS path; every other line (and any frame without
    /// a position) stays verbatim.
    pub fn rewrite_stack(&self, stack: &str) -> String {
        let mut out = String::with_capacity(stack.len());
        for (i, line) in stack.split('\n').enumerate() {
            if i > 0 {
                out.push('\n');
            }
            match map_frame_line(self, line) {
                Some(mapped) => out.push_str(&mapped),
                None => out.push_str(line),
            }
        }
        out
    }
}

/// Rewrite one `at ... (path:line:column)` frame line.
fn map_frame_line(map: &SourceMap, line: &str) -> Option<String> {
    let trimmed = line.trim_end_matches('\r');
    let open = trimmed.rfind('(')?;
    if !trimmed.ends_with(')') {
        return None;
    }
    let inside = &trimmed[open + 1..trimmed.len() - 1];
    let (path, rest) = inside.rsplit_once(':')?;
    let (path, line_no) = path.rsplit_once(':')?;
    let col: u32 = rest.parse().ok()?;
    let line_no: u32 = line_no.parse().ok()?;
    let (source, line_no, col) = map.map_position(path, line_no, col)?;
    let mut out = String::new();
    out.push_str(&trimmed[..=open]);
    out.push_str(&format!("{source}:{line_no}:{col}"));
    out.push_str(&trimmed[trimmed.len() - 1..]);
    if line.ends_with('\r') {
        out.push('\r');
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn virtual_stack_positions_map_to_ts_source() {
        let mut map = SourceMap::new();
        map.register("/virtual/generated.js", "/src/app.ts");
        map.register_with_line_offset("/virtual/compiled.js", "/src/other.ts", -2);
        let stack = "Error: boom\n    at inner (/virtual/generated.js:12:7)\n    at outer (/virtual/compiled.js:5:3)\n    at run (/real/file.js:1:1)";
        assert_eq!(
            map.rewrite_stack(stack),
            "Error: boom\n    at inner (/src/app.ts:12:7)\n    at outer (/src/other.ts:3:3)\n    at run (/real/file.js:1:1)"
        );
        assert_eq!(
            map.map_position("/virtual/generated.js", 4, 9),
            Some(("/src/app.ts".to_string(), 4, 9))
        );
        assert_eq!(map.map_position("/real/file.js", 1, 1), None);
    }

    #[test]
    fn frames_without_positions_stay_verbatim() {
        let mut map = SourceMap::new();
        map.register("<eval>", "/src/app.ts");
        let stack = "Error: x\n    at inner\n    at <anonymous>";
        assert_eq!(map.rewrite_stack(stack), stack);
        assert_eq!(
            map.source_for("<eval>").map(|e| e.source_path.as_str()),
            Some("/src/app.ts")
        );
    }
}

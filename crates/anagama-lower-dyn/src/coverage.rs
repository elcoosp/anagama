//! D0 coverage and lightweight profiler counters.
//!
//! Instrumentation is opt-in: `DynVm` carries `None` by default, so the
//! ordinary interpreter loop pays one branch per instruction and allocates
//! nothing. `RunStats` holds the executed bytecode entries per function
//! (function/statement/line coverage) plus total steps, function call
//! counts, per-function step counts and per-opcode counts (profile).
//! Source positions come from the syntax source-span table; D0 bytecode
//! has no line table of its own, so lowering records the statement span
//! that starts each bytecode range.

use crate::ByteInst;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, Default)]
pub struct FnCoverage {
    pub calls: u64,
    pub code_len: usize,
    pub executed: BTreeSet<usize>,
}

/// One function as seen by the coverage renderer: its compiled size and
/// the `(bytecode pc, 1-based source line)` starts recorded by lowering.
#[derive(Debug, Clone, Default)]
pub struct FnReport {
    pub name: String,
    pub code_len: usize,
    pub lines: Vec<(u32, u32)>,
}

#[derive(Debug, Clone, Default)]
pub struct D0Coverage {
    pub functions: BTreeMap<String, FnCoverage>,
}

#[derive(Debug, Clone, Default)]
pub struct LineStats {
    pub name: String,
    pub calls: u64,
    pub code_len: usize,
    pub statements_covered: usize,
    pub statements_total: usize,
    pub lines_covered: usize,
    pub lines_total: usize,
    pub uncovered_statements: Vec<usize>,
    pub uncovered_lines: Vec<u32>,
}

#[derive(Debug, Clone, Default)]
pub struct SourceLineStats {
    pub line: u32,
    pub hits: u64,
    pub functions: Vec<String>,
}

#[derive(Debug, Clone, Default)]
pub struct CoverageSummary {
    pub functions: Vec<LineStats>,
    pub source_lines: Vec<SourceLineStats>,
    pub functions_covered: usize,
    pub functions_total: usize,
    pub statements_covered: usize,
    pub statements_total: usize,
    pub lines_covered: usize,
    pub lines_total: usize,
}

impl D0Coverage {
    pub fn record_entry(&mut self, name: &str, code_len: usize) {
        let entry = self.functions.entry(name.to_string()).or_default();
        entry.calls += 1;
        entry.code_len = code_len;
    }

    pub fn record_inst(&mut self, name: &str, pc: usize) {
        if let Some(entry) = self.functions.get_mut(name) {
            entry.executed.insert(pc);
        }
    }

    /// Build the report structures from the compiled function list.
    /// Functions seen only at runtime (eval/new Function) are included
    /// with no source lines.
    pub fn report(&self, defined: &[FnReport]) -> CoverageSummary {
        let empty = FnCoverage::default();
        let mut rows: Vec<(FnReport, &FnCoverage)> = Vec::new();
        for def in defined {
            let entry = self.functions.get(&def.name).unwrap_or(&empty);
            rows.push((def.clone(), entry));
        }
        for (name, entry) in &self.functions {
            if !defined.iter().any(|d| &d.name == name) {
                rows.push((
                    FnReport {
                        name: name.clone(),
                        code_len: entry.code_len,
                        lines: Vec::new(),
                    },
                    entry,
                ));
            }
        }
        let mut summary = CoverageSummary {
            functions_total: rows.len(),
            ..CoverageSummary::default()
        };
        let mut source: BTreeMap<u32, (u64, BTreeSet<String>)> = BTreeMap::new();
        for (def, entry) in rows {
            let covered: Vec<usize> = (0..def.code_len)
                .filter(|pc| entry.executed.contains(pc))
                .collect();
            let ranges = line_ranges(&def.lines, def.code_len);
            let mut covered_lines = 0usize;
            let mut uncovered_lines = Vec::new();
            for (line, spans) in &ranges {
                let mut hits = 0u64;
                for (start, end) in spans {
                    let n = entry.executed.range(*start..*end).count();
                    hits += n as u64;
                }
                let hit = hits > 0;
                if hit {
                    covered_lines += 1;
                } else {
                    uncovered_lines.push(*line);
                }
                let slot = source.entry(*line).or_insert_with(|| (0, BTreeSet::new()));
                slot.0 += hits;
                slot.1.insert(def.name.clone());
            }
            let total_lines = ranges.len();
            let total_statements = def.code_len;
            let covered_statements = covered.len();
            if entry.calls > 0 {
                summary.functions_covered += 1;
            }
            summary.statements_covered += covered_statements;
            summary.statements_total += total_statements;
            summary.lines_covered += covered_lines;
            summary.lines_total += total_lines;
            summary.functions.push(LineStats {
                name: def.name,
                calls: entry.calls,
                code_len: def.code_len,
                statements_covered: covered_statements,
                statements_total: total_statements,
                lines_covered: covered_lines,
                lines_total: total_lines,
                uncovered_statements: (0..def.code_len)
                    .filter(|pc| !entry.executed.contains(pc))
                    .take(16)
                    .collect(),
                uncovered_lines,
            });
        }
        summary.source_lines = source
            .into_iter()
            .map(|(line, (hits, functions))| SourceLineStats {
                line,
                hits,
                functions: functions.into_iter().collect(),
            })
            .collect();
        summary
    }

    /// Render a text report over `defined` without source lines (kept for
    /// callers that only know bytecode sizes).
    pub fn render(&self, defined: &[(String, usize)]) -> String {
        let defs: Vec<FnReport> = defined
            .iter()
            .map(|(name, code_len)| FnReport {
                name: name.clone(),
                code_len: *code_len,
                lines: Vec::new(),
            })
            .collect();
        self.render_with_lines(&defs)
    }

    /// Render the full text report, including line-level coverage when
    /// lowering recorded source positions.
    pub fn render_with_lines(&self, defined: &[FnReport]) -> String {
        let sum = self.report(defined);
        let mut out = String::new();
        out.push_str(
            "# D0 coverage (functions, bytecode statements, source lines from span table)\n",
        );
        out.push_str(&format!(
            "functions: {}/{} ({})\n",
            sum.functions_covered,
            sum.functions_total,
            pct(sum.functions_covered, sum.functions_total)
        ));
        out.push_str(&format!(
            "statements: {}/{} ({})\n",
            sum.statements_covered,
            sum.statements_total,
            pct(sum.statements_covered, sum.statements_total)
        ));
        out.push_str(&format!(
            "lines: {}/{} ({})\n",
            sum.lines_covered,
            sum.lines_total,
            pct(sum.lines_covered, sum.lines_total)
        ));
        for f in &sum.functions {
            let mut line = format!(
                "  fn {}: calls={} statements={}/{} ({})",
                f.name,
                f.calls,
                f.statements_covered,
                f.statements_total,
                pct(f.statements_covered, f.statements_total)
            );
            if f.statements_covered < f.statements_total {
                let missing: Vec<String> = f
                    .uncovered_statements
                    .iter()
                    .map(|pc| pc.to_string())
                    .collect();
                let more = f.statements_total - f.statements_covered > f.uncovered_statements.len();
                line.push_str(&format!(
                    " uncovered=[{}{}]",
                    missing.join(","),
                    if more { ",..." } else { "" }
                ));
            }
            if f.lines_total > 0 {
                line.push_str(&format!(
                    " lines={}/{} ({})",
                    f.lines_covered,
                    f.lines_total,
                    pct(f.lines_covered, f.lines_total)
                ));
                if !f.uncovered_lines.is_empty() {
                    let shown: Vec<String> = f
                        .uncovered_lines
                        .iter()
                        .take(16)
                        .map(|l| l.to_string())
                        .collect();
                    let more = f.uncovered_lines.len() > shown.len();
                    line.push_str(&format!(
                        " uncovered_lines=[{}{}]",
                        shown.join(","),
                        if more { ",..." } else { "" }
                    ));
                }
            }
            out.push_str(&line);
            out.push('\n');
        }
        if !sum.source_lines.is_empty() {
            out.push_str("source lines:\n");
            for l in &sum.source_lines {
                let state = if l.hits > 0 { "hit" } else { "miss" };
                out.push_str(&format!(
                    "  line {}: {state} ({} hits; {})\n",
                    l.line,
                    l.hits,
                    l.functions.join(",")
                ));
            }
        }
        out
    }

    /// Render a self-contained HTML coverage report. The source-view
    /// annotations use the same line positions recorded from the
    /// syntax source-span table as the text/JSON reports. When
    /// `source` is supplied, the instrumented lines are shown in a
    /// source browser; otherwise only the instrumented line table is
    /// rendered.
    pub fn render_html(
        &self,
        defined: &[FnReport],
        source_path: &str,
        source: Option<&str>,
    ) -> String {
        let sum = self.report(defined);
        let mut out = String::new();
        out.push_str("<!doctype html>\n<html lang=\"en\">\n<head>\n");
        out.push_str("<meta charset=\"utf-8\">\n");
        out.push_str("<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n");
        out.push_str(&format!(
            "<title>D0 coverage - {}</title>\n",
            escape_html(source_path)
        ));
        out.push_str(HTML_STYLE);
        out.push_str("</head>\n<body>\n<header>\n<h1>D0 coverage</h1>\n");
        out.push_str(&format!(
            "<p class=\"source-path\">{}</p>\n</header>\n",
            escape_html(source_path)
        ));
        out.push_str("<section class=\"summary\">\n");
        out.push_str(&metric_card(
            "functions",
            sum.functions_covered,
            sum.functions_total,
            &pct(sum.functions_covered, sum.functions_total),
        ));
        out.push_str(&metric_card(
            "statements",
            sum.statements_covered,
            sum.statements_total,
            &pct(sum.statements_covered, sum.statements_total),
        ));
        out.push_str(&metric_card(
            "lines",
            sum.lines_covered,
            sum.lines_total,
            &pct(sum.lines_covered, sum.lines_total),
        ));
        out.push_str("</section>\n");
        out.push_str("<section>\n<h2>Functions</h2>\n");
        out.push_str(
            "<table class=\"functions\">\n<thead><tr><th>Function</th><th>Calls</th><th>Statements</th><th>Lines</th><th>Uncovered lines</th></tr></thead>\n<tbody>\n",
        );
        for f in &sum.functions {
            let class = if f.calls > 0 { "hit" } else { "miss" };
            let uncovered = f
                .uncovered_lines
                .iter()
                .map(|l| format!("<a href=\"#L{l}\">{l}</a>"))
                .collect::<Vec<_>>()
                .join(", ");
            out.push_str(&format!(
                "<tr class=\"{class}\"><td><code>{}</code></td><td>{}</td><td>{} / {} ({})</td><td>{} / {} ({})</td><td>{}</td></tr>\n",
                escape_html(&f.name),
                f.calls,
                f.statements_covered,
                f.statements_total,
                pct(f.statements_covered, f.statements_total),
                f.lines_covered,
                f.lines_total,
                pct(f.lines_covered, f.lines_total),
                uncovered
            ));
        }
        out.push_str("</tbody>\n</table>\n</section>\n");
        let line_stats: BTreeMap<u32, &SourceLineStats> =
            sum.source_lines.iter().map(|l| (l.line, l)).collect();
        out.push_str("<section>\n<h2>Source</h2>\n");
        match source {
            Some(text) => {
                out.push_str(
                    "<table class=\"source-view\">\n<thead><tr><th>Line</th><th>Hits</th><th>Functions</th><th>Code</th></tr></thead>\n<tbody>\n",
                );
                for (i, line) in text.split('\n').enumerate() {
                    let n = (i + 1) as u32;
                    let clean = line.strip_suffix('\r').unwrap_or(line);
                    match line_stats.get(&n) {
                        Some(stats) => {
                            let class = if stats.hits > 0 { "hit" } else { "miss" };
                            out.push_str(&format!(
                                "<tr id=\"L{n}\" class=\"line {class}\"><td class=\"ln\">{n}</td><td class=\"hits\">{}</td><td class=\"fns\">{}</td><td class=\"code\"><code>{}</code></td></tr>\n",
                                stats.hits,
                                escape_html(&stats.functions.join(", ")),
                                escape_html(clean)
                            ));
                        }
                        None => out.push_str(&format!(
                            "<tr id=\"L{n}\" class=\"line neutral\"><td class=\"ln\">{n}</td><td class=\"hits\"></td><td class=\"fns\"></td><td class=\"code\"><code>{}</code></td></tr>\n",
                            escape_html(clean)
                        )),
                    }
                }
                out.push_str("</tbody>\n</table>\n");
            }
            None => {
                out.push_str(
                    "<table class=\"source-lines\">\n<thead><tr><th>Line</th><th>Coverage</th><th>Hits</th><th>Functions</th></tr></thead>\n<tbody>\n",
                );
                for l in &sum.source_lines {
                    let (class, state) = if l.hits > 0 {
                        ("hit", "covered")
                    } else {
                        ("miss", "uncovered")
                    };
                    out.push_str(&format!(
                        "<tr id=\"L{}\" class=\"line {class}\"><td class=\"ln\">{}</td><td>{state}</td><td class=\"hits\">{}</td><td class=\"fns\">{}</td></tr>\n",
                        l.line,
                        l.line,
                        l.hits,
                        escape_html(&l.functions.join(", "))
                    ));
                }
                out.push_str("</tbody>\n</table>\n");
            }
        }
        out.push_str("</section>\n</body>\n</html>\n");
        out
    }

    /// Render a machine-readable JSON coverage report.
    pub fn render_json(&self, defined: &[FnReport]) -> String {
        let sum = self.report(defined);
        let mut out = String::new();
        out.push_str("{\n");
        out.push_str("  \"coverage\": {\n");
        out.push_str(&format!(
            "    \"functions\": {{\"covered\": {}, \"total\": {}, \"percent\": {}}},\n",
            sum.functions_covered,
            sum.functions_total,
            pct_num(sum.functions_covered, sum.functions_total)
        ));
        out.push_str(&format!(
            "    \"statements\": {{\"covered\": {}, \"total\": {}, \"percent\": {}}},\n",
            sum.statements_covered,
            sum.statements_total,
            pct_num(sum.statements_covered, sum.statements_total)
        ));
        out.push_str(&format!(
            "    \"lines\": {{\"covered\": {}, \"total\": {}, \"percent\": {}}}\n",
            sum.lines_covered,
            sum.lines_total,
            pct_num(sum.lines_covered, sum.lines_total)
        ));
        out.push_str("  },\n");
        out.push_str("  \"functions\": [\n");
        for (i, f) in sum.functions.iter().enumerate() {
            out.push_str(&format!(
                "    {{\"name\": {}, \"calls\": {}, \"statements\": {{\"covered\": {}, \"total\": {}, \"percent\": {}}}, \"lines\": {{\"covered\": {}, \"total\": {}, \"percent\": {}}}, \"uncovered_statements\": [{}], \"uncovered_lines\": [{}]}}",
                json_str(&f.name),
                f.calls,
                f.statements_covered,
                f.statements_total,
                pct_num(f.statements_covered, f.statements_total),
                f.lines_covered,
                f.lines_total,
                pct_num(f.lines_covered, f.lines_total),
                f.uncovered_statements
                    .iter()
                    .map(|pc| pc.to_string())
                    .collect::<Vec<_>>()
                    .join(", "),
                f.uncovered_lines
                    .iter()
                    .map(|l| l.to_string())
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
            out.push_str(if i + 1 == sum.functions.len() {
                "\n"
            } else {
                ",\n"
            });
        }
        out.push_str("  ],\n");
        out.push_str("  \"source_lines\": [\n");
        for (i, l) in sum.source_lines.iter().enumerate() {
            let fns: Vec<String> = l.functions.iter().map(|n| json_str(n)).collect();
            out.push_str(&format!(
                "    {{\"line\": {}, \"covered\": {}, \"hits\": {}, \"functions\": [{}]}}",
                l.line,
                l.hits > 0,
                l.hits,
                fns.join(", ")
            ));
            out.push_str(if i + 1 == sum.source_lines.len() {
                "\n"
            } else {
                ",\n"
            });
        }
        out.push_str("  ]\n");
        out.push_str("}\n");
        out
    }
}

/// Map source line -> bytecode ranges. `lines` holds `(pc, line)` starts
/// in emission order; duplicates at one pc keep the last recorded line.
fn line_ranges(lines: &[(u32, u32)], code_len: usize) -> BTreeMap<u32, Vec<(usize, usize)>> {
    let mut starts: BTreeMap<u32, u32> = BTreeMap::new();
    for (pc, line) in lines {
        if (*pc as usize) < code_len {
            starts.insert(*pc, *line);
        }
    }
    let entries: Vec<(usize, u32)> = starts
        .into_iter()
        .map(|(pc, line)| (pc as usize, line))
        .collect();
    let mut out: BTreeMap<u32, Vec<(usize, usize)>> = BTreeMap::new();
    for (i, (start, line)) in entries.iter().enumerate() {
        let end = entries
            .get(i + 1)
            .map(|(next, _)| *next)
            .unwrap_or(code_len);
        if *start < end {
            out.entry(*line).or_default().push((*start, end));
        }
    }
    out
}

fn json_str(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn escape_html(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
    out
}

fn metric_card(name: &str, covered: usize, total: usize, percent: &str) -> String {
    format!(
        "<div class=\"metric\" data-metric=\"{name}\"><span class=\"label\">{name}</span><span class=\"count\">{covered} / {total}</span><span class=\"pct\">{percent}</span></div>\n"
    )
}

const HTML_STYLE: &str = "<style>\n\
:root { color-scheme: light dark; --hit: #d8f5dc; --miss: #ffd8d8; --hit-border: #2e7d32; --miss-border: #c62828; }\n\
body { font: 14px/1.5 ui-monospace, SFMono-Regular, Menlo, Consolas, monospace; margin: 0 auto; max-width: 1200px; padding: 24px; }\n\
h1 { font-size: 20px; margin: 0 0 4px; }\n\
h2 { font-size: 16px; margin: 24px 0 8px; }\n\
.source-path { margin: 0; opacity: 0.75; word-break: break-all; }\n\
.summary { display: flex; gap: 12px; flex-wrap: wrap; margin: 20px 0; }\n\
.metric { border: 1px solid currentColor; border-radius: 6px; padding: 8px 14px; display: flex; gap: 10px; align-items: baseline; }\n\
.metric .label { text-transform: uppercase; font-size: 11px; letter-spacing: 0.06em; opacity: 0.75; }\n\
.metric .pct { font-weight: 700; }\n\
table { border-collapse: collapse; width: 100%; }\n\
th, td { border: 1px solid rgba(128, 128, 128, 0.35); padding: 3px 8px; text-align: left; vertical-align: top; }\n\
th { font-size: 11px; text-transform: uppercase; letter-spacing: 0.05em; }\n\
tr.hit { background: var(--hit); color: #102a12; }\n\
tr.miss { background: var(--miss); color: #3a1111; }\n\
tr.neutral { color: inherit; }\n\
.source-view td.ln, .source-lines td.ln { text-align: right; width: 4em; }\n\
.source-view td.hits { text-align: right; width: 4em; }\n\
.source-view td.fns { max-width: 18em; overflow-wrap: anywhere; }\n\
.source-view td.code { white-space: pre-wrap; word-break: break-word; }\n\
.source-view code { font: inherit; }\n\
</style>\n";

#[derive(Debug, Clone, Default)]
pub struct D0Profile {
    pub steps: u64,
    pub function_calls: BTreeMap<String, u64>,
    pub function_steps: BTreeMap<String, u64>,
    pub op_counts: BTreeMap<&'static str, u64>,
}

impl D0Profile {
    pub fn record_entry(&mut self, name: &str) {
        *self.function_calls.entry(name.to_string()).or_default() += 1;
    }

    pub fn record_step(&mut self, inst: &ByteInst) {
        self.record_step_named("", inst);
    }

    pub fn record_step_named(&mut self, name: &str, inst: &ByteInst) {
        self.steps += 1;
        *self.op_counts.entry(op_name(inst)).or_default() += 1;
        if !name.is_empty() {
            *self.function_steps.entry(name.to_string()).or_default() += 1;
        }
    }

    pub fn render(&self) -> String {
        let calls: u64 = self.function_calls.values().sum();
        let mut out = format!("D0 profile: steps={} function_calls={calls}\n", self.steps);
        let mut ops: Vec<(&str, u64)> = self.op_counts.iter().map(|(k, v)| (*k, *v)).collect();
        ops.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(b.0)));
        let shown = ops
            .iter()
            .take(16)
            .map(|(k, v)| format!("{k}={v}"))
            .collect::<Vec<_>>()
            .join(" ");
        let rest = if ops.len() > 16 {
            format!(" (+{} more ops)", ops.len() - 16)
        } else {
            String::new()
        };
        out.push_str(&format!("ops: {shown}{rest}\n"));
        let mut fns: Vec<(&str, u64)> = self
            .function_calls
            .iter()
            .map(|(k, v)| (k.as_str(), *v))
            .collect();
        fns.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(b.0)));
        let shown_fns = fns
            .iter()
            .take(16)
            .map(|(k, v)| format!("{k}={v}"))
            .collect::<Vec<_>>()
            .join(" ");
        let rest_fns = if fns.len() > 16 {
            format!(" (+{} more fns)", fns.len() - 16)
        } else {
            String::new()
        };
        out.push_str(&format!("functions: {shown_fns}{rest_fns}\n"));
        out.push_str(&format!(
            "op summary: distinct={} total={}\n",
            ops.len(),
            self.steps
        ));
        let hot_ops = ops
            .iter()
            .take(8)
            .map(|(k, v)| format!("{k}={v} ({})", pct_u64(*v, self.steps)))
            .collect::<Vec<_>>()
            .join(" ");
        out.push_str(&format!("hot ops: {hot_ops}\n"));
        if !self.function_steps.is_empty() {
            let mut hot: Vec<(&str, u64, u64)> = self
                .function_steps
                .iter()
                .map(|(k, steps)| {
                    (
                        k.as_str(),
                        *steps,
                        self.function_calls.get(k).copied().unwrap_or(0),
                    )
                })
                .collect();
            hot.sort_by(|a, b| {
                b.1.cmp(&a.1)
                    .then_with(|| b.2.cmp(&a.2))
                    .then_with(|| a.0.cmp(b.0))
            });
            let rendered = hot
                .iter()
                .take(8)
                .map(|(name, steps, calls)| {
                    format!(
                        "{name} steps={steps} calls={calls} ({})",
                        pct_u64(*steps, self.steps)
                    )
                })
                .collect::<Vec<_>>()
                .join("; ");
            out.push_str(&format!("hot functions: {rendered}\n"));
        }
        out
    }
}

#[derive(Debug, Clone, Default)]
pub struct RunStats {
    pub coverage: Option<D0Coverage>,
    pub profile: Option<D0Profile>,
}

impl RunStats {
    pub fn record_entry(&mut self, name: &str, code_len: usize) {
        if let Some(cov) = &mut self.coverage {
            cov.record_entry(name, code_len);
        }
        if let Some(prof) = &mut self.profile {
            prof.record_entry(name);
        }
    }

    pub fn record_step(&mut self, name: &str, pc: usize, inst: &ByteInst) {
        if let Some(cov) = &mut self.coverage {
            cov.record_inst(name, pc);
        }
        if let Some(prof) = &mut self.profile {
            prof.record_step_named(name, inst);
        }
    }
}

fn pct(hit: usize, total: usize) -> String {
    format!("{:.1}%", pct_value(hit, total))
}

fn pct_num(hit: usize, total: usize) -> String {
    format!("{:.1}", pct_value(hit, total))
}

fn pct_u64(hit: u64, total: u64) -> String {
    if total == 0 {
        "100.0%".to_string()
    } else {
        format!("{:.1}%", (hit as f64) * 100.0 / (total as f64))
    }
}

fn pct_value(hit: usize, total: usize) -> f64 {
    if total == 0 {
        100.0
    } else {
        (hit as f64) * 100.0 / (total as f64)
    }
}

pub fn op_name(inst: &ByteInst) -> &'static str {
    match inst {
        ByteInst::SetLoc(_) => "SetLoc",
        ByteInst::ConstNum(_) => "ConstNum",
        ByteInst::ConstBigInt(_) => "ConstBigInt",
        ByteInst::ConstBool(_) => "ConstBool",
        ByteInst::ConstStr(_) => "ConstStr",
        ByteInst::ConstVoid => "ConstVoid",
        ByteInst::ConstHole => "ConstHole",
        ByteInst::ConstNull => "ConstNull",
        ByteInst::ConstTdz => "ConstTdz",
        ByteInst::LoadLocal(_) => "LoadLocal",
        ByteInst::StoreLocal(_) => "StoreLocal",
        ByteInst::StoreLocalDecl(_) => "StoreLocalDecl",
        ByteInst::Dup => "Dup",
        ByteInst::Dup2 => "Dup2",
        ByteInst::Pop => "Pop",
        ByteInst::BinOp(_) => "BinOp",
        ByteInst::Neg => "Neg",
        ByteInst::Not => "Not",
        ByteInst::BitNot => "BitNot",
        ByteInst::AddDelta(_) => "AddDelta",
        ByteInst::Jump(_) => "Jump",
        ByteInst::JumpIfFalse(_) => "JumpIfFalse",
        ByteInst::JumpIfNullish(_) => "JumpIfNullish",
        ByteInst::JumpIfUndefined(_) => "JumpIfUndefined",
        ByteInst::JumpFinally { .. } => "JumpFinally",
        ByteInst::Call { .. } => "Call",
        ByteInst::CallSpread { .. } => "CallSpread",
        ByteInst::MakeClosureMemo { .. } => "MakeClosureMemo",
        ByteInst::MakeClosure { .. } => "MakeClosure",
        ByteInst::CallValue { .. } => "CallValue",
        ByteInst::CallValueSpread { .. } => "CallValueSpread",
        ByteInst::NewCallValue { .. } => "NewCallValue",
        ByteInst::CallValueThis { .. } => "CallValueThis",
        ByteInst::CallValueThisSpread { .. } => "CallValueThisSpread",
        ByteInst::PrintSpread { .. } => "PrintSpread",
        ByteInst::TdzThrow => "TdzThrow",
        ByteInst::Intrinsic(_) => "Intrinsic",
        ByteInst::IntrinsicSpread { .. } => "IntrinsicSpread",
        ByteInst::NumPred(_) => "NumPred",
        ByteInst::ArrayIsArray => "ArrayIsArray",
        ByteInst::ParseNum { .. } => "ParseNum",
        ByteInst::HostIo(_) => "HostIo",
        ByteInst::HostIoSpread { .. } => "HostIoSpread",
        ByteInst::ArrCall { .. } => "ArrCall",
        ByteInst::ArrCallSpread { .. } => "ArrCallSpread",
        ByteInst::StrCall { .. } => "StrCall",
        ByteInst::StrCallSpread { .. } => "StrCallSpread",
        ByteInst::Print { .. } => "Print",
        ByteInst::ToString => "ToString",
        ByteInst::ToStringHint => "ToStringHint",
        ByteInst::ToNumber => "ToNumber",
        ByteInst::IntToStr => "IntToStr",
        ByteInst::Typeof => "Typeof",
        ByteInst::Return => "Return",
        ByteInst::Throw => "Throw",
        ByteInst::Await => "Await",
        ByteInst::Yield => "Yield",
        ByteInst::YieldDelegate => "YieldDelegate",
        ByteInst::ArrayNew { .. } => "ArrayNew",
        ByteInst::ArrayGet => "ArrayGet",
        ByteInst::ArraySet => "ArraySet",
        ByteInst::ArraySetDup => "ArraySetDup",
        ByteInst::ArraySetKeep => "ArraySetKeep",
        ByteInst::ArrayLen => "ArrayLen",
        ByteInst::ObjectNew { .. } => "ObjectNew",
        ByteInst::ObjectKeys { .. } => "ObjectKeys",
        ByteInst::ObjectIs => "ObjectIs",
        ByteInst::FieldGet { .. } => "FieldGet",
        ByteInst::WithObject => "WithObject",
        ByteInst::WithHas(_) => "WithHas",
        ByteInst::FieldSet { .. } => "FieldSet",
        ByteInst::FieldSetDup { .. } => "FieldSetDup",
        ByteInst::FieldSetKeep { .. } => "FieldSetKeep",
        ByteInst::DeleteField { .. } => "DeleteField",
        ByteInst::DeleteIndex => "DeleteIndex",
        ByteInst::GlobalGet { .. } => "GlobalGet",
        ByteInst::GlobalSet { .. } => "GlobalSet",
        ByteInst::GlobalTypeof { .. } => "GlobalTypeof",
        ByteInst::LoadGlobal { .. } => "LoadGlobal",
        ByteInst::StoreGlobal { .. } => "StoreGlobal",
        ByteInst::LoadGlobalCapture { .. } => "LoadGlobalCapture",
        ByteInst::LoadCell { .. } => "LoadCell",
        ByteInst::BindCapture { .. } => "BindCapture",
        ByteInst::ReboxLocal { .. } => "ReboxLocal",
        ByteInst::ReboxLocalKeep { .. } => "ReboxLocalKeep",
        ByteInst::LoadExports => "LoadExports",
        ByteInst::StoreExports => "StoreExports",
        ByteInst::StoreExportsAlias => "StoreExportsAlias",
        ByteInst::LoadModuleExports => "LoadModuleExports",
        ByteInst::LoadNewTarget => "LoadNewTarget",
        ByteInst::Require => "Require",
        ByteInst::ImportMeta => "ImportMeta",
        ByteInst::ImportNamespace => "ImportNamespace",
        ByteInst::DynamicImport => "DynamicImport",
        ByteInst::ExportFrom => "ExportFrom",
        ByteInst::ExportStar => "ExportStar",
        ByteInst::ExportNs => "ExportNs",
        ByteInst::Eval => "Eval",
        ByteInst::EvalWith { .. } => "EvalWith",
        ByteInst::FunctionCtor { .. } => "FunctionCtor",
        ByteInst::JsonParse { .. } => "JsonParse",
        ByteInst::JsonParseShape { .. } => "JsonParseShape",
        ByteInst::JsonStringify { .. } => "JsonStringify",
        ByteInst::MakeRegExp { .. } => "MakeRegExp",
        ByteInst::MemberLength => "MemberLength",
        ByteInst::CollLen => "CollLen",
        ByteInst::ForInKey => "ForInKey",
        ByteInst::ForInKeys => "ForInKeys",
        ByteInst::BuiltinMethod { .. } => "BuiltinMethod",
        ByteInst::BuiltinObject => "BuiltinObject",
        ByteInst::LoadBuiltin { .. } => "LoadBuiltin",
        ByteInst::SetupTry { .. } => "SetupTry",
        ByteInst::EndTry => "EndTry",
        ByteInst::EnterFinally => "EnterFinally",
        ByteInst::EndFinally { .. } => "EndFinally",
        ByteInst::SetupFinally { .. } => "SetupFinally",
        ByteInst::TemplateObject { .. } => "TemplateObject",
        ByteInst::Swap => "Swap",
        ByteInst::LoadModuleObject => "LoadModuleObject",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coverage_reports_functions_and_uncovered_offsets() {
        let mut cov = D0Coverage::default();
        cov.record_entry("f", 3);
        cov.record_inst("f", 0);
        cov.record_inst("f", 2);
        let defined = vec![("f".to_string(), 3), ("g".to_string(), 4)];
        let report = cov.render(&defined);
        assert!(report.contains("functions: 1/2 (50.0%)"));
        assert!(report.contains("statements: 2/7 (28.6%)"));
        assert!(report.contains("fn f: calls=1 statements=2/3 (66.7%) uncovered=[1]"));
        assert!(report.contains("fn g: calls=0 statements=0/4 (0.0%) uncovered=[0,1,2,3]"));
    }

    #[test]
    fn coverage_reports_line_level_hits_and_misses() {
        let mut cov = D0Coverage::default();
        cov.record_entry("f", 6);
        for pc in [0, 1, 3, 4] {
            cov.record_inst("f", pc);
        }
        let defined = vec![FnReport {
            name: "f".into(),
            code_len: 6,
            lines: vec![(0, 1), (1, 2), (3, 3), (5, 4)],
        }];
        let report = cov.render_with_lines(&defined);
        assert!(report.contains("lines: 3/4 (75.0%)"), "{report}");
        assert!(report.contains("lines=3/4 (75.0%)"), "{report}");
        assert!(report.contains("uncovered_lines=[4]"), "{report}");
        assert!(report.contains("line 1: hit"), "{report}");
        assert!(report.contains("line 4: miss"), "{report}");
        let json = cov.render_json(&defined);
        assert!(
            json.contains("\"lines\": {\"covered\": 3, \"total\": 4, \"percent\": 75.0}"),
            "{json}"
        );
        assert!(json.contains("\"uncovered_lines\": [4]"), "{json}");
        assert!(json.contains("\"line\": 4, \"covered\": false"), "{json}");
    }

    #[test]
    fn coverage_html_report_marks_source_lines_and_escapes_source() {
        let mut cov = D0Coverage::default();
        cov.record_entry("f", 6);
        for pc in [0, 1, 3, 4] {
            cov.record_inst("f", pc);
        }
        let defined = vec![FnReport {
            name: "f".into(),
            code_len: 6,
            lines: vec![(0, 1), (1, 2), (3, 3), (5, 4)],
        }];
        let source = "let a = 1;\nif (a < 2 && a > 0) {\n  a += 1;\n}\n";
        let html = cov.render_html(&defined, "/tmp/app&<x>.ts", Some(source));
        assert!(html.starts_with("<!doctype html>"), "{html}");
        assert!(
            html.contains("<title>D0 coverage - /tmp/app&amp;&lt;x&gt;.ts</title>"),
            "{html}"
        );
        assert!(html.contains("data-metric=\"lines\""), "{html}");
        assert!(html.contains("3 / 4"), "{html}");
        assert!(html.contains("<tr id=\"L2\" class=\"line hit\">"), "{html}");
        assert!(
            html.contains("<tr id=\"L4\" class=\"line miss\">"),
            "{html}"
        );
        assert!(html.contains("&lt; 2 &amp;&amp;"), "{html}");
        assert!(
            html.contains("<tr id=\"L5\" class=\"line neutral\">"),
            "{html}"
        );
        let html = cov.render_html(&defined, "app.ts", None);
        assert!(html.contains("class=\"source-lines\""), "{html}");
        assert!(html.contains("<td>uncovered</td>"), "{html}");
    }

    #[test]
    fn profile_counts_steps_and_ops() {
        let mut prof = D0Profile::default();
        prof.record_entry("f");
        prof.record_entry("f");
        prof.record_step(&ByteInst::ConstNum(1.0));
        prof.record_step(&ByteInst::Call { func: 0, argc: 0 });
        let report = prof.render();
        assert!(report.starts_with("D0 profile: steps=2 function_calls=2\n"));
        assert!(report.contains("ConstNum=1"));
        assert!(report.contains("Call=1"));
        assert!(report.contains("functions: f=2"));
    }

    #[test]
    fn profile_reports_hot_functions_and_op_summary() {
        let mut prof = D0Profile::default();
        prof.record_entry("f");
        prof.record_entry("g");
        prof.record_step_named("f", &ByteInst::ConstNum(1.0));
        prof.record_step_named("f", &ByteInst::ConstNum(2.0));
        prof.record_step_named("g", &ByteInst::Call { func: 0, argc: 0 });
        let report = prof.render();
        assert!(
            report.contains("op summary: distinct=2 total=3"),
            "{report}"
        );
        assert!(
            report.contains("hot ops: ConstNum=2 (66.7%) Call=1 (33.3%)"),
            "{report}"
        );
        assert!(
            report.contains("hot functions: f steps=2 calls=1 (66.7%); g steps=1 calls=1 (33.3%)"),
            "{report}"
        );
    }
}

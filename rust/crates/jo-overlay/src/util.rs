//! Small Python-compatibility helpers shared by the UI-free core.

use std::path::Path;

use jo_core::config::Config;
use serde_json::Value;

/// `max(0, int(value or 0))`, with Python's `int()` semantics for the
/// shapes JSON can hold. Anything Python's `int()` would reject becomes 0.
pub fn count_value(value: Option<&Value>) -> u64 {
    let n = match value {
        None | Some(Value::Null) => 0,
        Some(Value::Bool(b)) => i64::from(*b),
        Some(Value::Number(n)) => {
            n.as_i64().or_else(|| n.as_f64().filter(|f| f.is_finite()).map(|f| f.trunc() as i64)).unwrap_or(0)
        }
        Some(Value::String(s)) => {
            let t = s.trim();
            let digits = t.trim_start_matches(['+', '-']);
            let well_formed = !digits.is_empty()
                && !digits.starts_with('_')
                && !digits.ends_with('_')
                && !digits.contains("__")
                && digits.chars().all(|c| c.is_ascii_digit() || c == '_');
            if well_formed { t.replace('_', "").parse().unwrap_or(0) } else { 0 }
        }
        Some(_) => 0,
    };
    n.max(0) as u64
}

/// Python `str(value)` for display (f-string interpolation).
pub fn py_str(value: &Value) -> String {
    match value {
        Value::Null => "None".into(),
        Value::Bool(true) => "True".into(),
        Value::Bool(false) => "False".into(),
        Value::String(s) => s.clone(),
        Value::Number(n) => {
            if n.is_f64() {
                let f = n.as_f64().unwrap_or(0.0);
                if f.fract() == 0.0 && f.abs() < 1e16 { format!("{f:.1}") } else { format!("{f}") }
            } else {
                n.to_string()
            }
        }
        other => other.to_string(),
    }
}

/// Python truthiness of a JSON value.
pub fn truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64() != Some(0.0),
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Array(a)) => !a.is_empty(),
        Some(Value::Object(o)) => !o.is_empty(),
    }
}

/// `cfg.get(key, default)` as an integer (normalised configs hold ints).
pub fn cfg_int(cfg: &Config, key: &str, default: i64) -> i64 {
    match cfg.get(key) {
        Some(Value::Number(n)) => n.as_i64().or_else(|| n.as_f64().map(|f| f as i64)).unwrap_or(default),
        Some(Value::Bool(b)) => i64::from(*b),
        _ => default,
    }
}

/// A saved coordinate as an integer (0 for anything unusable).
pub fn cfg_int_value(value: &Value) -> i32 {
    let n = match value {
        Value::Number(n) => n.as_i64().or_else(|| n.as_f64().filter(|f| f.is_finite()).map(|f| f as i64)).unwrap_or(0),
        Value::Bool(b) => i64::from(*b),
        _ => 0,
    };
    n.clamp(i64::from(i32::MIN / 2), i64::from(i32::MAX / 2)) as i32
}

/// `cfg.get(key, default)` as a float.
pub fn cfg_float(cfg: &Config, key: &str, default: f64) -> f64 {
    match cfg.get(key) {
        Some(Value::Number(n)) => n.as_f64().unwrap_or(default),
        _ => default,
    }
}

/// The overlay's transparency range: below 0.3 the window is all but
/// invisible while still swallowing clicks.
pub const ALPHA_RANGE: std::ops::RangeInclusive<f64> = 0.3..=1.0;
/// The Width slider's range, and the widths the overlay will ever use.
pub const WIDTH_SLIDER: std::ops::RangeInclusive<i64> = 200..=420;
pub const WIDTH_LIMITS: std::ops::RangeInclusive<i64> = 120..=4000;

/// The configured window alpha, clamped to [`ALPHA_RANGE`] (a hand-edited
/// or typed 0 must never make an invisible, click-swallowing window).
pub fn overlay_alpha(cfg: &Config) -> f32 {
    let a = cfg_float(cfg, "alpha", 0.93);
    let a = if a.is_finite() { a } else { 0.93 };
    a.clamp(*ALPHA_RANGE.start(), *ALPHA_RANGE.end()) as f32
}

/// The configured overlay width in points, clamped to [`WIDTH_LIMITS`].
pub fn overlay_width(cfg: &Config) -> i64 {
    cfg_int(cfg, "overlayWidth", 260).clamp(*WIDTH_LIMITS.start(), *WIDTH_LIMITS.end())
}

/// `text` cut with an ellipsis so `measure` of it fits in `avail`.
pub fn elide(text: &str, avail: f32, measure: impl Fn(&str) -> f32) -> String {
    if measure(text) <= avail {
        return text.to_owned();
    }
    let mut chars: Vec<char> = text.chars().collect();
    while !chars.is_empty() {
        chars.pop();
        let cut: String = chars.iter().collect::<String>().trim_end().to_owned() + "…";
        if measure(&cut) <= avail {
            return cut;
        }
    }
    String::new()
}

/// The strings in a list-valued setting (non-strings are ignored).
pub fn cfg_strings(cfg: &Config, key: &str) -> Vec<String> {
    match cfg.get(key) {
        Some(Value::Array(items)) => items.iter().filter_map(Value::as_str).map(str::to_owned).collect(),
        _ => Vec::new(),
    }
}

/// Configured alert queue names (Python `_alert_queues`), de-duplicated in order.
pub fn alert_queues(cfg: &Config) -> Vec<String> {
    let mut names = cfg_strings(cfg, "alertQueues");
    if !truthy(cfg.get("alertQueues")) {
        names = match cfg.get("alertQueue").and_then(Value::as_str) {
            Some(single) if !single.is_empty() => vec![single.to_owned()],
            _ => Vec::new(),
        };
    }
    let mut out: Vec<String> = Vec::new();
    for name in names {
        if !name.is_empty() && !out.contains(&name) {
            out.push(name);
        }
    }
    out
}

/// A JSON scalar id (`"12"` or `12`) as text.
pub fn id_text(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        Some(other @ Value::Bool(_)) => py_str(other),
        _ => String::new(),
    }
}

/// First `n` characters (Python `s[:n]`).
pub fn take_chars(text: &str, n: usize) -> String {
    text.chars().take(n).collect()
}

/// Python `round(x)` on a float: half to even.
pub fn py_round(x: f64) -> i64 {
    x.round_ties_even() as i64
}

/// `os.path.basename` on Windows: the part after the last `\` or `/`.
pub fn basename(path: &str) -> &str {
    path.rsplit(['\\', '/']).next().unwrap_or("")
}

/// Unicode format characters (category Cf): bidi embeddings, overrides and
/// isolates, zero-width spaces and joiners, the BOM, invisible operators,
/// interlinear annotation marks and tag characters. Text from Jira is drawn
/// verbatim, so these could reorder or hide what a ticket appears to say.
fn is_format_char(c: char) -> bool {
    matches!(
        c as u32,
        0x00AD
            | 0x0600..=0x0605
            | 0x061C
            | 0x06DD
            | 0x070F
            | 0x0890..=0x0891
            | 0x08E2
            | 0x180E
            | 0x200B..=0x200F
            | 0x202A..=0x202E
            | 0x2060..=0x2064
            | 0x2066..=0x206F
            | 0xFEFF
            | 0xFFF9..=0xFFFB
            | 0x110BD
            | 0x110CD
            | 0x13430..=0x1343F
            | 0x1BCA0..=0x1BCA3
            | 0x1D173..=0x1D17A
            | 0xE0001
            | 0xE0020..=0xE007F
    )
}

/// A line or paragraph break of any kind.
fn is_break(c: char) -> bool {
    matches!(c, '\n' | '\r' | '\u{0B}' | '\u{0C}' | '\u{85}' | '\u{2028}' | '\u{2029}')
}

/// Single-line Jira text (a summary, a name, a status) made safe to draw:
/// control and format characters removed, line breaks and tabs turned into
/// spaces, runs of whitespace collapsed, the ends trimmed.
pub fn display_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut space = false;
    for c in text.chars() {
        let c = if is_break(c) || c == '\t' { ' ' } else { c };
        if c.is_whitespace() {
            space = !out.is_empty();
            continue;
        }
        if c.is_control() || is_format_char(c) {
            continue;
        }
        if space {
            out.push(' ');
            space = false;
        }
        out.push(c);
    }
    out
}

/// Multi-line Jira text (description and comment bodies): every kind of
/// line break becomes `\n`, tabs become spaces, other control and format
/// characters are removed. Indentation is kept.
pub fn display_block(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\r' => {
                chars.next_if_eq(&'\n');
                out.push('\n');
            }
            c if is_break(c) => out.push('\n'),
            '\t' => out.push(' '),
            c if c.is_control() || is_format_char(c) => {}
            c => out.push(c),
        }
    }
    out
}

/// An issue key fit for a REST path (`ABC-123`), upper-cased; `None` for
/// anything else, which is then never sent to Jira.
pub fn issue_key(text: &str) -> Option<String> {
    let key = text.trim().to_ascii_uppercase();
    let (project, number) = key.split_once('-')?;
    let mut lead = project.chars();
    let valid = lead.next().is_some_and(|c| c.is_ascii_uppercase())
        && lead.all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
        && !number.is_empty()
        && number.chars().all(|c| c.is_ascii_digit());
    valid.then_some(key)
}

/// Append one block to `jira_overlay_error.log` (5 MiB, one `.old` generation).
pub fn log_error(root: &Path, detail: &str) {
    jo_core::errlog::append_block(&root.join(ERROR_LOG), detail, ERROR_LOG_MAX);
}

pub const ERROR_LOG: &str = "jira_overlay_error.log";
pub const ERROR_LOG_MAX: u64 = 5 * 1024 * 1024;

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn counts_follow_python_int() {
        for (raw, want) in [
            (json!(null), 0),
            (json!("12"), 12),
            (json!(3.7), 3),
            (json!(-5), 0),
            (json!("many"), 0),
            (json!(true), 1),
            (json!([1]), 0),
        ] {
            assert_eq!(count_value(Some(&raw)), want, "{raw}");
        }
        assert_eq!(count_value(None), 0);
    }

    #[test]
    fn rounding_is_bankers() {
        assert_eq!(py_round(92.5), 92);
        assert_eq!(py_round(93.5), 94);
        assert_eq!(py_round(80.0), 80);
    }

    #[test]
    fn basenames() {
        assert_eq!(basename(r"..\..\x.json"), "x.json");
        assert_eq!(basename("a/b.json"), "b.json");
        assert_eq!(basename("plain.json"), "plain.json");
    }

    #[test]
    fn alpha_and_width_are_clamped_at_use() {
        let cfg = |v: Value| v.as_object().unwrap().clone();
        assert_eq!(overlay_alpha(&cfg(json!({"alpha": 0}))), 0.3, "never invisible");
        assert_eq!(overlay_alpha(&cfg(json!({"alpha": 7.5}))), 1.0);
        assert_eq!(overlay_alpha(&cfg(json!({}))), 0.93);
        assert_eq!(overlay_width(&cfg(json!({"overlayWidth": 5}))), 120);
        assert_eq!(overlay_width(&cfg(json!({"overlayWidth": 99999}))), 4000);
        assert_eq!(overlay_width(&cfg(json!({"overlayWidth": 255}))), 255);
    }

    #[test]
    fn elide_fits_the_space() {
        let measure = |s: &str| s.chars().count() as f32 * 6.0;
        assert_eq!(elide("Live", 60.0, measure), "Live");
        let cut = elide("Alert queue not found: Escalations, Night shift", 90.0, measure);
        assert!(cut.ends_with('…') && measure(&cut) <= 90.0, "{cut}");
        assert_eq!(elide("abc", 1.0, measure), "");
    }

    #[test]
    fn display_text_is_one_safe_line() {
        assert_eq!(display_text("  VPN\r\ndown\tagain  "), "VPN down again");
        assert_eq!(display_text("a \u{2028}\u{2029} b"), "a b");
        assert_eq!(display_text("evil\u{202E}fdp.exe"), "evilfdp.exe", "bidi override");
        assert_eq!(display_text("\u{2066}x\u{2069}\u{200B}y\u{FEFF}\u{200D}z"), "xyz", "isolates and zero-width");
        assert_eq!(display_text("bell\u{7}\u{0}\u{1B}[31m"), "bell[31m", "C0 controls");
        assert_eq!(display_text("\u{85}\u{9F}x"), "x", "C1 controls");
        assert_eq!(display_text("tag\u{E0041}\u{E007F}"), "tag");
        assert_eq!(display_text("Café — 東京 😄"), "Café — 東京 😄", "ordinary text is untouched");
        assert_eq!(display_text("\u{200B}\n\t"), "");
        assert_eq!(display_text("a\u{200B} \u{200B}b"), "a b", "whitespace around removed chars collapses");
    }

    #[test]
    fn display_block_keeps_lines_only() {
        assert_eq!(display_block("one\r\ntwo\rthree\u{2028}four"), "one\ntwo\nthree\nfour");
        assert_eq!(display_block("  code\tx\u{202E}y\u{0}\n\n"), "  code xy\n\n");
        assert_eq!(display_block("😄 ok"), "😄 ok");
    }

    #[test]
    fn issue_keys_are_validated() {
        assert_eq!(issue_key("SD-12").as_deref(), Some("SD-12"));
        assert_eq!(issue_key(" sd-12 ").as_deref(), Some("SD-12"), "typed keys are upper-cased");
        assert_eq!(issue_key("A1_B-7").as_deref(), Some("A1_B-7"));
        for bad in
            ["", "SD", "SD-", "-12", "1SD-2", "_SD-2", "SD-12a", "SD-1-2", "../x", "SD-1/comment", "SD 1", "ŚD-1"]
        {
            assert_eq!(issue_key(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn alert_queue_names() {
        let cfg = |v: Value| v.as_object().unwrap().clone();
        assert_eq!(alert_queues(&cfg(json!({"alertQueues": ["A", "", "A", "B"]}))), ["A", "B"]);
        assert_eq!(alert_queues(&cfg(json!({"alertQueues": [], "alertQueue": "Old"}))), ["Old"]);
        assert!(alert_queues(&cfg(json!({}))).is_empty());
    }
}

//! Atlassian Document Format (descriptions and comments) as plain formatted
//! text: paragraphs, headings, lists (nested, numbered), quotes, code and
//! rules as blocks; links as their text, mentions as names, emoji, dates and
//! status lozenges as text. Media becomes a short placeholder. Unknown nodes
//! contribute their text, so nothing new in Jira can break the rendering.

use serde_json::Value;

/// What a block is drawn as.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlockKind {
    Paragraph,
    Heading,
    Quote,
    Code,
    Rule,
}

/// One block of text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Block {
    pub kind: BlockKind,
    /// List nesting depth (0 outside lists).
    pub indent: u8,
    /// `"•"` or `"3."` for a list item's first block.
    pub bullet: Option<String>,
    pub text: String,
}

/// Blocks rendered at most (a huge description is cut, with a note).
pub const MAX_BLOCKS: usize = 200;

/// Render an ADF document (or a plain-text field, as older APIs return).
pub fn render(doc: &Value) -> Vec<Block> {
    let mut out = Vec::new();
    match doc {
        Value::String(text) => {
            for para in text.split("\n\n").map(str::trim).filter(|p| !p.is_empty()) {
                out.push(Block { kind: BlockKind::Paragraph, indent: 0, bullet: None, text: para.to_owned() });
            }
        }
        Value::Object(_) => blocks(doc, 0, &mut out),
        _ => {}
    }
    // Jira text is drawn verbatim: no bidi overrides, zero-width or other
    // control characters, whatever the document holds.
    for b in &mut out {
        b.text = crate::util::display_block(&b.text);
    }
    out.retain(|b| b.kind == BlockKind::Rule || !b.text.trim().is_empty());
    if out.len() > MAX_BLOCKS {
        out.truncate(MAX_BLOCKS);
        out.push(Block { kind: BlockKind::Paragraph, indent: 0, bullet: None, text: "… (continued in Jira)".into() });
    }
    out
}

fn children(node: &Value) -> &[Value] {
    node.get("content").and_then(Value::as_array).map_or(&[], Vec::as_slice)
}

fn kind(node: &Value) -> &str {
    node.get("type").and_then(Value::as_str).unwrap_or("")
}

fn attr<'a>(node: &'a Value, name: &str) -> Option<&'a Value> {
    node.get("attrs")?.get(name)
}

/// Block-level nodes into `out`.
fn blocks(node: &Value, indent: u8, out: &mut Vec<Block>) {
    let block = |kind: BlockKind, text: String| Block { kind, indent, bullet: None, text };
    match kind(node) {
        "doc" | "panel" | "layoutSection" | "layoutColumn" | "bodiedExtension" => {
            for child in children(node) {
                blocks(child, indent, out);
            }
        }
        "expand" | "nestedExpand" => {
            if let Some(title) = attr(node, "title").and_then(Value::as_str).filter(|t| !t.is_empty()) {
                out.push(block(BlockKind::Heading, title.to_owned()));
            }
            for child in children(node) {
                blocks(child, indent, out);
            }
        }
        "paragraph" => out.push(block(BlockKind::Paragraph, inline(node))),
        "heading" => out.push(block(BlockKind::Heading, inline(node))),
        "blockquote" => {
            let start = out.len();
            for child in children(node) {
                blocks(child, indent, out);
            }
            for b in &mut out[start..] {
                b.kind = BlockKind::Quote;
            }
        }
        "codeBlock" => out.push(block(BlockKind::Code, inline(node))),
        "rule" => out.push(block(BlockKind::Rule, String::new())),
        "bulletList" | "orderedList" | "taskList" | "decisionList" => {
            let ordered = kind(node) == "orderedList";
            let mut n = attr(node, "order").and_then(Value::as_u64).unwrap_or(1);
            for item in children(node) {
                let bullet = if ordered {
                    let b = format!("{n}.");
                    n = n.saturating_add(1); // `order` is Jira's number
                    b
                } else if kind(item) == "taskItem" {
                    let done = attr(item, "state").and_then(Value::as_str) == Some("DONE");
                    (if done { "☑" } else { "☐" }).to_owned()
                } else {
                    "•".to_owned()
                };
                list_item(item, indent + 1, bullet, out);
            }
        }
        "table" => {
            for row in children(node) {
                let cells: Vec<String> = children(row)
                    .iter()
                    .map(|cell| {
                        let mut inner = Vec::new();
                        for child in children(cell) {
                            blocks(child, 0, &mut inner);
                        }
                        inner.iter().map(|b| b.text.as_str()).collect::<Vec<_>>().join(" ")
                    })
                    .collect();
                out.push(block(BlockKind::Paragraph, cells.join("  |  ")));
            }
        }
        "mediaSingle" | "mediaGroup" | "media" => out.push(block(BlockKind::Paragraph, media(node))),
        _ => {
            // Unknown: keep whatever text it holds.
            let text = inline(node);
            if !text.trim().is_empty() {
                out.push(block(BlockKind::Paragraph, text));
            }
        }
    }
}

/// A list item: its first block carries the bullet, nested lists indent.
fn list_item(item: &Value, indent: u8, bullet: String, out: &mut Vec<Block>) {
    let start = out.len();
    if matches!(kind(item), "taskItem" | "decisionItem") {
        out.push(Block { kind: BlockKind::Paragraph, indent, bullet: None, text: inline(item) });
    } else {
        for child in children(item) {
            blocks(child, indent, out);
        }
    }
    if let Some(first) = out.get_mut(start) {
        first.bullet = Some(bullet);
    } else {
        out.push(Block { kind: BlockKind::Paragraph, indent, bullet: Some(bullet), text: String::new() });
    }
}

fn media(node: &Value) -> String {
    let name = |n: &Value| attr(n, "alt").or_else(|| attr(n, "name")).and_then(Value::as_str).map(str::to_owned);
    let found = name(node).or_else(|| children(node).iter().find_map(name));
    match found {
        Some(name) if !name.is_empty() => format!("[{name}]"),
        _ => "[attachment]".to_owned(),
    }
}

/// The text of a node's inline content.
fn inline(node: &Value) -> String {
    let mut text = String::new();
    inline_into(node, &mut text);
    text
}

fn inline_into(node: &Value, text: &mut String) {
    match kind(node) {
        "text" => {
            let t = node.get("text").and_then(Value::as_str).unwrap_or("");
            text.push_str(t);
            // A link whose text isn't its address: show where it goes.
            let href = node
                .get("marks")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .find(|m| kind(m) == "link")
                .and_then(|m| attr(m, "href"))
                .and_then(Value::as_str);
            if let Some(href) = href.filter(|h| !h.is_empty() && h.trim_end_matches('/') != t.trim_end_matches('/')) {
                text.push_str(&format!(" ({href})"));
            }
        }
        "hardBreak" => text.push('\n'),
        "mention" => {
            let name = attr(node, "text").and_then(Value::as_str).filter(|t| !t.is_empty());
            match name {
                Some(name) if name.starts_with('@') => text.push_str(name),
                Some(name) => text.push_str(&format!("@{name}")),
                None => text.push_str("@someone"),
            }
        }
        "emoji" => {
            let e = attr(node, "text").or_else(|| attr(node, "shortName")).and_then(Value::as_str).unwrap_or("");
            text.push_str(e);
        }
        "inlineCard" | "blockCard" | "embedCard" => {
            text.push_str(attr(node, "url").and_then(Value::as_str).unwrap_or("[link]"));
        }
        "date" => {
            let ms =
                attr(node, "timestamp").and_then(|v| v.as_str().and_then(|s| s.parse::<i64>().ok()).or(v.as_i64()));
            match ms.and_then(chrono::DateTime::from_timestamp_millis) {
                Some(d) => text.push_str(&d.format("%Y-%m-%d").to_string()),
                None => text.push_str("[date]"),
            }
        }
        "status" => {
            let s = attr(node, "text").and_then(Value::as_str).unwrap_or("");
            text.push_str(&format!("[{}]", s.to_uppercase()));
        }
        "mediaInline" => text.push_str(&media(node)),
        _ => {
            for child in children(node) {
                inline_into(child, text);
            }
        }
    }
}

/// The account ids mentioned anywhere in a document.
pub fn mentions(doc: &Value) -> Vec<String> {
    let mut found = Vec::new();
    fn walk(node: &Value, found: &mut Vec<String>) {
        if kind(node) == "mention"
            && let Some(id) = attr(node, "id").and_then(Value::as_str)
            && !found.iter().any(|f| f == id)
        {
            found.push(id.to_owned());
        }
        for child in children(node) {
            walk(child, found);
        }
    }
    walk(doc, &mut found);
    found
}

/// Blocks as plain text, one per line (bullets and indents included).
pub fn to_text(blocks: &[Block]) -> String {
    blocks
        .iter()
        .map(|b| {
            let pad = "  ".repeat(usize::from(b.indent.saturating_sub(1)));
            let lead = b.bullet.as_ref().map_or(String::new(), |bullet| format!("{bullet} "));
            match b.kind {
                BlockKind::Rule => "———".to_owned(),
                BlockKind::Quote => format!("> {}", b.text),
                _ => format!("{pad}{lead}{}", b.text),
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// A one-line preview of a document (notification cards).
pub fn first_line(doc: &Value, max_chars: usize) -> String {
    let text = render(doc).into_iter().map(|b| b.text).find(|t| !t.trim().is_empty()).unwrap_or_default();
    let line = crate::util::display_text(text.lines().next().unwrap_or(""));
    let line = line.as_str();
    if line.chars().count() > max_chars {
        format!("{}…", crate::util::take_chars(line, max_chars).trim_end())
    } else {
        line.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn text(t: &str) -> Value {
        json!({"type": "text", "text": t})
    }

    fn para(content: Vec<Value>) -> Value {
        json!({"type": "paragraph", "content": content})
    }

    #[test]
    fn paragraphs_lists_links_and_mentions() {
        let doc = json!({"type": "doc", "version": 1, "content": [
            {"type": "heading", "attrs": {"level": 2}, "content": [text("Summary")]},
            para(vec![
                text("Hi "),
                json!({"type": "mention", "attrs": {"id": "abc", "text": "@Sam Carter"}}),
                text(", see "),
                json!({"type": "text", "text": "the KB", "marks": [{"type": "link", "attrs": {"href": "https://kb.example/1"}}]}),
                text(" or "),
                json!({"type": "text", "text": "https://x.example", "marks": [{"type": "link", "attrs": {"href": "https://x.example/"}}]}),
                json!({"type": "hardBreak"}),
                text("Thanks "),
                json!({"type": "emoji", "attrs": {"shortName": ":smile:", "text": "😄"}}),
            ]),
            {"type": "bulletList", "content": [
                {"type": "listItem", "content": [para(vec![text("one")]),
                    {"type": "orderedList", "attrs": {"order": 3}, "content": [
                        {"type": "listItem", "content": [para(vec![text("three")])]},
                        {"type": "listItem", "content": [para(vec![text("four")])]}]}]},
                {"type": "listItem", "content": [para(vec![text("two")])]}]},
            {"type": "rule"},
            {"type": "codeBlock", "content": [text("ping 10.0.0.1")]},
            {"type": "blockquote", "content": [para(vec![text("quoted")])]},
            {"type": "mediaSingle", "content": [{"type": "media", "attrs": {"alt": "screenshot.png"}}]},
            para(vec![]),
        ]});
        let blocks = render(&doc);
        assert_eq!(
            to_text(&blocks),
            "Summary\nHi @Sam Carter, see the KB (https://kb.example/1) or https://x.example\nThanks 😄\n• one\n  3. three\n  4. four\n• two\n———\nping 10.0.0.1\n> quoted\n[screenshot.png]"
        );
        assert_eq!(blocks[0].kind, BlockKind::Heading);
        assert_eq!((blocks[3].indent, blocks[3].bullet.as_deref()), (2, Some("3.")));
        assert_eq!((blocks[7].kind, blocks[8].kind), (BlockKind::Code, BlockKind::Quote));
        assert_eq!(mentions(&doc), ["abc"]);
    }

    #[test]
    fn odd_documents_never_break() {
        assert!(render(&Value::Null).is_empty());
        assert!(render(&json!(42)).is_empty());
        assert!(render(&json!({"type": "doc"})).is_empty(), "no content");
        assert!(render(&json!({"type": "doc", "content": "nope"})).is_empty());
        let plain = render(&json!("First para\n\nSecond\n\n\n"));
        assert_eq!(to_text(&plain), "First para\nSecond", "a plain-text description");
        // Unknown nodes keep their text; unknown inline bits are skipped quietly.
        let doc = json!({"type": "doc", "content": [
            {"type": "futureThing", "content": [text("still here")]},
            para(vec![json!({"type": "status", "attrs": {"text": "done"}}), text(" "),
                      json!({"type": "date", "attrs": {"timestamp": "1764460800000"}}), text(" "),
                      json!({"type": "inlineCard", "attrs": {"url": "https://e.atlassian.net/browse/SD-1"}}),
                      json!({"type": "mention", "attrs": {"id": "x"}}), json!({"type": "mention", "attrs": {"id": "y", "text": "Ana"}})]),
            {"type": "taskList", "content": [{"type": "taskItem", "attrs": {"state": "DONE"}, "content": [text("reboot")]},
                                             {"type": "taskItem", "attrs": {"state": "TODO"}, "content": [text("call")]}]},
            {"type": "table", "content": [{"type": "tableRow", "content": [
                {"type": "tableHeader", "content": [para(vec![text("Host")])]},
                {"type": "tableCell", "content": [para(vec![text("pc-42")])]}]}]},
        ]});
        assert_eq!(
            to_text(&render(&doc)),
            "still here\n[DONE] 2025-11-30 https://e.atlassian.net/browse/SD-1@someone@Ana\n☑ reboot\n☐ call\nHost  |  pc-42"
        );
        assert_eq!(mentions(&doc), ["x", "y"]);
    }

    #[test]
    fn huge_documents_are_cut_and_previews_are_one_line() {
        let many: Vec<Value> = (0..500).map(|i| para(vec![text(&format!("line {i}"))])).collect();
        let blocks = render(&json!({"type": "doc", "content": many}));
        assert_eq!(blocks.len(), MAX_BLOCKS + 1);
        assert!(blocks.last().unwrap().text.contains("continued in Jira"));
        let doc = json!({"type": "doc", "content": [para(vec![]), para(vec![text("Hello there, this is long")])]});
        assert_eq!(first_line(&doc, 11), "Hello there…");
        assert_eq!(first_line(&doc, 100), "Hello there, this is long");
        assert_eq!(first_line(&Value::Null, 10), "");
    }

    #[test]
    fn hostile_list_numbers_and_hidden_characters() {
        let item = |t: &str| json!({"type": "listItem", "content": [para(vec![text(t)])]});
        let doc = json!({"type": "doc", "content": [
            {"type": "orderedList", "attrs": {"order": u64::MAX}, "content": [item("a"), item("b")]}]});
        let blocks = render(&doc);
        let max = format!("{}.", u64::MAX);
        assert_eq!(
            blocks.iter().map(|b| b.bullet.as_deref().unwrap()).collect::<Vec<_>>(),
            [max.as_str(), max.as_str()],
            "the number saturates instead of overflowing"
        );
        let doc = json!({"type": "doc", "content": [
            para(vec![text("Pay\u{202E}fdp.exe\u{200B}"), json!({"type": "hardBreak"}), text("next\u{0}\tline")]),
            para(vec![text("\u{2066}\u{2069}")])]});
        assert_eq!(to_text(&render(&doc)), "Payfdp.exe\nnext line", "an invisible-only block is dropped");
        let doc = json!({"type": "doc", "content": [para(vec![text("\u{202E}Hi\tthere"), json!({"type": "hardBreak"}), text("x")])]});
        assert_eq!(first_line(&doc, 90), "Hi there");
    }
}

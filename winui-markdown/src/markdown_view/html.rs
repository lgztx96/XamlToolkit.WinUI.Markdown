//! A small HTML subset for the inline blocks commonly embedded in README files.
//!
//! Markdown allows raw HTML, and real documents use it for centered headers, badge
//! images and link rows. `md4c` reports those blocks verbatim; this module turns the
//! common container/inline tags into the same `Block`/`Inline` tree the Markdown parser
//! builds. Unsupported tags fall back to their text content instead of leaking markup.

use super::document::{Align, Block, Inline};
use crate::markdown_parse::entities;

#[cfg(test)]
pub(crate) fn parse_blocks(raw: &str) -> Vec<Block> {
    parse_blocks_aligned(raw, Align::Left)
}

/// Parses an HTML block whose surrounding Markdown may already be aligned by an HTML
/// container that spans blank lines (the `<div align="center">` README pattern).
pub(crate) fn parse_blocks_aligned(raw: &str, align: Align) -> Vec<Block> {
    let root = parse_dom(raw);
    let mut blocks = Vec::new();
    append_blocks(&root, align, &mut blocks);
    blocks
}

#[derive(Debug)]
struct Element {
    name: String,
    attrs: Vec<(String, String)>,
    children: Vec<Node>,
}

#[derive(Debug)]
enum Node {
    Text(String),
    Element(Element),
}

#[derive(Debug)]
pub(crate) enum Token {
    Open {
        name: String,
        attrs: Vec<(String, String)>,
        self_closing: bool,
    },
    Close(String),
    Text(String),
}

pub(crate) fn tokens(raw: &str) -> Vec<Token> {
    tokenize(raw)
}

fn parse_dom(raw: &str) -> Element {
    let mut stack = vec![Element {
        name: "#root".to_string(),
        attrs: Vec::new(),
        children: Vec::new(),
    }];
    for token in tokenize(raw) {
        match token {
            Token::Open {
                name,
                attrs,
                self_closing,
            } => {
                let element = Element {
                    name,
                    attrs,
                    children: Vec::new(),
                };
                if self_closing {
                    append_node(&mut stack, Node::Element(element));
                } else {
                    stack.push(element);
                }
            }
            Token::Close(name) => close_element(&mut stack, &name),
            Token::Text(text) => append_node(&mut stack, Node::Text(text)),
        }
    }
    while stack.len() > 1 {
        let child = stack.pop().expect("checked length");
        append_node(&mut stack, Node::Element(child));
    }
    stack.pop().expect("root element")
}

fn append_node(stack: &mut [Element], node: Node) {
    if let Some(parent) = stack.last_mut() {
        parent.children.push(node);
    }
}

fn close_element(stack: &mut Vec<Element>, name: &str) {
    let Some(position) = stack.iter().rposition(|element| element.name == name) else {
        return;
    };
    if position == 0 {
        return;
    }
    while stack.len() > position + 1 {
        let child = stack.pop().expect("checked length");
        append_node(stack, Node::Element(child));
    }
    let element = stack.pop().expect("matched element");
    append_node(stack, Node::Element(element));
}

fn tokenize(raw: &str) -> Vec<Token> {
    let mut tokens = Vec::new();
    let mut position = 0;
    while position < raw.len() {
        let Some(offset) = raw[position..].find('<') else {
            tokens.push(Token::Text(raw[position..].to_string()));
            break;
        };
        let start = position + offset;
        if start > position {
            tokens.push(Token::Text(raw[position..start].to_string()));
        }
        let rest = &raw[start..];
        if rest.starts_with("<!--") {
            let Some(end) = raw[start + 4..].find("-->") else {
                break;
            };
            position = start + 4 + end + 3;
            continue;
        }
        if rest.starts_with("<!") || rest.starts_with("<?") {
            let Some(end) = raw[start..].find('>') else {
                break;
            };
            position = start + end + 1;
            continue;
        }
        let Some(end) = find_tag_end(&raw[start + 1..]) else {
            tokens.push(Token::Text("<".to_string()));
            position = start + 1;
            continue;
        };
        let inside = &raw[start + 1..start + 1 + end];
        let trimmed = inside.trim();
        if let Some(name) = trimmed.strip_prefix('/') {
            let name = name.trim().to_ascii_lowercase();
            if !name.is_empty() {
                tokens.push(Token::Close(name));
            }
            position = start + 2 + end;
            continue;
        }
        let self_closing = trimmed.ends_with('/');
        let body = trimmed.trim_end_matches('/').trim();
        let mut parts = body.splitn(2, char::is_whitespace);
        let name = parts.next().unwrap_or_default().to_ascii_lowercase();
        if !name.is_empty() {
            let attrs = parts.next().map(parse_attrs).unwrap_or_default();
            let self_closing = self_closing || is_void(&name);
            tokens.push(Token::Open {
                name,
                attrs,
                self_closing,
            });
        }
        position = start + 2 + end;
    }
    tokens
}

fn find_tag_end(value: &str) -> Option<usize> {
    let mut quote = None;
    for (index, character) in value.char_indices() {
        match (quote, character) {
            (Some(expected), current) if current == expected => quote = None,
            (None, '"' | '\'') => quote = Some(character),
            (None, '>') => return Some(index),
            _ => {}
        }
    }
    None
}

fn parse_attrs(mut value: &str) -> Vec<(String, String)> {
    let mut attrs = Vec::new();
    loop {
        value = value.trim_start();
        if value.is_empty() {
            break;
        }
        let name_end = value
            .find(|character: char| character.is_whitespace() || character == '=')
            .unwrap_or(value.len());
        let name = value[..name_end].to_ascii_lowercase();
        value = value[name_end..].trim_start();
        let mut attribute = String::new();
        if let Some(rest) = value.strip_prefix('=') {
            value = rest.trim_start();
            let (raw, rest) =
                if let Some(quote) = value.chars().next().filter(|c| *c == '"' || *c == '\'') {
                    let rest = &value[quote.len_utf8()..];
                    match rest.find(quote) {
                        Some(end) => (&rest[..end], &rest[end + quote.len_utf8()..]),
                        None => (rest, ""),
                    }
                } else {
                    let end = value.find(char::is_whitespace).unwrap_or(value.len());
                    (&value[..end], &value[end..])
                };
            attribute = decode_entities(raw);
            value = rest;
        }
        if !name.is_empty() {
            attrs.push((name, attribute));
        }
    }
    attrs
}

/// Parses an HTML image dimension such as `width=125` or `width="125px"`.
/// Percentages need a containing block and are left to the natural size.
pub(crate) fn attr_dimension(attrs: &[(String, String)], key: &str) -> Option<f32> {
    let value = attrs
        .iter()
        .find(|(name, _)| name == key)
        .map(|(_, value)| value.trim())?;
    let value = value.strip_suffix("px").unwrap_or(value).trim();
    value
        .parse::<f32>()
        .ok()
        .filter(|value| value.is_finite() && *value > 0.0)
}

fn is_void(name: &str) -> bool {
    matches!(
        name,
        "area"
            | "base"
            | "br"
            | "col"
            | "embed"
            | "hr"
            | "img"
            | "input"
            | "link"
            | "meta"
            | "param"
            | "source"
            | "track"
            | "wbr"
    )
}

fn append_blocks(element: &Element, inherited: Align, out: &mut Vec<Block>) {
    let mut pending = Vec::new();
    for child in &element.children {
        match child {
            Node::Text(text) => push_text(&mut pending, text),
            Node::Element(child) if is_block_tag(&child.name) => {
                flush_inline(&mut pending, inherited, out);
                push_anchors(out, anchor_ids(child));
                append_block_element(child, inherited, out);
            }
            Node::Element(child) => {
                let ids = anchor_ids_tree(child);
                if !ids.is_empty() {
                    flush_inline(&mut pending, inherited, out);
                    push_anchors(out, ids);
                }
                inline_element(child, &mut pending);
            }
        }
    }
    flush_inline(&mut pending, inherited, out);
}

/// Emits the inline nodes accumulated since the previous block as one paragraph.
///
/// A trailing `<br>` before a block element only ends the inline line; the block already
/// starts on a new line, so keeping the break would add a spurious empty line.
fn flush_inline(pending: &mut Vec<Inline>, align: Align, out: &mut Vec<Block>) {
    normalize(pending, true);
    // A <br> immediately after a block (e.g. after </summary>) starts on the block
    // boundary's new line already; keeping it would add a blank line.
    let mut had_leading_break = false;
    while matches!(pending.first(), Some(Inline::HardBreak)) {
        pending.remove(0);
        had_leading_break = true;
    }
    if had_leading_break {
        normalize(pending, true);
    }
    if matches!(pending.last(), Some(Inline::HardBreak)) {
        pending.pop();
        normalize(pending, true);
    }
    if !pending.is_empty() {
        out.push(Block::Paragraph {
            content: std::mem::take(pending),
            align,
            tight: false,
        });
    }
}

fn append_block_element(child: &Element, inherited: Align, out: &mut Vec<Block>) {
    match child.name.as_str() {
        "p" => {
            push_anchors(out, descendant_anchor_ids(child));
            let content = inline_children(child);
            if !content.is_empty() {
                out.push(Block::Paragraph {
                    content,
                    align: align_of(child).unwrap_or(inherited),
                    tight: false,
                });
            }
        }
        name @ ("h1" | "h2" | "h3" | "h4" | "h5" | "h6") => {
            push_anchors(out, descendant_anchor_ids(child));
            let level = name[1..].parse::<u8>().unwrap_or(1);
            let content = inline_children(child);
            if !content.is_empty() {
                out.push(Block::Heading {
                    level,
                    content,
                    align: align_of(child).unwrap_or(inherited),
                });
            }
        }
        "div" | "section" | "article" | "header" | "footer" | "main" | "center" => {
            let align = align_of(child)
                .or_else(|| (child.name == "center").then_some(Align::Center))
                .unwrap_or(inherited);
            if child
                .children
                .iter()
                .any(|node| matches!(node, Node::Element(element) if is_block_tag(&element.name)))
            {
                append_blocks(child, align, out);
            } else {
                push_anchors(out, descendant_anchor_ids(child));
                let content = inline_children(child);
                if !content.is_empty() {
                    out.push(Block::Paragraph {
                        content,
                        align,
                        tight: false,
                    });
                }
            }
        }
        "hr" => out.push(Block::Rule),
        "details" => append_blocks(child, inherited, out),
        "summary" => {
            push_anchors(out, descendant_anchor_ids(child));
            let content = inline_children(child);
            if !content.is_empty() {
                out.push(Block::Paragraph {
                    content,
                    align: align_of(child).unwrap_or(inherited),
                    tight: false,
                });
            }
        }
        "ul" | "ol" => append_list(child, inherited, out),
        "table" => {
            if let Some(caption) = child.children.iter().find_map(|node| match node {
                Node::Element(element) if element.name == "caption" => Some(element),
                _ => None,
            }) {
                let content = inline_children(caption);
                if !content.is_empty() {
                    out.push(Block::Paragraph {
                        content,
                        align: inherited,
                        tight: false,
                    });
                }
            }
            if let Some(table) = table_block(child, align_of(child).unwrap_or(inherited)) {
                out.push(table);
            }
        }
        "blockquote" => {
            let mut blocks = Vec::new();
            append_blocks(child, inherited, &mut blocks);
            if !blocks.is_empty() {
                out.push(Block::Quote { kind: None, blocks });
            }
        }
        "pre" => {
            let text = text_content(child);
            let text = text.trim_matches(['\r', '\n']).to_string();
            if !text.is_empty() {
                out.push(Block::Code {
                    language: String::new(),
                    text,
                });
            }
        }
        _ => {
            // A block-level tag this subset does not model (`details`, `figure`, …):
            // render its inline content rather than dropping the text.
            let mut content = Vec::new();
            inline_element(child, &mut content);
            flush_inline(&mut content, align_of(child).unwrap_or(inherited), out);
        }
    }
}

/// Converts an HTML table (`thead`/`tbody`/`tr`/`th`/`td`) into the same table block
/// emitted by the Markdown parser.
fn table_block(table: &Element, align: Align) -> Option<Block> {
    let mut rows = Vec::new();
    let mut header_rows = 0;
    let mut alignments: Vec<Option<Align>> = Vec::new();
    let mut widths: Vec<Option<f32>> = Vec::new();
    let mut seen_body = false;
    collect_table_rows(
        table,
        false,
        &mut seen_body,
        &mut rows,
        &mut header_rows,
        &mut alignments,
        &mut widths,
    );
    if rows.is_empty() {
        return None;
    }
    let columns = rows.iter().map(Vec::len).max().unwrap_or(0);
    alignments.resize(columns, None);
    widths.resize(columns, None);
    Some(Block::Table {
        alignments: alignments
            .into_iter()
            .map(|align| align.unwrap_or(Align::Left))
            .collect(),
        header_rows,
        rows,
        widths,
        align,
    })
}

fn collect_table_rows(
    parent: &Element,
    in_head: bool,
    seen_body: &mut bool,
    rows: &mut Vec<Vec<Vec<Inline>>>,
    header_rows: &mut usize,
    alignments: &mut Vec<Option<Align>>,
    widths: &mut Vec<Option<f32>>,
) {
    for child in &parent.children {
        let Node::Element(child) = child else {
            continue;
        };
        match child.name.as_str() {
            "tr" => {
                let mut row = Vec::new();
                for cell in &child.children {
                    let Node::Element(cell) = cell else {
                        continue;
                    };
                    if cell.name != "td" && cell.name != "th" {
                        continue;
                    }
                    let column = row.len();
                    if alignments.len() <= column {
                        alignments.resize(column + 1, None);
                    }
                    if widths.len() <= column {
                        widths.resize(column + 1, None);
                    }
                    if alignments[column].is_none()
                        && let Some(align) = align_of(cell)
                    {
                        alignments[column] = Some(align);
                    }
                    if widths[column].is_none() {
                        widths[column] = column_width(cell);
                    }
                    row.push(inline_children(cell));
                }
                if row.is_empty() {
                    continue;
                }
                let header = (in_head
                    || child
                        .children
                        .iter()
                        .any(|node| matches!(node, Node::Element(cell) if cell.name == "th")))
                    && !*seen_body;
                if header {
                    *header_rows += 1;
                } else {
                    *seen_body = true;
                }
                rows.push(row);
            }
            "thead" => collect_table_rows(
                child,
                true,
                seen_body,
                rows,
                header_rows,
                alignments,
                widths,
            ),
            "tbody" | "tfoot" => collect_table_rows(
                child,
                false,
                seen_body,
                rows,
                header_rows,
                alignments,
                widths,
            ),
            _ => {}
        }
    }
}

/// Reads a percentage column width from `width="30%"` or `style="width:30%"`.
fn column_width(cell: &Element) -> Option<f32> {
    let value = attr(cell, "width").or_else(|| {
        let style = attr(cell, "style")?;
        style
            .split(';')
            .find_map(|declaration| declaration.trim().strip_prefix("width"))
            .map(|value| value.trim_start_matches(':').trim())
    })?;
    let percent = value.trim().strip_suffix('%')?.parse::<f32>().ok()?;
    (percent.is_finite() && percent > 0.0).then_some(percent / 100.0)
}

fn is_block_tag(name: &str) -> bool {
    matches!(
        name,
        "p" | "h1"
            | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
            | "div"
            | "section"
            | "article"
            | "header"
            | "footer"
            | "main"
            | "center"
            | "ul"
            | "ol"
            | "li"
            | "hr"
            | "table"
            | "pre"
            | "blockquote"
            | "details"
            | "summary"
            | "body"
    )
}

fn append_list(element: &Element, align: Align, out: &mut Vec<Block>) {
    let ordered = element.name == "ol";
    let mut items = Vec::new();
    for child in &element.children {
        let Node::Element(item) = child else {
            continue;
        };
        if item.name != "li" {
            continue;
        }
        let mut blocks = Vec::new();
        append_blocks(item, align, &mut blocks);
        if blocks.is_empty() {
            let content = inline_children(item);
            if !content.is_empty() {
                blocks.push(Block::Paragraph {
                    content,
                    align,
                    tight: false,
                });
            }
        }
        items.push(super::document::ListItem { task: None, blocks });
    }
    if !items.is_empty() {
        out.push(Block::List {
            ordered,
            start: 1,
            items,
        });
    }
}

fn inline_children(element: &Element) -> Vec<Inline> {
    let mut out = inline_children_raw(element);
    normalize(&mut out, true);
    out
}

fn inline_children_raw(element: &Element) -> Vec<Inline> {
    let mut out = Vec::new();
    for child in &element.children {
        match child {
            Node::Text(text) => push_text(&mut out, text),
            Node::Element(child) => inline_element(child, &mut out),
        }
    }
    out
}

fn inline_element(child: &Element, out: &mut Vec<Inline>) {
    match child.name.as_str() {
        "br" => out.push(Inline::HardBreak),
        "img" => {
            let Some(url) = attr(child, "src") else {
                return;
            };
            out.push(Inline::Image {
                url: url.to_string(),
                title: attr(child, "title").unwrap_or_default().to_string(),
                alt: attr(child, "alt").unwrap_or_default().to_string(),
                width: attr_dimension(&child.attrs, "width"),
                height: attr_dimension(&child.attrs, "height"),
                align: attrs_align(&child.attrs),
            });
        }
        "a" => {
            let content = inline_children(child);
            if content.is_empty() {
                return;
            }
            if let Some(url) = attr(child, "href") {
                out.push(Inline::Link {
                    url: url.to_string(),
                    content,
                });
            } else {
                append_content(out, content);
            }
        }
        "strong" | "b" => wrap(out, child, Inline::Strong),
        "em" | "i" => wrap(out, child, Inline::Emphasis),
        "s" | "del" | "strike" => wrap(out, child, Inline::Strike),
        "sup" => wrap(out, child, Inline::Superscript),
        "sub" => wrap(out, child, Inline::Subscript),
        "mark" => wrap(out, child, Inline::Mark),
        "code" => push_inline(out, Inline::Code(text_content(child))),
        "script" | "style" | "iframe" | "object" | "embed" => {}
        _ => append_content(out, inline_children_raw(child)),
    }
}

fn wrap(out: &mut Vec<Inline>, element: &Element, make: impl FnOnce(Vec<Inline>) -> Inline) {
    let content = inline_children(element);
    if !content.is_empty() {
        push_inline(out, make(content));
    }
}

fn push_inline(out: &mut Vec<Inline>, inline: Inline) {
    match inline {
        Inline::Text(text) => append_text(out, text),
        inline => out.push(inline),
    }
}

fn append_text(out: &mut Vec<Inline>, text: crate::markdown_view::document::Text) {
    if text.is_empty() {
        return;
    }
    if let Some(Inline::Text(previous)) = out.last_mut() {
        previous.push_str(&text);
    } else {
        out.push(Inline::Text(text));
    }
}

fn push_text(out: &mut Vec<Inline>, text: &str) {
    let text = collapse(&decode_entities(text));
    if text.is_empty() {
        return;
    }
    if let Some(Inline::Text(previous)) = out.last_mut() {
        previous.push_str(&text);
    } else {
        out.push(Inline::Text(text.into()));
    }
}

fn append_content(out: &mut Vec<Inline>, content: Vec<Inline>) {
    for inline in content {
        match inline {
            Inline::Text(text) => append_text(out, text),
            inline => out.push(inline),
        }
    }
}

fn normalize(inlines: &mut Vec<Inline>, trim_edges: bool) {
    for inline in inlines.iter_mut() {
        match inline {
            Inline::Text(text) => *text = collapse(text).into(),
            Inline::Strong(content)
            | Inline::Emphasis(content)
            | Inline::Strike(content)
            | Inline::Superscript(content)
            | Inline::Subscript(content)
            | Inline::Mark(content)
            | Inline::Link { content, .. } => normalize(content, true),
            _ => {}
        }
    }
    inlines.retain(|inline| !matches!(inline, Inline::Text(text) if text.is_empty()));
    if trim_edges {
        if let Some(Inline::Text(text)) = inlines.first_mut() {
            *text = text.trim_start().to_string().into();
        }
        if let Some(Inline::Text(text)) = inlines.last_mut() {
            *text = text.trim_end().to_string().into();
        }
        inlines.retain(|inline| !matches!(inline, Inline::Text(text) if text.is_empty()));
    }
}

fn collapse(text: &str) -> String {
    let mut result = String::with_capacity(text.len());
    let mut space = false;
    for character in text.chars() {
        if character.is_whitespace() {
            if !space {
                result.push(' ');
                space = true;
            }
        } else {
            result.push(character);
            space = false;
        }
    }
    result
}

fn text_content(element: &Element) -> String {
    let mut text = String::new();
    for child in &element.children {
        match child {
            Node::Text(value) => text.push_str(value),
            Node::Element(child) => text.push_str(&text_content(child)),
        }
    }
    decode_entities(&text)
}

fn attr<'a>(element: &'a Element, name: &str) -> Option<&'a str> {
    element
        .attrs
        .iter()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.as_str())
}

fn anchor_ids(element: &Element) -> Vec<String> {
    let mut ids = Vec::new();
    if let Some(id) = attr(element, "id")
        && !id.is_empty()
    {
        ids.push(id.to_string());
    }
    if element.name == "a"
        && let Some(name) = attr(element, "name")
        && !name.is_empty()
    {
        ids.push(name.to_string());
    }
    ids
}

fn anchor_ids_tree(element: &Element) -> Vec<String> {
    let mut ids = anchor_ids(element);
    for child in &element.children {
        if let Node::Element(child) = child {
            ids.extend(anchor_ids_tree(child));
        }
    }
    ids
}

fn descendant_anchor_ids(element: &Element) -> Vec<String> {
    let mut ids = Vec::new();
    for child in &element.children {
        if let Node::Element(child) = child {
            ids.extend(anchor_ids_tree(child));
        }
    }
    ids
}

fn push_anchors(out: &mut Vec<Block>, ids: Vec<String>) {
    for id in ids {
        out.push(Block::Anchor { id });
    }
}

fn align_of(element: &Element) -> Option<Align> {
    attrs_align(&element.attrs)
}

pub(crate) fn attrs_align(attrs: &[(String, String)]) -> Option<Align> {
    if let Some(value) = attrs
        .iter()
        .find(|(name, _)| name == "align")
        .map(|(_, value)| value)
    {
        return match value.to_ascii_lowercase().as_str() {
            "center" => Some(Align::Center),
            "right" => Some(Align::Right),
            "left" => Some(Align::Left),
            _ => None,
        };
    }
    let style = attrs
        .iter()
        .find(|(name, _)| name == "style")
        .map(|(_, value)| value)?
        .to_ascii_lowercase();
    if style.contains("text-align:center") || style.contains("text-align: center") {
        Some(Align::Center)
    } else if style.contains("text-align:right") || style.contains("text-align: right") {
        Some(Align::Right)
    } else if style.contains("text-align:left") || style.contains("text-align: left") {
        Some(Align::Left)
    } else {
        None
    }
}

fn decode_entities(text: &str) -> String {
    let mut result = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(position) = rest.find('&') {
        result.push_str(&rest[..position]);
        let after = &rest[position..];
        let Some(end) = after.find(';').filter(|end| *end <= 32) else {
            result.push('&');
            rest = &after[1..];
            continue;
        };
        let name = &after[..=end];
        if let Some(decoded) = decode_entity(name) {
            result.push_str(&decoded);
            rest = &after[end + 1..];
        } else {
            result.push('&');
            rest = &after[1..];
        }
    }
    result.push_str(rest);
    result
}

fn decode_entity(name: &str) -> Option<String> {
    if let Some(value) = name.strip_prefix("&#x").and_then(|v| v.strip_suffix(';')) {
        return u32::from_str_radix(value, 16)
            .ok()
            .and_then(char::from_u32)
            .map(|character| character.to_string());
    }
    if let Some(value) = name.strip_prefix("&#").and_then(|v| v.strip_suffix(';')) {
        return value
            .parse::<u32>()
            .ok()
            .and_then(char::from_u32)
            .map(|character| character.to_string());
    }
    entities::lookup(name).and_then(|[first, second]| {
        let mut value = char::from_u32(first)?.to_string();
        if second != 0 {
            value.push(char::from_u32(second)?);
        }
        Some(value)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_the_centered_readme_header_pattern() {
        let blocks = parse_blocks(
            r#"<p align="center">
<img src="docs/images/wct.png" alt="Windows Community Toolkit Gallery"/>
</p>

<h1 align="center">
    Windows Community Toolkit
</h1>

<h3 align="center">
  <a href="https://example.com/docs">Documentation</a>
  <span> · </span>
  <a href="https://example.com/labs">Labs</a>
</h3>"#,
        );
        assert_eq!(blocks.len(), 3);
        assert!(matches!(
            &blocks[0],
            Block::Paragraph {
                align: Align::Center,
                content,
                ..
            } if matches!(&content[0], Inline::Image { url, .. } if url == "docs/images/wct.png")
        ));
        assert!(matches!(
            &blocks[1],
            Block::Heading {
                level: 1,
                align: Align::Center,
                content
            } if matches!(&content[0], Inline::Text(text) if text == "Windows Community Toolkit")
        ));
        assert!(
            matches!(&blocks[2], Block::Heading { level: 3, align: Align::Center, content }
            if matches!(&content[0], Inline::Link { url, .. } if url == "https://example.com/docs")
                && matches!(&content[1], Inline::Text(text) if text == " · ")
                && matches!(&content[2], Inline::Link { url, .. } if url == "https://example.com/labs"))
        );
    }

    #[test]
    fn html_pre_and_blockquote_are_blocks() {
        let blocks = parse_blocks("<blockquote><p>quoted</p></blockquote><pre>a\n  b</pre>");
        assert!(matches!(&blocks[0], Block::Quote { blocks: inner, .. }
            if matches!(&inner[0], Block::Paragraph { content, .. }
                if matches!(&content[0], Inline::Text(text) if text == "quoted"))));
        assert!(matches!(&blocks[1], Block::Code { text, .. } if text == "a\n  b"));
    }

    #[test]
    fn details_keeps_text_and_picture_on_separate_lines() {
        let blocks = parse_blocks(
            r#"<details>
You can easily install PowerToys from the Microsoft Store:
<p>
  <a href="https://aka.ms/getPowertoys">
    <picture>
      <source media="(prefers-color-scheme: light)" srcset="badge-dark.png" width="148" />
      <img src="badge-dark.png" width="148" />
  </picture></a>
</p>
</details>"#,
        );
        assert_eq!(blocks.len(), 2, "{blocks:?}");
        assert!(matches!(&blocks[0], Block::Paragraph { content, .. }
            if matches!(&content[0], Inline::Text(text) if text.contains("PowerToys"))));
        assert!(matches!(&blocks[1], Block::Paragraph { content, .. }
            if matches!(&content[0], Inline::Link { content, .. }
                if matches!(&content[0], Inline::Image { url, .. } if url == "badge-dark.png"))));
    }

    #[test]
    fn br_after_summary_does_not_add_a_blank_line() {
        let blocks = parse_blocks(
            r#"<details>
<summary><strong>Microsoft Store</strong></summary>
<br/>
You can easily install PowerToys from the Microsoft Store:
<p><img src="badge.png" width="148"></p>
</details>"#,
        );
        assert_eq!(blocks.len(), 3, "{blocks:?}");
        assert!(matches!(&blocks[0], Block::Paragraph { content, .. }
            if matches!(&content[0], Inline::Strong(_))));
        assert!(matches!(&blocks[1], Block::Paragraph { content, .. }
            if matches!(&content[0], Inline::Text(text) if text.starts_with("You can"))));
        assert!(matches!(&blocks[2], Block::Paragraph { content, .. }
            if matches!(&content[0], Inline::Image { url, .. } if url == "badge.png")));
    }

    #[test]
    fn html_tables_become_table_blocks() {
        let blocks = parse_blocks(
            r#"<table align="center">
  <thead><tr><th style="width:30%">A</th><th style="width:45%">B</th></tr></thead>
  <tbody>
    <tr><td><b>bold</b></td><td><img src="icon.svg" alt="icon"> text</td></tr>
    <tr><td>one</td><td>two</td></tr>
  </tbody>
</table>"#,
        );
        let Block::Table {
            header_rows,
            rows,
            widths,
            ..
        } = &blocks[0]
        else {
            panic!("table expected: {blocks:?}");
        };
        assert_eq!(*header_rows, 1);
        assert_eq!(widths, &[Some(0.3), Some(0.45)]);
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[1].len(), 2);
        assert!(matches!(&rows[1][0][0], Inline::Strong(_)));
        assert!(matches!(&rows[1][1][0], Inline::Image { url, .. } if url == "icon.svg"));
    }

    #[test]
    fn link_wraps_an_embedded_image() {
        let blocks = parse_blocks(
            r#"<p><a href="https://example.com"><img src="bot.png" width=125></a></p>"#,
        );
        assert!(matches!(
            &blocks[0],
            Block::Paragraph { content, .. }
                if matches!(&content[0], Inline::Link { url, content }
                    if url == "https://example.com"
                        && matches!(&content[0], Inline::Image { width: Some(125.0), .. }))
        ));
    }

    #[test]
    fn superscript_and_subscript_tags_are_kept() {
        let blocks = parse_blocks("<p>x<sup>2</sup> H<sub>2</sub>O</p>");
        let Block::Paragraph { content, .. } = &blocks[0] else {
            panic!("paragraph expected: {blocks:?}");
        };
        assert!(
            content
                .iter()
                .any(|inline| matches!(inline, Inline::Superscript(items)
                if matches!(&items[0], Inline::Text(text) if text == "2"))),
            "{content:?}"
        );
        assert!(
            content
                .iter()
                .any(|inline| matches!(inline, Inline::Subscript(items)
                if matches!(&items[0], Inline::Text(text) if text == "2"))),
            "{content:?}"
        );
    }

    #[test]
    fn top_level_images_keep_their_width() {
        let blocks = parse_blocks(r#"<img src="bot.png" alt=".NET Bot" width=125>"#);
        assert!(matches!(
            &blocks[0],
            Block::Paragraph { content, .. }
                if matches!(&content[0], Inline::Image { width: Some(125.0), .. })
        ));
    }

    #[test]
    fn image_width_attribute_is_kept() {
        let blocks = parse_blocks(
            r#"<p><img src="https://example.com/bot.png" alt=".NET Bot" width=125></p>"#,
        );
        assert!(matches!(
            &blocks[0],
            Block::Paragraph { content, .. }
                if matches!(&content[0], Inline::Image { width: Some(125.0), height: None, .. })
        ));

        let blocks = parse_blocks(r#"<p><img src="x.png" width="40px" height="20"></p>"#);
        assert!(matches!(
            &blocks[0],
            Block::Paragraph { content, .. }
                if matches!(&content[0], Inline::Image { width: Some(40.0), height: Some(20.0), .. })
        ));
    }

    #[test]
    fn inline_nodes_before_a_block_form_one_paragraph() {
        let blocks = parse_blocks(
            "<img src=\"banner.png\"/>
<br/>
<div align=\"center\">",
        );
        assert_eq!(blocks.len(), 1, "{blocks:?}");
        assert!(matches!(
            &blocks[0],
            Block::Paragraph { content, align: Align::Left, .. }
                if content.len() == 1
                    && matches!(&content[0], Inline::Image { url, .. } if url == "banner.png")
        ));
    }

    #[test]
    fn unknown_tags_keep_their_text() {
        let blocks = parse_blocks("<div align=\"center\">hello <b>world</b></div>");
        assert!(matches!(&blocks[0], Block::Paragraph { content, .. }
            if matches!(&content[0], Inline::Text(text) if text == "hello ")
                && matches!(&content[1], Inline::Strong(_))));
    }
}

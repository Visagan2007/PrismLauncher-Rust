use std::sync::Arc;

use super::style::{Alignment, InlineStyle, alignment};
use super::{Block, ImageDimensions, InlineSpan};

// A block container can enclose several paragraphs. Its inline descendants
// end at each paragraph boundary, but its own style and alignment persist.
struct Container {
    name: String,
    style: InlineStyle,
    alignment: Alignment,
}

pub fn parse(input: &str) -> Vec<Block> {
    let normalized = normalize_html_input(input);
    let mut blocks = Vec::new();
    let mut lines = normalized.lines().peekable();
    let mut containers = Vec::<Container>::new();

    while let Some(&line) = lines.peek() {
        let trimmed = line.trim();

        if trimmed.is_empty() {
            lines.next();
            continue;
        }

        // 1. Details / Summary blocks
        if trimmed.starts_with("<details") {
            lines.next();
            let mut summary = "Details".to_owned();
            let mut inner_text = String::new();
            let mut found_closing = false;

            for next_line in lines.by_ref() {
                let next_trim = next_line.trim();
                if next_trim.starts_with("<summary") {
                    let mut s = next_trim.trim_start_matches("<summary").to_owned();
                    if let Some(pos) = s.find('>') {
                        s = s[pos + 1..].to_owned();
                    }
                    if let Some(pos) = s.find("</summary>") {
                        s.truncate(pos);
                    }
                    summary = decode_html_entities(s.trim()).into_owned();
                } else if next_trim.contains("</details>") {
                    let before = next_trim.split("</details>").next().unwrap_or_default();
                    if !before.trim().is_empty() {
                        inner_text.push_str(before);
                        inner_text.push('\n');
                    }
                    found_closing = true;
                    break;
                } else {
                    inner_text.push_str(next_line);
                    inner_text.push('\n');
                }
            }
            let content = if found_closing {
                parse(&inner_text)
            } else {
                Vec::new()
            };
            blocks.push(Block::Collapsible { summary, content });
            continue;
        }

        // 2. Iframe video embeds
        if trimmed.contains("<iframe") {
            lines.next();
            let mut iframe_snippet = line.to_owned();
            while !iframe_snippet.contains("</iframe>") && !iframe_snippet.contains("/>") {
                if let Some(next_l) = lines.next() {
                    iframe_snippet.push(' ');
                    iframe_snippet.push_str(next_l);
                } else {
                    break;
                }
            }
            if let Some((url, title)) = parse_iframe_video(&iframe_snippet) {
                blocks.push(Block::Video { url, title });
            }
            continue;
        }

        // 4. Fenced code blocks
        if trimmed.starts_with("```") {
            lines.next();
            let language = trimmed.trim_start_matches('`').trim();
            let language = (!language.is_empty()).then(|| language.to_owned());
            let mut code = String::new();
            for next_line in lines.by_ref() {
                if next_line.trim().starts_with("```") {
                    break;
                }
                code.push_str(next_line);
                code.push('\n');
            }
            blocks.push(Block::Code { language, code: code.trim_end().to_owned() });
            continue;
        }

        // 5. Pre / Code HTML blocks
        if trimmed.starts_with("<pre>") {
            lines.next();
            let mut code = trimmed.trim_start_matches("<pre>").to_owned();
            if code.starts_with("<code>") {
                code = code.trim_start_matches("<code>").to_owned();
            }
            let mut full_code = String::new();
            let mut piece = code.as_str();
            loop {
                if let Some((before, _)) = piece.split_once("</pre>") {
                    full_code.push_str(before.strip_suffix("</code>").unwrap_or(before));
                    break;
                }
                full_code.push_str(piece);
                full_code.push('\n');
                let Some(next) = lines.next() else { break };
                piece = next;
            }
            blocks.push(Block::Code {
                language: None,
                code: decode_html_entities(full_code.trim_end()).into_owned(),
            });
            continue;
        }

        // 6. Horizontal rule
        if is_horizontal_rule(trimmed) {
            lines.next();
            blocks.push(Block::Separator);
            continue;
        }

        // 7. Tables
        if trimmed.starts_with('|') && trimmed.ends_with('|') && trimmed.contains('|') {
            let mut table_lines = Vec::new();
            while let Some(&tbl_line) = lines.peek() {
                let tbl_trim = tbl_line.trim();
                if tbl_trim.starts_with('|') && tbl_trim.contains('|') {
                    table_lines.push(tbl_trim);
                    lines.next();
                } else {
                    break;
                }
            }
            if let Some(table) = parse_markdown_table(&table_lines) {
                blocks.push(table);
                continue;
            }
        }

        // 8. Markdown headings: #, ##, ###, ####, #####, ######
        if trimmed.starts_with('#') {
            let hash_count = trimmed.chars().take_while(|&c| c == '#').count();
            if hash_count <= 6 {
                let rest = trimmed[hash_count..].trim();
                lines.next();
                blocks.push(Block::Heading {
                    level: hash_count as u8,
                    alignment: Alignment::Left,
                    spans: parse_inline(rest),
                });
                continue;
            }
        }

        // 9. HTML headings: <h1>..<h6>
        if let Some(level) = html_heading_level(trimmed) {
            lines.next();
            blocks.push(Block::Heading {
                level,
                alignment: paragraph_alignment(trimmed, &containers),
                spans: parse_in_context(trimmed, &mut containers),
            });
            continue;
        }

        // 10. Blockquote: >
        if trimmed.starts_with('>') {
            let mut quote_lines = Vec::new();
            while let Some(&q_line) = lines.peek() {
                let q_trim = q_line.trim();
                if q_trim.starts_with('>') {
                    let text = q_trim.trim_start_matches('>').trim();
                    quote_lines.push(parse_inline(text));
                    lines.next();
                } else {
                    break;
                }
            }
            blocks.push(Block::Quote { lines: quote_lines });
            continue;
        }

        // 11. List items: - , * , + , or 1.
        if is_list_item(trimmed) {
            let ordered = is_ordered_list_item(trimmed);
            let mut items = Vec::new();
            while let Some(&l_line) = lines.peek() {
                let l_trim = l_line.trim();
                if (ordered && is_ordered_list_item(l_trim)) || (!ordered && is_unordered_list_item(l_trim)) {
                    let content = strip_list_prefix(l_trim);
                    items.push(parse_inline(&content));
                    lines.next();
                } else {
                    break;
                }
            }
            blocks.push(Block::List { ordered, items });
            continue;
        }

        // List tags are separated during normalization, including compact
        // provider HTML where the next image immediately follows </ul>.
        if is_tag_start(trimmed, "ul") || is_tag_start(trimmed, "ol") {
            let ordered = is_tag_start(trimmed, "ol");
            let close_tag = if ordered { "</ol>" } else { "</ul>" };
            lines.next();
            let mut items = Vec::new();
            let mut item = String::new();
            for line in lines.by_ref() {
                let line = line.trim();
                if line.eq_ignore_ascii_case(close_tag) {
                    break;
                }
                if is_tag_start(line, "li") && !item.is_empty() {
                    items.push(parse_inline(&item));
                    item.clear();
                }
                if !line.is_empty() && (!item.is_empty() || is_tag_start(line, "li")) {
                    if !item.is_empty() {
                        item.push(' ');
                    }
                    item.push_str(line);
                }
            }
            if !item.is_empty() {
                items.push(parse_inline(&item));
            }
            if !items.is_empty() {
                blocks.push(Block::List { ordered, items });
            }
            continue;
        }

        // 13. General paragraph
        lines.next();
        // A standalone Markdown image can have a multi-line description (FTB).
        // Only advance the real iterator once a complete image has been parsed.
        let mut joined = String::new();
        let mut trimmed = trimmed;
        if trimmed.starts_with("![") && !trimmed.contains(']') {
            let mut rest = lines.clone();
            joined.push_str(trimmed);
            while let Some(next) = rest.next() {
                let next = next.trim();
                if next.is_empty() || next.starts_with("![") {
                    break;
                }
                joined.push(' ');
                joined.push_str(next);
                if next.contains(']') {
                    if parse_md_image(&joined).is_some() {
                        trimmed = &joined;
                        lines = rest;
                    }
                    break;
                }
            }
        }
        let alignment = paragraph_alignment(trimmed, &containers);
        let spans = parse_in_context(trimmed, &mut containers);
        let mut content = spans.iter().filter(|span| !matches!(span,
            InlineSpan::Text(text) | InlineSpan::Styled { text, .. } | InlineSpan::Link { text, .. } if text.trim().is_empty()
        ));
        if let (Some(InlineSpan::Image { url, alt, link_url, dimensions }), None) =
            (content.next(), content.next())
        {
            blocks.push(Block::Image {
                url: url.clone(), alt: alt.clone(), link_url: link_url.clone(), alignment, dimensions: *dimensions,
            });
        } else if !spans.is_empty() {
            blocks.push(Block::Paragraph { spans, alignment });
        }
    }

    blocks
}

fn paragraph_alignment(mut text: &str, containers: &[Container]) -> Alignment {
    let mut placement = containers.last().map(|parent| parent.alignment);
    while let Some(tag) = text.trim_start().strip_prefix('<') {
        let Some(end) = tag_end(tag) else { break };
        let name = tag_name(&tag[..end]).to_ascii_lowercase();
        if name == "center" {
            placement = Some(Alignment::Center);
        } else if matches!(name.as_str(), "p" | "div" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "img") {
            let tag = &tag[..end];
            if let Some(align) = alignment(tag) {
                placement = Some(align);
            } else if let Some(style) = extract_html_attribute(tag, "style") {
                let style: String = style.to_ascii_lowercase().chars().filter(|ch| !ch.is_whitespace()).collect();
                let properties: Vec<_> = style.split(';').collect();
                if properties.contains(&"margin:auto")
                    || properties.contains(&"margin-left:auto") && properties.contains(&"margin-right:auto")
                {
                    placement = Some(Alignment::Center);
                }
            }
        }
        text = &tag[end + 1..];
    }
    placement.unwrap_or_default()
}

fn tag_name(tag: &str) -> &str {
    tag.split_ascii_whitespace().next().unwrap_or_default().trim_end_matches('/')
}

fn tag_end(text: &str) -> Option<usize> {
    let mut quote = None;
    for (index, byte) in text.bytes().enumerate() {
        match quote {
            Some(ending) if byte == ending => quote = None,
            Some(_) => {}
            None if matches!(byte, b'\'' | b'"') => quote = Some(byte),
            None if byte == b'>' => return Some(index),
            None if byte == b'<' => return None,
            None => {}
        }
    }
    None
}

fn normalize_html_input(input: &str) -> String {
    let normalized = input.replace("\r\n", "\n").replace('\r', "\n");
    if !normalized.contains('<') { return normalized; }
    let mut out = String::with_capacity(normalized.len());
    let mut remaining = normalized.as_str();
    let mut in_pre = false;
    while !remaining.is_empty() {
        // Keep fenced Markdown code and inline literals out of HTML processing.
        let starts_line = out.is_empty() || out.ends_with('\n');
        if starts_line && remaining.trim_start_matches([' ', '\t']).starts_with("```") {
            let first_line = remaining.find('\n').map_or(remaining.len(), |index| index + 1);
            let mut end = first_line;
            for line in remaining[first_line..].split_inclusive('\n') {
                end += line.len();
                if line.trim_start().starts_with("```") { break; }
            }
            out.push_str(&remaining[..end]);
            remaining = &remaining[end..];
            continue;
        }
        let offset = remaining.find(['<', '`', '\n']).unwrap_or(remaining.len());
        out.push_str(&remaining[..offset]);
        remaining = &remaining[offset..];
        let Some(first) = remaining.as_bytes().first() else { break };
        if *first == b'`' && let Some((_, length)) = parse_enclosed(remaining, "`", "`") {
            out.push_str(&remaining[..length]);
            remaining = &remaining[length..];
            continue;
        }
        let Some(end) = remaining.strip_prefix('<').and_then(tag_end) else {
            out.push(*first as char);
            remaining = &remaining[1..];
            continue;
        };
        let tag = &remaining[1..end + 1];
        let name = tag_name(tag.trim_start_matches('/')).to_ascii_lowercase();
        let closing = tag.starts_with('/');
        let start = &remaining[..end + 2];
        remaining = &remaining[end + 2..];
        if name == "pre" {
            in_pre = !closing;
        }
        if in_pre {
            out.push_str(start);
            continue;
        }
        let list = matches!(name.as_str(), "ul" | "ol");
        if (list || name == "li" && !closing) && !out.is_empty() && !out.ends_with('\n') {
            out.push('\n');
        }
        out.push_str(&start.replace('\n', " "));
        if list {
            out.push('\n');
            continue;
        }
        // Provider descriptions often place sibling paragraphs on one line.
        let next = remaining.trim_start_matches([' ', '\t']);
        if closing && matches!(name.as_str(), "p" | "div" | "center" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6")
            && next.strip_prefix('<').and_then(|tag| tag_end(tag).map(|end| tag_name(&tag[..end])))
                .is_some_and(|tag| matches!(tag.to_ascii_lowercase().as_str(), "p" | "div" | "center" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6"))
        {
            out.push('\n');
        }
    }
    collapse_html_blocks(&out)
}

fn collapse_html_blocks(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut lines = input.lines().peekable();
    let mut in_code_block = false;

    while let Some(&line) = lines.peek() {
        let trimmed = line.trim();

        if trimmed.starts_with("```") {
            in_code_block = !in_code_block;
            out.push_str(line);
            out.push('\n');
            lines.next();
            continue;
        }

        if in_code_block || trimmed.starts_with("<pre") {
            out.push_str(line);
            out.push('\n');
            lines.next();
            continue;
        }

        let lower = trimmed.to_ascii_lowercase();

        // Check if this line opens an unclosed container tag that spans multiple lines
        let opens_a = find_tag_pos(&lower, "a").is_some() && !lower.contains("</a>");
        let opens_container = [("p", "</p>"), ("center", "</center>"), ("div", "</div>")]
            .into_iter()
            .find(|&(name, closing)| is_tag_start(&lower, name) && !lower.contains(closing));
        if opens_a || opens_container.is_some() {
            let mut combined = line.to_owned();
            lines.next();

            let (container, target_close) = if opens_a {
                ("a", "</a>")
            } else {
                opens_container.expect("unclosed HTML container")
            };

            while let Some(&next_l) = lines.peek() {
                let next_trim = next_l.trim();
                let next_lower = next_trim.to_ascii_lowercase();

                if (!opens_a && next_trim.is_empty())
                    || next_trim.starts_with("```")
                    || next_trim.starts_with("<pre")
                    || next_trim.starts_with('#')
                    || next_trim.starts_with("- ")
                    || next_trim.starts_with("* ")
                    || next_trim.starts_with("<h")
                    || is_tag_start(&next_lower, "ul") || is_tag_start(&next_lower, "ol")
                    || (!opens_a && is_tag_start(&next_lower, "p"))
                    || (container == "p" && is_tag_start(&next_lower, "div"))
                {
                    break;
                }

                combined.push(' ');
                combined.push_str(next_trim);
                lines.next();

                if next_lower.contains(target_close) {
                    break;
                }
            }

            out.push_str(&combined);
            out.push('\n');
            continue;
        }

        out.push_str(line);
        out.push('\n');
        lines.next();
    }

    out
}

fn is_tag_start(sub: &str, tag_name: &str) -> bool {
    let lower = sub.to_ascii_lowercase();
    let prefix = format!("<{tag_name}");
    if !lower.starts_with(&prefix) {
        return false;
    }
    let rest = &lower[prefix.len()..];
    rest.starts_with(' ')
        || rest.starts_with('\t')
        || rest.starts_with('\n')
        || rest.starts_with('\r')
        || rest.starts_with('>')
        || rest.starts_with('/')
}

fn find_tag_pos(lower: &str, tag_name: &str) -> Option<usize> {
    let prefix = format!("<{tag_name}");
    let mut search_from = 0;
    while let Some(pos) = lower[search_from..].find(&prefix) {
        let abs_pos = search_from + pos;
        let rest = &lower[abs_pos + prefix.len()..];
        if rest.starts_with(' ')
            || rest.starts_with('\t')
            || rest.starts_with('\n')
            || rest.starts_with('\r')
            || rest.starts_with('>')
            || rest.starts_with('/')
        {
            return Some(abs_pos);
        }
        search_from = abs_pos + prefix.len();
    }
    None
}

fn is_horizontal_rule(s: &str) -> bool {
    let lower = s.to_ascii_lowercase();
    if lower == "<hr>" || lower == "<hr/>" || lower == "<hr />" {
        return true;
    }
    let s_clean: String = s.chars().filter(|c| !c.is_whitespace()).collect();
    (s_clean.len() >= 3 && s_clean.chars().all(|c| c == '-'))
        || (s_clean.len() >= 3 && s_clean.chars().all(|c| c == '*'))
        || (s_clean.len() >= 3 && s_clean.chars().all(|c| c == '_'))
}

fn is_list_item(s: &str) -> bool {
    is_unordered_list_item(s) || is_ordered_list_item(s)
}

fn is_unordered_list_item(s: &str) -> bool {
    s.starts_with("- ") || s.starts_with("* ") || s.starts_with("+ ")
}

fn is_ordered_list_item(s: &str) -> bool {
    let mut parts = s.splitn(2, '.');
    if let (Some(num), Some(rest)) = (parts.next(), parts.next()) {
        num.chars().all(|c| c.is_ascii_digit()) && rest.starts_with(' ')
    } else {
        false
    }
}

fn strip_list_prefix(s: &str) -> String {
    if is_unordered_list_item(s) {
        let content = &s[2..];
        if let Some(stripped) = content.strip_prefix("[ ] ") {
            format!("☐ {stripped}")
        } else if let Some(stripped) = content.strip_prefix("[x] ").or_else(|| content.strip_prefix("[X] ")) {
            format!("☑ {stripped}")
        } else {
            content.to_owned()
        }
    } else if is_ordered_list_item(s) {
        if let Some(pos) = s.find(". ") {
            s[pos + 2..].to_owned()
        } else {
            s.to_owned()
        }
    } else {
        s.to_owned()
    }
}

fn html_heading_level(line: &str) -> Option<u8> {
    let tag = line.strip_prefix('<')?;
    let name = tag_name(tag.get(..tag_end(tag)?)?);
    let level = name.strip_prefix(['h', 'H'])?;
    let [digit @ b'1'..=b'6'] = level.as_bytes() else { return None };
    Some(*digit - b'0')
}

fn parse_iframe_video(snippet: &str) -> Option<(String, String)> {
    let src = extract_html_attribute(snippet, "src")?;
    let title = extract_html_attribute(snippet, "title")
        .unwrap_or_else(|| "Watch Video".to_owned());
    let url = if src.contains("youtube.com/embed/") {
        let vid = src.split("youtube.com/embed/").nth(1)?
            .split('?').next()?
            .split('&').next()?;
        format!("https://www.youtube.com/watch?v={vid}")
    } else if src.starts_with("//") {
        format!("https:{src}")
    } else {
        src
    };
    Some((url, title))
}

pub(super) fn extract_html_attribute(tag: &str, attr: &str) -> Option<String> {
    let tag = tag.strip_prefix('<').unwrap_or(tag);
    let mut rest = tag.get(tag_name(tag).len()..)?.trim_start();
    while !rest.is_empty() && !rest.starts_with(['>', '/']) {
        let name_end = rest.find(|ch: char| ch.is_whitespace() || matches!(ch, '=' | '>')).unwrap_or(rest.len());
        let (name, after_name) = rest.split_at(name_end);
        let after_name = after_name.trim_start();
        if let Some(value) = after_name.strip_prefix('=') {
            let value = value.trim_start();
            let parsed = if let Some(quote @ ('\'' | '"')) = value.chars().next() {
                let value = &value[quote.len_utf8()..];
                let end = value.find(quote)?;
                (&value[..end], &value[end + quote.len_utf8()..])
            } else {
                let end = value.find(|ch: char| ch.is_whitespace() || ch == '>').unwrap_or(value.len());
                value.split_at(end)
            };
            if name.eq_ignore_ascii_case(attr) {
                return Some(parsed.0.to_owned());
            }
            rest = parsed.1.trim_start();
        } else {
            rest = after_name;
        }
    }
    None
}

fn url_decode(s: &str) -> String {
    let mut result = Vec::new();
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(byte) = u8::from_str_radix(std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or(""), 16) {
                result.push(byte);
                i += 3;
                continue;
            }
        } else if bytes[i] == b'+' {
            result.push(b' ');
            i += 1;
            continue;
        }
        result.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&result).into_owned()
}

pub(super) fn extract_clean_url(s: String) -> Option<String> {
    let mut clean: String = s.chars().filter(|c| !c.is_whitespace()).collect();
    if clean.is_empty() {
        return None;
    }

    // CurseForge and external redirectors: /linkout?remoteUrl=... or ?remoteUrl=...
    if let Some(pos) = clean.find("remoteUrl=") {
        let param_val = &clean[pos + "remoteUrl=".len()..];
        let end = param_val.find('&').unwrap_or(param_val.len());
        let target = &param_val[..end];
        let mut decoded = target.to_owned();
        for _ in 0..3 {
            if decoded.contains('%') {
                decoded = url_decode(&decoded);
            } else {
                break;
            }
        }
        clean = decoded;
    }

    if clean.starts_with("//") {
        return Some(format!("https:{clean}"));
    }

    if clean.starts_with("http://") || clean.starts_with("https://") {
        Some(clean)
    } else {
        None
    }
}

fn parse_markdown_table(lines: &[&str]) -> Option<Block> {
    if lines.len() < 2 {
        return None;
    }
    let parse_row = |row: &str| -> Vec<Vec<InlineSpan>> {
        row.trim_matches('|')
            .split('|')
            .map(|cell| parse_inline(cell.trim()))
            .collect()
    };
    let headers = parse_row(lines[0]);
    let delimiter_line = lines[1];
    let is_valid_delimiter = delimiter_line.trim_matches('|').split('|').all(|cell| {
        let c = cell.trim();
        !c.is_empty() && c.chars().all(|ch| ch == '-' || ch == ':')
    });
    if !is_valid_delimiter {
        return None;
    }
    let mut rows = Vec::new();
    for line in &lines[2..] {
        rows.push(parse_row(line));
    }
    Some(Block::Table { headers, rows })
}

pub fn parse_inline(input: &str) -> Vec<InlineSpan> {
    parse_in_context(input, &mut Vec::new())
}

fn parse_in_context(input: &str, containers: &mut Vec<Container>) -> Vec<InlineSpan> {
    if containers.is_empty() && !input.contains('<') {
        return parse_markdown(input);
    }

    let mut spans = Vec::new();
    let mut style = containers.last().map(|parent| parent.style.clone()).unwrap_or_default();
    let mut link: Option<Arc<str>> = None;
    let mut stack: Vec<(String, InlineStyle, Option<Arc<str>>)> = Vec::new();
    let mut remaining = input;
    while let Some(offset) = remaining.find(['<', '`']) {
        let (before, token) = remaining.split_at(offset);
        if token.starts_with('`') {
            if let Some((code, length)) = parse_enclosed(token, "`", "`") {
                push_text(&mut spans, before, &style, link.as_deref());
                let mut code_style = style.clone();
                code_style.code = true;
                push_text(&mut spans, &code, &code_style, link.as_deref());
                remaining = &token[length..];
            } else {
                push_text(&mut spans, &remaining[..offset + 1], &style, link.as_deref());
                remaining = &token[1..];
            }
            continue;
        }
        if let Some(end) = token.strip_prefix("<!--").and_then(|s| s.find("-->")) {
            push_text(&mut spans, before, &style, link.as_deref());
            remaining = &token[end + 7..];
            continue;
        }

        let Some(end) = tag_end(&token[1..]) else {
            push_text(&mut spans, &remaining[..offset + 1], &style, link.as_deref());
            remaining = &token[1..];
            continue;
        };
        let tag = &token[1..end + 1];
        let name = tag_name(tag.trim_start_matches('/')).to_ascii_lowercase();
        let full_tag = &token[..end + 2];
        push_text(&mut spans, before, &style, link.as_deref());
        remaining = &token[end + 2..];

        if name == "br" && !tag.starts_with('/') {
            push_text(&mut spans, "\n", &style, link.as_deref());
        } else if !matches!(name.as_str(), "p" | "div" | "span" | "font" | "center" | "a" | "img" | "li"
            | "strong" | "b" | "em" | "i" | "u" | "s" | "strike" | "del" | "code" | "tt"
            | "h1" | "h2" | "h3" | "h4" | "h5" | "h6")
        {
            push_text(&mut spans, full_tag, &style, link.as_deref());
        } else if tag.starts_with('/') {
            if matches!(name.as_str(), "center" | "div")
                && let Some(index) = containers.iter().rposition(|parent| parent.name == name)
            {
                containers.truncate(index);
                style = containers.last().map(|parent| parent.style.clone()).unwrap_or_default();
            }
            if let Some(index) = stack.iter().rposition(|(open, _, _)| *open == name) {
                let (_, previous, previous_link) = stack.remove(index);
                stack.truncate(index);
                style = previous;
                link = previous_link;
            }
        } else if name == "img" {
            spans.extend(parse_html_image(tag, link.as_deref()));
        } else if !tag.ends_with('/') && stack.len() < 64 {
            stack.push((name.clone(), style.clone(), link.clone()));
            style.apply_tag(&name, tag);
            if matches!(name.as_str(), "center" | "div") && containers.len() < 64 {
                containers.push(Container {
                    alignment: paragraph_alignment(full_tag, containers),
                    style: style.clone(),
                    name: name.clone(),
                });
            }
            if name == "a" {
                link = extract_html_attribute(tag, "href")
                    .and_then(|url| extract_clean_url(decode_html_entities(&url).into_owned()))
                    .map(Arc::from);
            }
        }
    }
    push_text(&mut spans, remaining, &style, link.as_deref());
    spans
}

fn push_text(spans: &mut Vec<InlineSpan>, input: &str, style: &InlineStyle, link: Option<&str>) {
    if input.is_empty() { return; }
    let content = if let Some(url) = link {
        vec![InlineSpan::Link { text: decode_html_entities(input).into_owned(), url: url.to_owned() }]
    } else if style.code {
        vec![InlineSpan::Code(decode_html_entities(input).into_owned())]
    } else {
        parse_markdown(input)
    };
    for span in content {
        if *style == InlineStyle::default() {
            spans.push(span);
            continue;
        }
        let mut styled = style.clone();
        let (text, url) = match span {
            InlineSpan::Text(text) => (text, None),
            InlineSpan::Bold(text) => { styled.bold = true; (text, None) }
            InlineSpan::Italic(text) => { styled.italic = true; (text, None) }
            InlineSpan::BoldItalic(text) => { styled.bold = true; styled.italic = true; (text, None) }
            InlineSpan::Code(text) => { styled.code = true; (text, None) }
            InlineSpan::Link { text, url } => (text, Some(url)),
            other => { spans.push(other); continue; }
        };
        spans.push(InlineSpan::Styled { text, url, style: Box::new(styled) });
    }
}

fn parse_markdown(clean: &str) -> Vec<InlineSpan> {
    let mut spans = Vec::new();
    let chars: Vec<(usize, char)> = clean.char_indices().collect();
    let mut i = 0;
    let mut buf = String::new();

    let flush_buf = |spans: &mut Vec<InlineSpan>, buf: &mut String| {
        if !buf.is_empty() {
            let decoded = decode_html_entities(buf);
            if !decoded.is_empty() {
                split_and_push_text(spans, &decoded);
            }
            buf.clear();
        }
    };

    while i < chars.len() {
        let (byte_idx, ch) = chars[i];
        let sub = &clean[byte_idx..];

        // 0. Markdown Linked Image [![alt](img_url)](link_url)
        if ch == '['
            && sub.len() > 1
            && sub[1..].trim_start().starts_with("![")
            && let Some((span, len)) = parse_md_linked_image(sub)
        {
            flush_buf(&mut spans, &mut buf);
            spans.push(span);
            advance_bytes(&chars, &mut i, byte_idx + len);
            continue;
        }

        // 1. Markdown Image ![alt](url)
        if ch == '!'
            && sub.starts_with("![")
            && let Some((span, len)) = parse_md_image(sub)
        {
            flush_buf(&mut spans, &mut buf);
            spans.push(span);
            advance_bytes(&chars, &mut i, byte_idx + len);
            continue;
        }

        // 2. Markdown Link [text](url)
        if ch == '['
            && let Some((span, len)) = parse_md_link(sub)
        {
            flush_buf(&mut spans, &mut buf);
            spans.push(span);
            advance_bytes(&chars, &mut i, byte_idx + len);
            continue;
        }

        // 3. Bold + Italic: ***text***
        if ch == '*'
            && sub.starts_with("***")
            && let Some((text, len)) = parse_enclosed(sub, "***", "***")
        {
            flush_buf(&mut spans, &mut buf);
            spans.push(InlineSpan::BoldItalic(decode_html_entities(&text).into_owned()));
            advance_bytes(&chars, &mut i, byte_idx + len);
            continue;
        }

        // 4. Bold: **text**
        if ch == '*'
            && sub.starts_with("**")
            && let Some((text, len)) = parse_enclosed(sub, "**", "**")
        {
            flush_buf(&mut spans, &mut buf);
            push_bold_spans(&mut spans, &text);
            advance_bytes(&chars, &mut i, byte_idx + len);
            continue;
        }
        // 5. Italic: *text*
        if ch == '*'
            && !sub.starts_with("**")
            && let Some((text, len)) = parse_enclosed(sub, "*", "*")
        {
            flush_buf(&mut spans, &mut buf);
            push_italic_spans(&mut spans, &text);
            advance_bytes(&chars, &mut i, byte_idx + len);
            continue;
        }
        // 6. Inline code
        if ch == '`'
            && let Some((text, len)) = parse_enclosed(sub, "`", "`")
        {
            flush_buf(&mut spans, &mut buf);
            spans.push(InlineSpan::Code(decode_html_entities(&text).into_owned()));
            advance_bytes(&chars, &mut i, byte_idx + len);
            continue;
        }
        buf.push(ch);
        i += 1;
    }

    flush_buf(&mut spans, &mut buf);
    spans
}

fn advance_bytes(chars: &[(usize, char)], i: &mut usize, target_byte: usize) {
    while *i < chars.len() && chars[*i].0 < target_byte {
        *i += 1;
    }
}

fn split_and_push_text(spans: &mut Vec<InlineSpan>, text: &str) {
    let mut remaining = text;
    while let Some(http_pos) = remaining.find("http://").or_else(|| remaining.find("https://")) {
        let before = &remaining[..http_pos];
        if !before.is_empty() {
            spans.push(InlineSpan::Text(before.to_owned()));
        }
        let url_part = &remaining[http_pos..];
        let end_pos = url_part.find(|c: char| c.is_whitespace() || c == '<' || c == '>' || c == ')' || c == ']')
            .unwrap_or(url_part.len());
        let url = &url_part[..end_pos];
        spans.push(InlineSpan::Link {
            text: url.to_owned(),
            url: url.to_owned(),
        });
        remaining = &url_part[end_pos..];
    }
    if !remaining.is_empty() {
        spans.push(InlineSpan::Text(remaining.to_owned()));
    }
}

fn parse_enclosed(s: &str, open: &str, close: &str) -> Option<(String, usize)> {
    if !s.starts_with(open) {
        return None;
    }
    let rest = &s[open.len()..];
    let end = rest.find(close)?;
    let content = &rest[..end];
    if content.is_empty() {
        return None;
    }
    let total_len = open.len() + end + close.len();
    Some((content.to_owned(), total_len))
}

fn push_bold_spans(spans: &mut Vec<InlineSpan>, text: &str) {
    if !text.contains('<') && !text.contains('*') && !text.contains('[') {
        spans.push(InlineSpan::Bold(decode_html_entities(text).into_owned()));
        return;
    }
    let inner = parse_markdown(text);
    for span in inner {
        match span {
            InlineSpan::Text(t) => spans.push(InlineSpan::Bold(t)),
            InlineSpan::Italic(t) => spans.push(InlineSpan::BoldItalic(t)),
            InlineSpan::Bold(t) => spans.push(InlineSpan::Bold(t)),
            InlineSpan::BoldItalic(t) => spans.push(InlineSpan::BoldItalic(t)),
            InlineSpan::Code(c) => spans.push(InlineSpan::Code(c)),
            InlineSpan::Link { text, url } => spans.push(InlineSpan::Link { text, url }),
            other => spans.push(other),
        }
    }
}

fn push_italic_spans(spans: &mut Vec<InlineSpan>, text: &str) {
    if !text.contains('<') && !text.contains('*') && !text.contains('[') {
        spans.push(InlineSpan::Italic(decode_html_entities(text).into_owned()));
        return;
    }
    let inner = parse_markdown(text);
    for span in inner {
        match span {
            InlineSpan::Text(t) => spans.push(InlineSpan::Italic(t)),
            InlineSpan::Bold(t) => spans.push(InlineSpan::BoldItalic(t)),
            InlineSpan::Italic(t) => spans.push(InlineSpan::Italic(t)),
            InlineSpan::BoldItalic(t) => spans.push(InlineSpan::BoldItalic(t)),
            InlineSpan::Code(c) => spans.push(InlineSpan::Code(c)),
            InlineSpan::Link { text, url } => spans.push(InlineSpan::Link { text, url }),
            other => spans.push(other),
        }
    }
}

fn parse_md_linked_image(s: &str) -> Option<(InlineSpan, usize)> {
    if !s.starts_with('[') {
        return None;
    }
    let after_bracket = &s[1..];
    let trimmed_inner = after_bracket.trim_start();
    let lead_spaces = after_bracket.len() - trimmed_inner.len();
    if !trimmed_inner.starts_with("![") {
        return None;
    }
    let (img_span, img_len) = parse_md_image(trimmed_inner)?;
    let (alt, img_url) = match img_span {
        InlineSpan::Image { alt, url, .. } => (alt, url),
        _ => return None,
    };
    let rest = &trimmed_inner[img_len..];
    let trimmed_rest = rest.trim_start();
    if !trimmed_rest.starts_with(']') {
        return None;
    }
    let after_close_b = &trimmed_rest[1..];
    let trimmed_after_close = after_close_b.trim_start();
    if !trimmed_after_close.starts_with('(') {
        return None;
    }
    let after_link_open = &trimmed_after_close[1..];
    let close_paren = after_link_open.find(')')?;
    let raw_link = after_link_open[..close_paren].trim();
    let link_url = extract_clean_url(raw_link.to_owned()).unwrap_or_else(|| raw_link.to_owned());
    let bytes_consumed = 1
        + lead_spaces
        + img_len
        + (rest.len() - trimmed_rest.len())
        + 1
        + (after_close_b.len() - trimmed_after_close.len())
        + 1
        + close_paren
        + 1;
    Some((
        InlineSpan::Image {
            alt,
            url: img_url,
            link_url: Some(link_url),
            dimensions: ImageDimensions::default(),
        },
        bytes_consumed,
    ))
}

fn parse_md_link(s: &str) -> Option<(InlineSpan, usize)> {
    if !s.starts_with('[') || (s.len() > 1 && s[1..].trim_start().starts_with("![")) {
        return None;
    }
    let close_bracket = s.find(']')?;
    let text = &s[1..close_bracket];
    let after = &s[close_bracket + 1..];
    let trimmed_after = after.trim_start();
    let spaces_len = after.len() - trimmed_after.len();
    if !trimmed_after.starts_with('(') {
        return None;
    }
    let close_paren = trimmed_after.find(')')?;
    let raw_url = trimmed_after[1..close_paren].trim();
    let clean_url = extract_clean_url(raw_url.to_owned()).unwrap_or_else(|| raw_url.to_owned());
    let total_len = close_bracket + 1 + spaces_len + close_paren + 1;
    Some((
        InlineSpan::Link {
            text: decode_html_entities(text).into_owned(),
            url: clean_url,
        },
        total_len,
    ))
}

fn parse_md_image(s: &str) -> Option<(InlineSpan, usize)> {
    if !s.starts_with("![") {
        return None;
    }
    let close_bracket = s.find(']')?;
    let alt = &s[2..close_bracket];
    let after = &s[close_bracket + 1..];
    let trimmed_after = after.trim_start();
    let spaces_len = after.len() - trimmed_after.len();
    if !trimmed_after.starts_with('(') {
        return None;
    }
    let close_paren = trimmed_after.find(')')?;
    let raw_url = trimmed_after[1..close_paren].trim();
    let clean_url = extract_clean_url(raw_url.to_owned()).unwrap_or_else(|| raw_url.to_owned());
    let total_len = close_bracket + 1 + spaces_len + close_paren + 1;
    Some((
        InlineSpan::Image {
            alt: decode_html_entities(alt).into_owned(),
            url: clean_url,
            link_url: None,
            dimensions: ImageDimensions::default(),
        },
        total_len,
    ))
}

fn parse_html_image(tag: &str, link: Option<&str>) -> Option<InlineSpan> {
    let url = extract_clean_url(decode_html_entities(&extract_html_attribute(tag, "src")?).into_owned())?;
    let alt = extract_html_attribute(tag, "alt")
        .map(|text| decode_html_entities(&text).into_owned())
        .unwrap_or_default();
    let dimension = |name| {
        let value = extract_html_attribute(tag, name)?;
        let value = value.trim();
        let value = value.strip_suffix("px").unwrap_or(value).trim().parse::<f32>().ok()?;
        (value.is_finite() && value > 0.0).then(|| value.min(super::MAX_RASTER_INPUT_SIDE as f32))
    };
    Some(InlineSpan::Image {
        url,
        alt,
        link_url: link.map(str::to_owned),
        dimensions: ImageDimensions { width: dimension("width"), height: dimension("height") },
    })
}

pub fn decode_html_entities(s: &str) -> std::borrow::Cow<'_, str> {
    if !s.contains('&') {
        return std::borrow::Cow::Borrowed(s);
    }

    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();

    while let Some(c) = chars.next() {
        if c == '&' {
            let mut entity = String::new();
            let mut found_semi = false;
            while let Some(&next) = chars.peek() {
                if next == ';' {
                    chars.next();
                    found_semi = true;
                    break;
                } else if next.is_alphanumeric() || next == '#' {
                    entity.push(next);
                    chars.next();
                    if entity.len() > 10 {
                        break;
                    }
                } else {
                    break;
                }
            }

            if found_semi {
                match entity.as_str() {
                    "amp" => out.push('&'),
                    "lt" => out.push('<'),
                    "gt" => out.push('>'),
                    "quot" => out.push('"'),
                    "apos" | "#39" => out.push('\''),
                    "nbsp" => out.push(' '),
                    "copy" => out.push('©'),
                    "reg" => out.push('®'),
                    "trade" => out.push('™'),
                    "deg" => out.push('°'),
                    "plusmn" => out.push('±'),
                    "times" => out.push('×'),
                    "divide" => out.push('÷'),
                    "bull" => out.push('•'),
                    "hellip" => out.push('…'),
                    "mdash" => out.push('—'),
                    "ndash" => out.push('–'),
                    "lsquo" => out.push('‘'),
                    "rsquo" => out.push('’'),
                    "ldquo" => out.push('“'),
                    "rdquo" => out.push('”'),
                    "laquo" => out.push('«'),
                    "raquo" => out.push('»'),
                    // Accents
                    "eacute" => out.push('é'),
                    "Eacute" => out.push('É'),
                    "egrave" => out.push('è'),
                    "Egrave" => out.push('È'),
                    "ecirc" => out.push('ê'),
                    "Ecirc" => out.push('Ê'),
                    "euml" => out.push('ë'),
                    "Euml" => out.push('Ë'),
                    "aacute" => out.push('á'),
                    "Aacute" => out.push('Á'),
                    "agrave" => out.push('à'),
                    "Agrave" => out.push('À'),
                    "acirc" => out.push('â'),
                    "Acirc" => out.push('Â'),
                    "atilde" => out.push('ã'),
                    "Atilde" => out.push('Ã'),
                    "auml" => out.push('ä'),
                    "Auml" => out.push('Ä'),
                    "aring" => out.push('å'),
                    "Aring" => out.push('Å'),
                    "iacute" => out.push('í'),
                    "Iacute" => out.push('Í'),
                    "igrave" => out.push('ì'),
                    "Igrave" => out.push('Ì'),
                    "icirc" => out.push('î'),
                    "Icirc" => out.push('Î'),
                    "iuml" => out.push('ï'),
                    "Iuml" => out.push('Ï'),
                    "oacute" => out.push('ó'),
                    "Oacute" => out.push('Ó'),
                    "ograve" => out.push('ò'),
                    "Ograve" => out.push('Ò'),
                    "ocirc" => out.push('ô'),
                    "Ocirc" => out.push('Ô'),
                    "otilde" => out.push('õ'),
                    "Otilde" => out.push('Õ'),
                    "ouml" => out.push('ö'),
                    "Ouml" => out.push('Ö'),
                    "uacute" => out.push('ú'),
                    "Uacute" => out.push('Ú'),
                    "ugrave" => out.push('ù'),
                    "Ugrave" => out.push('Ù'),
                    "ucirc" => out.push('û'),
                    "Ucirc" => out.push('Û'),
                    "uuml" => out.push('ü'),
                    "Uuml" => out.push('Ü'),
                    "ntilde" => out.push('ñ'),
                    "Ntilde" => out.push('Ñ'),
                    "ccedil" => out.push('ç'),
                    "Ccedil" => out.push('Ç'),
                    "szlig" => out.push('ß'),
                    _ if entity.starts_with("#x") || entity.starts_with("#X") => {
                        if let Ok(code) = u32::from_str_radix(&entity[2..], 16) {
                            if let Some(ch) = char::from_u32(code) {
                                out.push(ch);
                            } else {
                                out.push('&');
                                out.push_str(&entity);
                                out.push(';');
                            }
                        } else {
                            out.push('&');
                            out.push_str(&entity);
                            out.push(';');
                        }
                    }
                    _ if entity.starts_with('#') => {
                        if let Ok(code) = entity[1..].parse::<u32>() {
                            if let Some(ch) = char::from_u32(code) {
                                out.push(ch);
                            } else {
                                out.push('&');
                                out.push_str(&entity);
                                out.push(';');
                            }
                        } else {
                            out.push('&');
                            out.push_str(&entity);
                            out.push(';');
                        }
                    }
                    _ => {
                        out.push('&');
                        out.push_str(&entity);
                        out.push(';');
                    }
                }
            } else {
                out.push('&');
                out.push_str(&entity);
            }
        } else {
            out.push(c);
        }
    }

    std::borrow::Cow::Owned(out)
}

use super::{Block, InlineSpan};

pub fn parse(input: &str) -> Vec<Block> {
    let normalized = normalize_html_input(input);
    let mut blocks = Vec::new();
    let mut lines = normalized.lines().peekable();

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

        // 3. Standalone Image Block
        if let Some(img_block) = try_parse_image_line(trimmed) {
            lines.next();
            blocks.push(img_block);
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
            let mut full_code = code;
            full_code.push('\n');
            for next_line in lines.by_ref() {
                if next_line.contains("</pre>") {
                    let before = next_line.split("</pre>").next().unwrap_or_default();
                    let before = before.replace("</code>", "");
                    full_code.push_str(&before);
                    break;
                }
                full_code.push_str(next_line);
                full_code.push('\n');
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
                    spans: parse_inline(rest),
                });
                continue;
            }
        }

        // 9. HTML headings: <h1>..<h6>
        if let Some((level, content)) = parse_html_heading(trimmed) {
            lines.next();
            blocks.push(Block::Heading {
                level,
                spans: parse_inline(&content),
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

        // 12. HTML lists: <ul> or <ol>
        if trimmed.starts_with("<ul>") || trimmed.starts_with("<ol>") {
            let ordered = trimmed.starts_with("<ol>");
            let close_tag = if ordered { "</ol>" } else { "</ul>" };
            lines.next();
            let mut items = Vec::new();
            for next_line in lines.by_ref() {
                let next_trim = next_line.trim();
                if next_trim.contains(close_tag) {
                    break;
                }
                if next_trim.starts_with("<li>") {
                    let mut s = next_trim.trim_start_matches("<li>").to_owned();
                    if let Some(pos) = s.find("</li>") {
                        s.truncate(pos);
                    }
                    items.push(parse_inline(&s));
                }
            }
            blocks.push(Block::List { ordered, items });
            continue;
        }

        // 13. General paragraph
        lines.next();
        let centered = is_centered(trimmed);
        let spans = parse_inline(trimmed);
        if !spans.is_empty() {
            blocks.push(Block::Paragraph { spans, centered });
        }
    }

    blocks
}

fn is_centered(s: &str) -> bool {
    let lower = s.to_ascii_lowercase();
    lower.contains("<center>")
        || lower.contains("</center>")
        || lower.contains("align=\"center\"")
        || lower.contains("align='center'")
        || lower.contains("align=center")
        || lower.contains("text-align:center")
        || lower.contains("text-align: center")
        || lower.contains("text-align : center")
        || lower.contains("margin-left:auto;margin-right:auto")
        || lower.contains("margin-left: auto; margin-right: auto")
        || lower.contains("margin-left:auto; margin-right:auto")
        || lower.contains("margin: auto")
        || lower.contains("margin:auto")
}

fn normalize_html_input(input: &str) -> String {
    let normalized = input.replace("\r\n", "\n").replace('\r', "\n");
    let mut out = String::with_capacity(normalized.len());
    let mut in_tag = false;
    for ch in normalized.chars() {
        if ch == '<' {
            in_tag = true;
            out.push(ch);
        } else if ch == '>' && in_tag {
            in_tag = false;
            out.push(ch);
        } else if in_tag && ch == '\n' {
            out.push(' ');
        } else {
            out.push(ch);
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
        let opens_p = (lower.starts_with("<p>")
            || lower.starts_with("<p ")
            || lower.starts_with("<p\t")
            || lower.starts_with("<p\n")
            || lower.starts_with("<p\r"))
            && !lower.contains("</p>");
        let opens_center = (lower.starts_with("<center>")
            || lower.starts_with("<center ")
            || lower.starts_with("<center\t")
            || lower.starts_with("<center\n"))
            && !lower.contains("</center>");

        if opens_a || opens_p || opens_center {
            let mut combined = line.to_owned();
            lines.next();

            let target_close = if opens_a {
                "</a>"
            } else if opens_p {
                "</p>"
            } else {
                "</center>"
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
                    || (opens_p && (next_lower.starts_with("<p ") || next_lower.starts_with("<p>") || next_lower.starts_with("<p\n")))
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

fn is_pure_wrapper_or_empty(s: &str) -> bool {
    strip_tags(s).trim().is_empty()
}

fn try_parse_image_line(line: &str) -> Option<Block> {
    let trimmed = line.trim();
    let centered = is_centered(trimmed);
    let lower = trimmed.to_ascii_lowercase();

    // 1. Check for <a ...><img ...></a>
    if let Some(a_pos) = find_tag_pos(&lower, "a")
        && let Some(open_a_end) = lower[a_pos..].find('>')
        && let Some(close_a_offset) = lower[a_pos + open_a_end + 1..].find("</a>")
    {
        let close_a = a_pos + open_a_end + 1 + close_a_offset;
        let a_tag = &trimmed[a_pos..close_a + 4];
        let a_lower = &lower[a_pos..close_a + 4];
        if a_lower.contains("<img") {
            let href = extract_clean_url(extract_html_attribute(&a_tag[..open_a_end + 1], "href")?)?;
            let img_snippet = &a_tag[open_a_end + 1..];
            let img_lower = &a_lower[open_a_end + 1..];
            let img_rel_pos = find_tag_pos(img_lower, "img")?;
            let img_tag_snippet = &img_snippet[img_rel_pos..];
            let img_end = img_tag_snippet.find('>')?;
            let img_tag = &img_tag_snippet[..img_end + 1];
            let src = extract_clean_url(extract_html_attribute(img_tag, "src")?)?;
            let alt = extract_html_attribute(img_tag, "alt").unwrap_or_default();
            let before = &trimmed[..a_pos];
            let after = &trimmed[close_a + 4..];
            if is_pure_wrapper_or_empty(before) && is_pure_wrapper_or_empty(after) {
                return Some(Block::Image {
                    url: src,
                    alt,
                    link_url: Some(href),
                    centered,
                });
            }
        }
    }

    // 2. Check for standalone <img ...>
    if let Some(img_pos) = find_tag_pos(&lower, "img") {
        let rest = &trimmed[img_pos..];
        let end = rest.find('>')?;
        let img_tag = &rest[..end + 1];
        let src = extract_clean_url(extract_html_attribute(img_tag, "src")?)?;
        let alt = extract_html_attribute(img_tag, "alt").unwrap_or_default();
        let before = &trimmed[..img_pos];
        let after = &trimmed[img_pos + end + 1..];
        if is_pure_wrapper_or_empty(before) && is_pure_wrapper_or_empty(after) {
            return Some(Block::Image {
                url: src,
                alt,
                link_url: None,
                centered,
            });
        }
    }

    // 3. Check for Markdown linked image: [![alt](img_url)](link_url)
    if let Some(pos) = trimmed.find('[') {
        let sub = &trimmed[pos..];
        if sub.len() > 1
            && sub[1..].trim_start().starts_with("![")
            && let Some((InlineSpan::Image { alt, url, link_url }, len)) =
                parse_md_linked_image(sub)
        {
            let before = &trimmed[..pos];
            let after = &trimmed[pos + len..];
            if is_pure_wrapper_or_empty(before) && is_pure_wrapper_or_empty(after) {
                return Some(Block::Image {
                    url,
                    alt,
                    link_url,
                    centered,
                });
            }
        }
    }

    // 4. Check for Markdown standalone image: ![alt](img_url)
    if let Some(pos) = trimmed.find("![") {
        let snippet = &trimmed[pos..];
        if let Some((InlineSpan::Image { alt, url, link_url }, len)) = parse_md_image(snippet) {
            let before = &trimmed[..pos];
            let after = &trimmed[pos + len..];
            if is_pure_wrapper_or_empty(before) && is_pure_wrapper_or_empty(after) {
                return Some(Block::Image {
                    url,
                    alt,
                    link_url,
                    centered,
                });
            }
        }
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

fn parse_html_heading(s: &str) -> Option<(u8, String)> {
    let lower = s.to_ascii_lowercase();
    for level in 1..=6 {
        let open = format!("<h{level}");
        let close = format!("</h{level}>");
        if lower.starts_with(&open) {
            let mut content = s.to_owned();
            if let Some(pos) = content.find('>') {
                content = content[pos + 1..].to_owned();
            }
            if let Some(pos) = content.find(&close) {
                content.truncate(pos);
            }
            return Some((level, content));
        }
    }
    None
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

fn extract_html_attribute(tag: &str, attr: &str) -> Option<String> {
    let attr_lower = attr.to_ascii_lowercase();
    let tag_lower = tag.to_ascii_lowercase();
    let mut offset = 0;
    while offset < tag.len() {
        let pos = tag_lower[offset..].find(&attr_lower)?;
        let abs_pos = offset + pos;
        let after_offset = abs_pos + attr_lower.len();
        let after_attr = &tag[after_offset..];
        let is_start =
            abs_pos == 0 || tag[..abs_pos].ends_with(|c: char| c.is_whitespace() || c == '<');
        let trimmed_after = after_attr.trim_start();
        if is_start && trimmed_after.starts_with('=') {
            let after_eq = trimmed_after[1..].trim_start();
            if let Some(quote) = after_eq.chars().next() {
                if quote == '"' || quote == '\'' {
                    let val = &after_eq[1..];
                    if let Some(end) = val.find(quote) {
                        return Some(val[..end].to_owned());
                    }
                } else if !quote.is_whitespace() && quote != '>' {
                    let end = after_eq
                        .find(|c: char| c.is_whitespace() || c == '>' || c == '/')
                        .unwrap_or(after_eq.len());
                    return Some(after_eq[..end].to_owned());
                }
            }
        }
        offset = after_offset;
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
    let clean = preprocess_html(input);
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

        // 3. HTML <a> link: <a href="url">text</a>
        if ch == '<'
            && is_tag_start(sub, "a")
            && let Some((span, len)) = parse_html_a_tag(sub)
        {
            flush_buf(&mut spans, &mut buf);
            spans.push(span);
            advance_bytes(&chars, &mut i, byte_idx + len);
            continue;
        }

        // Dangling </a> closing tag (skip without outputting literal tag)
        if ch == '<' && (sub.starts_with("</a>") || sub.starts_with("</A>") || sub.starts_with("</a >") || sub.starts_with("</A >")) {
            let close_len = sub.find('>').map(|idx| idx + 1).unwrap_or(4);
            advance_bytes(&chars, &mut i, byte_idx + close_len);
            continue;
        }

        // 4. HTML <img>: <img src="url" alt="alt">
        if ch == '<'
            && is_tag_start(sub, "img")
            && let Some((span, len)) = parse_html_img_tag(sub)
        {
            flush_buf(&mut spans, &mut buf);
            spans.push(span);
            advance_bytes(&chars, &mut i, byte_idx + len);
            continue;
        }

        // 5. Bold + Italic: ***text***
        if ch == '*'
            && sub.starts_with("***")
            && let Some((text, len)) = parse_enclosed(sub, "***", "***")
        {
            flush_buf(&mut spans, &mut buf);
            spans.push(InlineSpan::BoldItalic(decode_html_entities(&text).into_owned()));
            advance_bytes(&chars, &mut i, byte_idx + len);
            continue;
        }

        // 6. Bold: **text** or <strong>text</strong> or <b>text</b>
        if ch == '*'
            && sub.starts_with("**")
            && let Some((text, len)) = parse_enclosed(sub, "**", "**")
        {
            flush_buf(&mut spans, &mut buf);
            push_bold_spans(&mut spans, &text);
            advance_bytes(&chars, &mut i, byte_idx + len);
            continue;
        }
        if ch == '<'
            && (sub.starts_with("<strong>") || sub.starts_with("<strong ") || sub.starts_with("<strong\t"))
            && let Some((text, len)) = parse_tag_enclosed(sub, "strong")
        {
            flush_buf(&mut spans, &mut buf);
            push_bold_spans(&mut spans, &text);
            advance_bytes(&chars, &mut i, byte_idx + len);
            continue;
        }
        if ch == '<'
            && (sub.starts_with("<b>") || sub.starts_with("<b ") || sub.starts_with("<b\t"))
            && let Some((text, len)) = parse_tag_enclosed(sub, "b")
        {
            flush_buf(&mut spans, &mut buf);
            push_bold_spans(&mut spans, &text);
            advance_bytes(&chars, &mut i, byte_idx + len);
            continue;
        }

        // 7. Italic: *text* or <em>text</em> or <i>text</i>
        if ch == '*'
            && !sub.starts_with("**")
            && let Some((text, len)) = parse_enclosed(sub, "*", "*")
        {
            flush_buf(&mut spans, &mut buf);
            push_italic_spans(&mut spans, &text);
            advance_bytes(&chars, &mut i, byte_idx + len);
            continue;
        }
        if ch == '<'
            && (sub.starts_with("<em>") || sub.starts_with("<em ") || sub.starts_with("<em\t"))
            && let Some((text, len)) = parse_tag_enclosed(sub, "em")
        {
            flush_buf(&mut spans, &mut buf);
            push_italic_spans(&mut spans, &text);
            advance_bytes(&chars, &mut i, byte_idx + len);
            continue;
        }
        if ch == '<'
            && (sub.starts_with("<i>") || sub.starts_with("<i ") || sub.starts_with("<i\t"))
            && let Some((text, len)) = parse_tag_enclosed(sub, "i")
        {
            flush_buf(&mut spans, &mut buf);
            push_italic_spans(&mut spans, &text);
            advance_bytes(&chars, &mut i, byte_idx + len);
            continue;
        }

        // 8. Inline Code: `text` or <code>text</code>
        if ch == '`'
            && let Some((text, len)) = parse_enclosed(sub, "`", "`")
        {
            flush_buf(&mut spans, &mut buf);
            spans.push(InlineSpan::Code(decode_html_entities(&text).into_owned()));
            advance_bytes(&chars, &mut i, byte_idx + len);
            continue;
        }
        if ch == '<'
            && sub.starts_with("<code>")
            && let Some((text, len)) = parse_enclosed(sub, "<code>", "</code>")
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

fn parse_tag_enclosed(s: &str, tag_name: &str) -> Option<(String, usize)> {
    let lower = s.to_ascii_lowercase();
    let open_prefix = format!("<{tag_name}");
    if !lower.starts_with(&open_prefix) {
        return None;
    }
    let after_prefix = &lower[open_prefix.len()..];
    if !after_prefix.starts_with('>') && !after_prefix.starts_with(' ') && !after_prefix.starts_with('\t') {
        return None;
    }
    let open_end = s.find('>')?;
    let close_tag = format!("</{tag_name}>");
    let close_pos = lower.find(&close_tag)?;
    if close_pos < open_end {
        return None;
    }
    let content = &s[open_end + 1..close_pos];
    let total_len = close_pos + close_tag.len();
    Some((content.to_owned(), total_len))
}

fn push_bold_spans(spans: &mut Vec<InlineSpan>, text: &str) {
    if !text.contains('<') && !text.contains('*') && !text.contains('[') {
        spans.push(InlineSpan::Bold(decode_html_entities(text).into_owned()));
        return;
    }
    let inner = parse_inline(text);
    for span in inner {
        match span {
            InlineSpan::Text(t) => spans.push(InlineSpan::Bold(t)),
            InlineSpan::Italic(t) => spans.push(InlineSpan::BoldItalic(t)),
            InlineSpan::Bold(t) => spans.push(InlineSpan::Bold(t)),
            InlineSpan::BoldItalic(t) => spans.push(InlineSpan::BoldItalic(t)),
            InlineSpan::Code(c) => spans.push(InlineSpan::Code(c)),
            InlineSpan::Link { text, url } => spans.push(InlineSpan::Link { text, url }),
            InlineSpan::Image { alt, url, link_url } => spans.push(InlineSpan::Image { alt, url, link_url }),
        }
    }
}

fn push_italic_spans(spans: &mut Vec<InlineSpan>, text: &str) {
    if !text.contains('<') && !text.contains('*') && !text.contains('[') {
        spans.push(InlineSpan::Italic(decode_html_entities(text).into_owned()));
        return;
    }
    let inner = parse_inline(text);
    for span in inner {
        match span {
            InlineSpan::Text(t) => spans.push(InlineSpan::Italic(t)),
            InlineSpan::Bold(t) => spans.push(InlineSpan::BoldItalic(t)),
            InlineSpan::Italic(t) => spans.push(InlineSpan::Italic(t)),
            InlineSpan::BoldItalic(t) => spans.push(InlineSpan::BoldItalic(t)),
            InlineSpan::Code(c) => spans.push(InlineSpan::Code(c)),
            InlineSpan::Link { text, url } => spans.push(InlineSpan::Link { text, url }),
            InlineSpan::Image { alt, url, link_url } => spans.push(InlineSpan::Image { alt, url, link_url }),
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
        },
        total_len,
    ))
}

fn parse_html_a_tag(s: &str) -> Option<(InlineSpan, usize)> {
    if !is_tag_start(s, "a") {
        return None;
    }
    let lower = s.to_ascii_lowercase();
    let open_end = s.find('>')?;
    let open_tag = &s[..open_end + 1];
    let href = extract_clean_url(extract_html_attribute(open_tag, "href")?)?;
    let close_tag = "</a>";
    let body_start = open_end + 1;
    let body_end = body_start + lower[body_start..].find(close_tag)?;
    let body = &s[body_start..body_end];
    let total_len = body_end + close_tag.len();

    // Check if body is an <img>
    let body_lower = &lower[body_start..body_end];
    if let Some(img_pos) = find_tag_pos(body_lower, "img") {
        let img_snippet = &body[img_pos..];
        if let Some(img_end) = img_snippet.find('>') {
            let img_tag = &img_snippet[..img_end + 1];
            let src = extract_clean_url(extract_html_attribute(img_tag, "src").unwrap_or_default())
                .unwrap_or_default();
            let alt = extract_html_attribute(img_tag, "alt").unwrap_or_default();
            if !src.is_empty() {
                return Some((
                    InlineSpan::Image {
                        alt,
                        url: src,
                        link_url: Some(href),
                    },
                    total_len,
                ));
            }
        }
    }

    let clean_text = strip_tags(body);
    let display_text = if !clean_text.trim().is_empty() {
        clean_text.trim().to_owned()
    } else {
        href.clone()
    };

    Some((
        InlineSpan::Link {
            text: decode_html_entities(&display_text).into_owned(),
            url: href,
        },
        total_len,
    ))
}

fn parse_html_img_tag(s: &str) -> Option<(InlineSpan, usize)> {
    if !is_tag_start(s, "img") {
        return None;
    }
    let end = s.find('>')?;
    let tag = &s[..end + 1];
    let src = extract_clean_url(extract_html_attribute(tag, "src")?)?;
    let alt = extract_html_attribute(tag, "alt").unwrap_or_default();
    Some((
        InlineSpan::Image {
            alt,
            url: src,
            link_url: None,
        },
        end + 1,
    ))
}

fn preprocess_html(input: &str) -> String {
    let mut out = input.to_owned();
    out = out.replace("<br>", "\n")
        .replace("<br/>", "\n")
        .replace("<br />", "\n");

    // Remove comments <!-- ... -->
    while let Some(start) = out.find("<!--") {
        if let Some(end) = out[start..].find("-->") {
            out.replace_range(start..start + end + 3, "");
        } else {
            break;
        }
    }

    // Strip wrappers and formatting tags
    for tag in ["p", "span", "div", "font", "center"] {
        out = strip_html_tag_family(&out, tag);
    }

    out
}

fn strip_html_tag_family(s: &str, tag_name: &str) -> String {
    if !s.contains('<') {
        return s.to_owned();
    }
    let mut out = String::with_capacity(s.len());
    let lower = s.to_ascii_lowercase();
    let mut offset = 0;
    let open_prefix = format!("<{tag_name}");
    let close_tag = format!("</{tag_name}>");
    let close_tag_spaced = format!("</{tag_name} >");

    while offset < s.len() {
        let rest_lower = &lower[offset..];
        let open_pos = rest_lower.find(&open_prefix);
        let close_pos = rest_lower.find(&close_tag);
        let close_sp_pos = rest_lower.find(&close_tag_spaced);

        let mut earliest: Option<(usize, usize)> = None;
        if let Some(pos) = open_pos {
            let after = &s[offset + pos + open_prefix.len()..];
            if (after.starts_with('>')
                || after.starts_with(' ')
                || after.starts_with('/')
                || after.starts_with('\t')
                || after.starts_with('\n'))
                && let Some(end) = after.find('>')
            {
                let tag_len = open_prefix.len() + end + 1;
                earliest = Some((pos, tag_len));
            }
        }
        if let Some(pos) = close_pos
            && (earliest.is_none() || pos < earliest.unwrap().0)
        {
            earliest = Some((pos, close_tag.len()));
        }
        if let Some(pos) = close_sp_pos
            && (earliest.is_none() || pos < earliest.unwrap().0)
        {
            earliest = Some((pos, close_tag_spaced.len()));
        }

        if let Some((pos, len)) = earliest {
            out.push_str(&s[offset..offset + pos]);
            offset += pos + len;
        } else {
            out.push_str(&s[offset..]);
            break;
        }
    }
    out
}

fn strip_tags(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut in_tag = false;
    for c in s.chars() {
        match c {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(c),
            _ => {}
        }
    }
    out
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

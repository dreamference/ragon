//! Lightweight XML and JATS markup helpers for scientific metadata feeds.

use super::collapse_whitespace;

/// Decodes standard XML entities and numeric character references.
pub(super) fn decode_entities(input: &str) -> String {
    if !input.contains('&') {
        return input.to_string();
    }
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let after = &rest[amp + 1..];
        let scan_len = after.len().min(16);
        if let Some(semi) = after.as_bytes()[..scan_len].iter().position(|&b| b == b';') {
            let entity = &after[..semi];
            if let Some(decoded) = resolve_entity(entity) {
                out.push(decoded);
                rest = &after[semi + 1..];
                continue;
            }
        }
        out.push('&');
        rest = after;
    }
    out.push_str(rest);
    out
}

fn resolve_entity(entity: &str) -> Option<char> {
    match entity {
        "amp" => Some('&'),
        "lt" => Some('<'),
        "gt" => Some('>'),
        "quot" => Some('"'),
        "apos" => Some('\''),
        "nbsp" => Some(' '),
        _ if entity.starts_with("#x") || entity.starts_with("#X") => {
            u32::from_str_radix(&entity[2..], 16)
                .ok()
                .and_then(char::from_u32)
        }
        _ if entity.starts_with('#') => entity[1..].parse::<u32>().ok().and_then(char::from_u32),
        _ => None,
    }
}

/// Strips XML/HTML/JATS markup tags, decodes entities, and normalizes whitespace.
pub(super) fn strip_tags_and_decode(input: &str) -> String {
    let mut raw = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(lt) = rest.find('<') {
        raw.push_str(&rest[..lt]);
        let after_lt = &rest[lt + 1..];
        if let Some(cdata_body) = after_lt.strip_prefix("![CDATA[") {
            if let Some(end) = cdata_body.find("]]>") {
                raw.push_str(&cdata_body[..end]);
                rest = &cdata_body[end + 3..];
                continue;
            }
        }
        if let Some(gt) = after_lt.find('>') {
            let tag = after_lt[..gt].trim();
            let lower = tag.to_ascii_lowercase();
            if lower.starts_with("/p")
                || lower.starts_with("/jats:p")
                || lower.starts_with("br")
                || lower.starts_with("/div")
                || lower.starts_with("/sec")
                || lower.starts_with("/title")
                || lower.starts_with("/jats:title")
            {
                raw.push(' ');
            }
            rest = &after_lt[gt + 1..];
        } else {
            break;
        }
    }
    raw.push_str(rest);
    collapse_whitespace(&decode_entities(&raw))
}

fn local_tag_matches(raw_name: &str, target_local: &str) -> bool {
    let local = raw_name
        .rsplit_once(':')
        .map_or(raw_name, |(_, suffix)| suffix);
    local == target_local
}

fn split_tag_name(tag_inside: &str) -> (&str, &str) {
    let bytes = tag_inside.as_bytes();
    let mut end = 0;
    while end < bytes.len() && !bytes[end].is_ascii_whitespace() && bytes[end] != b'/' {
        end += 1;
    }
    (&tag_inside[..end], &tag_inside[end..])
}

/// Extracts `(attributes_slice, optional_inner_xml)` for every element matching `local_name`.
pub(super) fn tags_with_attrs<'a>(
    xml: &'a str,
    local_name: &str,
) -> Vec<(&'a str, Option<&'a str>)> {
    let mut results = Vec::new();
    let bytes = xml.as_bytes();
    let mut pos = 0;

    while pos < bytes.len() {
        let Some(rel_lt) = xml[pos..].find('<') else {
            break;
        };
        let lt = pos + rel_lt;
        let after_lt = &xml[lt + 1..];

        if after_lt.starts_with("!--") {
            if let Some(end) = after_lt.find("-->") {
                pos = lt + 1 + end + 3;
                continue;
            }
            break;
        }
        if after_lt.starts_with("![CDATA[") {
            if let Some(end) = after_lt.find("]]>") {
                pos = lt + 1 + end + 3;
                continue;
            }
            break;
        }
        if after_lt.starts_with('?') || after_lt.starts_with('/') || after_lt.starts_with('!') {
            if let Some(gt) = after_lt.find('>') {
                pos = lt + 1 + gt + 1;
                continue;
            }
            break;
        }

        let Some(gt_rel) = after_lt.find('>') else {
            break;
        };
        let tag_inside = &after_lt[..gt_rel];
        let self_closing = tag_inside.trim_end().ends_with('/');
        let (name, attrs_raw) = split_tag_name(tag_inside);
        let attrs = attrs_raw.trim_end_matches('/').trim();
        let content_start = lt + 1 + gt_rel + 1;

        if !local_tag_matches(name, local_name) {
            pos = content_start;
            continue;
        }

        if self_closing {
            results.push((attrs, None));
            pos = content_start;
            continue;
        }

        if let Some((inner_end, next_pos)) = find_matching_close(xml, content_start, local_name) {
            results.push((attrs, Some(&xml[content_start..inner_end])));
            pos = next_pos;
        } else {
            break;
        }
    }

    results
}

fn find_matching_close(xml: &str, start: usize, local_name: &str) -> Option<(usize, usize)> {
    let mut depth = 1usize;
    let mut pos = start;
    while pos < xml.len() {
        let rel_lt = xml[pos..].find('<')?;
        let lt = pos + rel_lt;
        let after_lt = &xml[lt + 1..];

        if after_lt.starts_with("!--") {
            let end = after_lt.find("-->")?;
            pos = lt + 1 + end + 3;
            continue;
        }
        if after_lt.starts_with("![CDATA[") {
            let end = after_lt.find("]]>")?;
            pos = lt + 1 + end + 3;
            continue;
        }

        let gt_rel = after_lt.find('>')?;
        let tag_inside = after_lt[..gt_rel].trim();
        let next_pos = lt + 1 + gt_rel + 1;

        if let Some(close_rest) = tag_inside.strip_prefix('/') {
            let (close_name, _) = split_tag_name(close_rest.trim());
            if local_tag_matches(close_name, local_name) {
                depth -= 1;
                if depth == 0 {
                    return Some((lt, next_pos));
                }
            }
        } else if !tag_inside.starts_with('?')
            && !tag_inside.starts_with('!')
            && !tag_inside.ends_with('/')
        {
            let (open_name, _) = split_tag_name(tag_inside);
            if local_tag_matches(open_name, local_name) {
                depth += 1;
            }
        }
        pos = next_pos;
    }
    None
}

/// Returns the inner XML slice of every non-empty paired element matching `local_name`.
pub(super) fn blocks<'a>(xml: &'a str, local_name: &str) -> Vec<&'a str> {
    tags_with_attrs(xml, local_name)
        .into_iter()
        .filter_map(|(_, inner)| inner)
        .collect()
}

/// Returns the stripped, entity-decoded text of the first element matching `local_name`.
pub(super) fn first_text(xml: &str, local_name: &str) -> Option<String> {
    blocks(xml, local_name)
        .into_iter()
        .map(strip_tags_and_decode)
        .find(|s| !s.is_empty())
}

/// Extracts an attribute value by name (case-insensitive) from an opening tag's attribute slice.
pub(super) fn attr_value(attrs: &str, target_attr: &str) -> Option<String> {
    let mut rest = attrs.trim();
    while !rest.is_empty() {
        let eq = rest.find('=')?;
        let name = rest[..eq]
            .split_whitespace()
            .next_back()
            .unwrap_or("")
            .trim();
        let after_eq = rest[eq + 1..].trim_start();
        let quote = after_eq.chars().next()?;
        if quote != '"' && quote != '\'' {
            return None;
        }
        let val_rest = &after_eq[quote.len_utf8()..];
        let close = val_rest.find(quote)?;
        let raw_val = &val_rest[..close];
        if name.eq_ignore_ascii_case(target_attr) {
            return Some(decode_entities(raw_val));
        }
        rest = val_rest[close + quote.len_utf8()..].trim_start();
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unescapes_entities_across_multibyte_utf8_boundaries() {
        // Place multibyte UTF-8 characters (`€` = 3 bytes, `漢` = 3 bytes) straddling byte 16 after `&`.
        let raw = "Cost & €€€€€€; &amp; &#x03B1; &#946; &unknown€€€€€;";
        let decoded = decode_entities(raw);
        assert_eq!(decoded, "Cost & €€€€€€; & α β &unknown€€€€€;");
    }
}

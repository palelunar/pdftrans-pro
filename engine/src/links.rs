//! 链接注释保护与译后引文重定位：
//! - 未修改区域的链接一字节不动；
//! - 被替换段落内的链接按唯一锚点更新 `/Rect` 并保持 `/Dest` / `/A` 目标不变；
//! - 同一目标的跨行碎片在译文变为同行连续引文时安全合并。
use crate::{
    geometry::{Rect, pdf_rect_to_view_rot, rect_contains_point, rect_union, view_rect_to_pdf_rot},
    layout::{LayoutResult, PlacedChar},
    locate::LocatedTarget,
    trace::{Link, Trace},
};
pub(crate) mod academic;
use anyhow::Result;
use lopdf::{Document, Object, ObjectId};
use serde::Serialize;
use std::collections::{BTreeMap, HashMap, HashSet};

#[derive(Debug, Clone, Serialize)]
pub struct LinkAuditItem {
    pub annot_ref: Option<ObjectId>,
    pub destination: String,
    pub original_label: String,
    pub status: String,
    pub entry: Option<usize>,
    pub old_rect_view: Rect,
    pub new_rect_view: Option<Rect>,
}

#[derive(Debug, Clone, Serialize)]
pub struct LinkReport {
    pub total_before: usize,
    pub total_after: usize,
    pub preserved_untouched: usize,
    pub relocated: usize,
    pub merged_fragments: usize,
    pub added_fragments: usize,
    pub unresolved: usize,
    pub items: Vec<LinkAuditItem>,
}

#[derive(Debug, Clone)]
struct ParsedLink {
    index: usize,
    link: Link,
    view_rect: Rect,
    label: String,
    named_dest: Option<String>,
    uri: Option<String>,
}

fn extract_named_dest(doc: &Document, annot_ref: Option<ObjectId>, fallback_dest: &str) -> Option<String> {
    if let Some(id) = annot_ref {
        if let Ok(d) = doc.get_dictionary(id) {
            if let Ok(a) = d.get_deref(b"A", doc).and_then(Object::as_dict) {
                if let Ok(dest) = a.get_deref(b"D", doc) {
                    if let Ok(bytes) = dest.as_str() {
                        return Some(String::from_utf8_lossy(bytes).into_owned());
                    }
                    if let Ok(name) = dest.as_name() {
                        return Some(String::from_utf8_lossy(name).into_owned());
                    }
                }
            }
            if let Ok(dest) = d.get_deref(b"Dest", doc) {
                if let Ok(bytes) = dest.as_str() {
                    return Some(String::from_utf8_lossy(bytes).into_owned());
                }
                if let Ok(name) = dest.as_name() {
                    return Some(String::from_utf8_lossy(name).into_owned());
                }
            }
        }
    }
    // 回退解析
    if let Some(pos) = fallback_dest.find('(') {
        if let Some(end) = fallback_dest[pos + 1..].find(')') {
            return Some(fallback_dest[pos + 1..pos + 1 + end].to_string());
        }
    }
    None
}

pub(crate) fn text_inside_rect(trace: &Trace, rect: Rect) -> String {
    let mut chars: Vec<(f64, f64, String)> = Vec::new();
    for show in &trace.shows {
        for g in &show.glyphs {
            let cx = (g.bbox[0] + g.bbox[2]) * 0.5;
            let cy = (g.bbox[1] + g.bbox[3]) * 0.5;
            if cx >= rect[0] - 0.5 && cx <= rect[2] + 0.5 && cy >= rect[1] - 0.5 && cy <= rect[3] + 0.5 {
                if let Some(u) = &g.unicode {
                    chars.push((g.origin[1], g.origin[0], u.clone()));
                }
            }
        }
    }
    let mut out = String::new();
    for (_, _, s) in chars {
        out.push_str(&s);
    }
    out.trim().to_string()
}

fn normalize_no_space(s: &str) -> String {
    s.chars().filter(|c| !c.is_whitespace()).collect()
}

/// 在译文字符序列中搜索非空子串，返回所有命中的字符区间 `[start, end)`（索引为 `chars` 下标）。
fn find_anchor_spans(chars: &[PlacedChar], needle: &str) -> Vec<(usize, usize)> {
    let needle_clean: Vec<char> = normalize_no_space(needle).chars().collect();
    if needle_clean.is_empty() {
        return vec![];
    }
    let mut stripped: Vec<char> = Vec::new();
    let mut orig_idx: Vec<usize> = Vec::new();
    for (idx, pc) in chars.iter().enumerate() {
        if !pc.ch.is_whitespace() {
            stripped.push(pc.ch);
            orig_idx.push(idx);
        }
    }
    if needle_clean.len() > stripped.len() {
        return vec![];
    }
    let mut hits = Vec::new();
    for i in 0..=(stripped.len() - needle_clean.len()) {
        if stripped[i..i + needle_clean.len()] == *needle_clean {
            let a = orig_idx[i];
            let b = orig_idx[i + needle_clean.len() - 1] + 1;
            hits.push((a, b));
        }
    }
    hits
}

/// 查找方括号数字引文（如 `[10]`、`[2, 3]` 或 `[2，3]` 中的 `10`），避免误命中正文数值。
fn find_numeric_cite_spans(chars: &[PlacedChar], num: &str) -> Vec<(usize, usize)> {
    let text: String = chars.iter().map(|c| c.ch).collect();
    let mut hits = Vec::new();
    let char_vec: Vec<char> = text.chars().collect();
    let mut i = 0;
    while i < char_vec.len() {
        let close = match char_vec[i] {
            '[' => Some(']'),
            '［' => Some('］'),
            _ => None,
        };
        if let Some(close_ch) = close {
            if let Some(rel_end) = char_vec[i + 1..].iter().position(|&c| c == close_ch) {
                let end = i + 1 + rel_end;
                let inner: String = char_vec[i + 1..end].iter().collect();
                if inner.chars().all(|c| {
                    c.is_ascii_digit()
                        || matches!(c, ',' | '，' | '、' | ';' | '；' | ' ' | '-' | '–' | '—')
                }) {
                    let mut j = i + 1;
                    while j < end {
                        if char_vec[j].is_ascii_digit() {
                            let k_start = j;
                            while j < end && char_vec[j].is_ascii_digit() {
                                j += 1;
                            }
                            let token: String = char_vec[k_start..j].iter().collect();
                            if token == num {
                                hits.push((k_start, j));
                            }
                        } else {
                            j += 1;
                        }
                    }
                }
                i = end + 1;
                continue;
            }
        }
        i += 1;
    }
    hits
}

/// 查找 `glo:ABBR`（如 MCMC / NCE / SSL）在译文中的锚点位置。
fn find_glossary_spans(chars: &[PlacedChar], abbr: &str) -> Vec<(usize, usize)> {
    let clean = abbr.trim_end_matches('s');
    if clean.len() < 2 {
        return vec![];
    }
    for cand in [
        format!("（{clean}）"),
        format!("({clean})"),
        format!("（{abbr}）"),
        format!("({abbr})"),
        abbr.to_string(),
        clean.to_string(),
    ] {
        let hits = find_anchor_spans(chars, &cand);
        if !hits.is_empty() {
            // 括号包裹时收缩至括号内缩写本身
            if cand.starts_with('（') || cand.starts_with('(') {
                return hits
                    .into_iter()
                    .map(|(a, b)| (a + 1, b.saturating_sub(1).max(a + 1)))
                    .collect();
            }
            return hits;
        }
    }
    vec![]
}

fn is_roman_numeral(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 7
        && s.chars().all(|c| matches!(c, 'I' | 'V' | 'X' | 'L' | 'C'))
}

fn is_compound_ref_code(s: &str) -> bool {
    if s.len() < 3 || s.len() > 16 || !(s.contains('.') || s.contains('-')) {
        return false;
    }
    let mut parts = 0usize;
    for part in s.split(|c| c == '.' || c == '-') {
        if part.is_empty() {
            return false;
        }
        let ok = part.chars().all(|c| c.is_ascii_digit())
            || is_roman_numeral(part)
            || (part.len() == 1 && part.chars().all(|c| c.is_ascii_alphabetic()))
            || (part.len() <= 3 && part.chars().all(|c| c.is_ascii_alphanumeric()));
        if !ok {
            return false;
        }
        parts += 1;
    }
    parts >= 2
}

fn is_prefixed_ref_target(kind_prefix: &str, clean_num: &str) -> bool {
    if clean_num.is_empty() {
        return false;
    }
    if clean_num.chars().all(|c| c.is_ascii_digit())
        || is_roman_numeral(clean_num)
        || is_compound_ref_code(clean_num)
    {
        return matches!(
            kind_prefix,
            "table"
                | "figure"
                | "equation"
                | "section"
                | "section*"
                | "subsection"
                | "subsubsection"
                | "chapter"
                | "appendix"
        );
    }
    kind_prefix == "appendix"
        && clean_num.len() == 1
        && clean_num.chars().all(|c| c.is_ascii_uppercase())
}

fn has_ref_right_boundary(chars: &[PlacedChar], b: usize, num: &str) -> bool {
    let Some(next) = chars.get(b).map(|c| c.ch) else {
        return true;
    };
    let after_next = chars.get(b + 1).map(|c| c.ch);
    let pure_digits = num.chars().all(|c| c.is_ascii_digit());
    if pure_digits {
        if next.is_ascii_digit() {
            return false;
        }
        if next == '.' && after_next.is_some_and(|c| c.is_ascii_alphanumeric()) {
            return false;
        }
        if next == '-' && after_next.is_some_and(|c| c.is_ascii_alphabetic()) {
            return false;
        }
        return true;
    }
    if next.is_ascii_alphanumeric() {
        return false;
    }
    if next == '.' && after_next.is_some_and(|c| c.is_ascii_alphanumeric()) {
        return false;
    }
    // 防止把 "IV" 误匹配到子节号 "IV-B" / "IV-C"，同时允许章节范围 "II-IV" / "V-VII"
    if next == '-' && let Some(c2) = after_next {
        if is_roman_numeral(num) {
            if c2.is_ascii_alphanumeric() && !matches!(c2, 'I' | 'V' | 'X') {
                return false;
            }
        } else if c2.is_ascii_alphanumeric() {
            return false;
        }
    }
    true
}

fn find_bounded_anchor_spans(chars: &[PlacedChar], needle: &str) -> Vec<(usize, usize)> {
    find_anchor_spans(chars, needle)
        .into_iter()
        .filter(|&(a, b)| {
            let left_ok = a == 0 || !chars[a - 1].ch.is_ascii_alphanumeric();
            left_ok && has_ref_right_boundary(chars, b, needle)
        })
        .collect()
}

fn dedup_overlapping_spans(mut spans: Vec<(usize, usize)>) -> Vec<(usize, usize)> {
    if spans.len() <= 1 {
        return spans;
    }
    // 起始更早、跨度更宽的排在前，吸收被其覆盖的重叠子区间
    spans.sort_by(|&(a1, b1), &(a2, b2)| a1.cmp(&a2).then_with(|| b2.cmp(&b1)));
    let mut out: Vec<(usize, usize)> = Vec::with_capacity(spans.len());
    for (a, b) in spans {
        if let Some(last) = out.last_mut() {
            if a < last.1 {
                if b > last.1 {
                    last.1 = b;
                }
                continue;
            }
        }
        out.push((a, b));
    }
    out
}

fn starts_with_chars(chars: &[PlacedChar], pos: usize, kw: &str) -> Option<usize> {
    let mut i = pos;
    for ch in kw.chars() {
        if chars.get(i).is_none_or(|p| p.ch != ch) {
            return None;
        }
        i += 1;
    }
    Some(i)
}

fn skip_ws(chars: &[PlacedChar], mut i: usize) -> usize {
    while i < chars.len() && chars[i].ch.is_whitespace() {
        i += 1;
    }
    i
}

/// 查找 `table.*` / `figure.*` / `equation.*` / `section.*` / `subsection.*` / `chapter.*` / `appendix.*`
/// 引用，同时支持阿拉伯数字、罗马数字（如 `表 I`、`第 II 节`、`表 X`）及子节编号（如 `第 III-E 节`、`第 IV-B 节`）。
fn find_prefixed_ref_spans(chars: &[PlacedChar], kind_prefix: &str, num: &str) -> Vec<(usize, usize)> {
    let prefixes: &[&str] = match kind_prefix {
        "table" => &["表", "Tables", "Table", "Tabs.", "Tab."],
        "figure" => &["图", "Figures", "Figure", "Figs.", "Fig."],
        "equation" => &["公式", "式", "Equations", "Equation", "Eqs.", "Eq.", "(", "（"],
        "section" | "section*" | "subsection" | "subsubsection" => &[
            "第",
            "小节",
            "节",
            "Subsections",
            "Subsection",
            "Sections",
            "Section",
            "Secs.",
            "Sec.",
            "§",
        ],
        "chapter" => &["第", "章", "Chapters", "Chapter", "Ch."],
        "appendix" => &["附录", "附", "Appendices", "Appendix", "App."],
        _ => return vec![],
    };
    let is_sec = matches!(kind_prefix, "section" | "section*" | "subsection" | "subsubsection");
    let is_chap = kind_prefix == "chapter";

    let mut hits = Vec::new();
    for &p in prefixes {
        let needle = format!("{p}{num}");
        let ascii_prefix = p.chars().next().is_some_and(|c| c.is_ascii_alphabetic());
        for (a, mut b) in find_anchor_spans(chars, &needle) {
            if ascii_prefix && a > 0 && chars[a - 1].ch.is_ascii_alphanumeric() {
                continue;
            }
            if !has_ref_right_boundary(chars, b, num) {
                continue;
            }
            if p == "第" {
                let nb = skip_ws(chars, b);
                let next_ch = chars.get(nb).map(|c| c.ch);
                if is_sec {
                    if next_ch == Some('节') {
                        b = nb + 1;
                    } else if next_ch == Some('小') && chars.get(nb + 1).is_some_and(|c| c.ch == '节') {
                        b = nb + 2;
                    } else {
                        continue;
                    }
                } else if is_chap {
                    if next_ch == Some('章') {
                        b = nb + 1;
                    } else {
                        continue;
                    }
                }
            }
            hits.push((a, b));
        }
    }

    // 兼顾连续并列编号（如 "表 1 和 2"、"表 I 和 II"、"图 2–3"、"第 V 和 VI 节"、"Sections V and VI"）
    let list_keywords: &[&str] = match kind_prefix {
        "table" => &["表", "Tables", "Table", "Tabs.", "Tab."],
        "figure" => &["图", "Figures", "Figure", "Figs.", "Fig."],
        "section" | "section*" | "subsection" | "subsubsection" => {
            &["第", "Subsections", "Subsection", "Sections", "Section", "Secs.", "Sec.", "§"]
        }
        "chapter" => &["第", "Chapters", "Chapter", "Ch."],
        "appendix" => &["附录", "Appendices", "Appendix", "App."],
        _ => &[],
    };
    let pure_digits = num.chars().all(|c| c.is_ascii_digit());
    let roman_num = is_roman_numeral(num);
    let mut i = 0;
    while i < chars.len() {
        let mut matched_kw: Option<(&str, usize)> = None;
        for &kw in list_keywords {
            if kw.chars().next().is_some_and(|c| c.is_ascii_alphabetic())
                && i > 0
                && chars[i - 1].ch.is_ascii_alphanumeric()
            {
                continue;
            }
            if let Some(after_kw) = starts_with_chars(chars, i, kw) {
                matched_kw = Some((kw, after_kw));
                break;
            }
        }
        let Some((kw, after_kw)) = matched_kw else {
            i += 1;
            continue;
        };
        let mut j = skip_ws(chars, after_kw);
        let mut local_hits: Vec<(usize, usize)> = Vec::new();
        let mut saw_unit = kw != "第";
        while j < chars.len() {
            let tok_start = j;
            if pure_digits {
                while j < chars.len() && chars[j].ch.is_ascii_digit() {
                    j += 1;
                }
                while j + 1 < chars.len()
                    && chars[j].ch == '.'
                    && chars[j + 1].ch.is_ascii_alphanumeric()
                {
                    j += 1;
                    while j < chars.len() && chars[j].ch.is_ascii_alphanumeric() {
                        j += 1;
                    }
                }
            } else {
                while j < chars.len() && chars[j].ch.is_ascii_alphanumeric() {
                    j += 1;
                }
                while j + 1 < chars.len()
                    && ((chars[j].ch == '.' && chars[j + 1].ch.is_ascii_alphanumeric())
                        || (chars[j].ch == '-'
                            && chars[j + 1].ch.is_ascii_alphanumeric()
                            && !(roman_num && matches!(chars[j + 1].ch, 'I' | 'V' | 'X'))))
                {
                    j += 1;
                    while j < chars.len() && chars[j].ch.is_ascii_alphanumeric() {
                        j += 1;
                    }
                }
            }
            if j == tok_start {
                break;
            }
            let token: String = chars[tok_start..j].iter().map(|c| c.ch).collect();
            let mut hit_end = j;
            let nb = skip_ws(chars, j);
            if kw == "第" && is_sec {
                if chars.get(nb).is_some_and(|c| c.ch == '节') {
                    saw_unit = true;
                    hit_end = nb + 1;
                    j = nb + 1;
                } else if chars.get(nb).is_some_and(|c| c.ch == '小')
                    && chars.get(nb + 1).is_some_and(|c| c.ch == '节')
                {
                    saw_unit = true;
                    hit_end = nb + 2;
                    j = nb + 2;
                }
            } else if kw == "第" && is_chap && chars.get(nb).is_some_and(|c| c.ch == '章') {
                saw_unit = true;
                hit_end = nb + 1;
                j = nb + 1;
            }
            if token == num {
                local_hits.push((tok_start, hit_end));
            }
            let conn = skip_ws(chars, j);
            if conn >= chars.len() {
                break;
            }
            let mut next_pos = None;
            if matches!(
                chars[conn].ch,
                '和' | '与' | '及' | '、' | ',' | '，' | '-' | '–' | '—' | '至' | '到' | '~' | '&'
            ) {
                next_pos = Some(conn + 1);
            } else if let Some(after_and) = starts_with_chars(chars, conn, "and")
                && chars.get(after_and).is_none_or(|c| !c.ch.is_ascii_alphanumeric())
            {
                next_pos = Some(after_and);
            } else if let Some(after_to) = starts_with_chars(chars, conn, "to")
                && chars.get(after_to).is_none_or(|c| !c.ch.is_ascii_alphanumeric())
            {
                next_pos = Some(after_to);
            }
            if let Some(mut np) = next_pos {
                np = skip_ws(chars, np);
                if let Some(after_rep) = starts_with_chars(chars, np, kw) {
                    np = skip_ws(chars, after_rep);
                }
                j = np;
            } else {
                break;
            }
        }
        if saw_unit {
            hits.extend(local_hits);
        }
        i = after_kw;
    }

    dedup_overlapping_spans(hits)
}

pub(crate) fn clean_link_label(s: &str) -> String {
    s.trim()
        .trim_matches(|c: char| {
            c.is_whitespace()
                || ".,;:()[]{}<>\"'“”‘’«»，。；：、（）【】《》".contains(c)
        })
        .to_string()
}

pub(crate) fn label_is_url_like(label: &str, uri: &str) -> bool {
    let clean = clean_link_label(label);
    let low_lbl: String = clean
        .chars()
        .filter(|c| !c.is_whitespace())
        .map(|c| c.to_ascii_lowercase())
        .collect();
    if low_lbl.is_empty() {
        return false;
    }
    if low_lbl.contains("://") || low_lbl.contains('@') || low_lbl.starts_with("www.") {
        return true;
    }
    let trimmed_uri = uri.trim();
    let uri_body = trimmed_uri
        .split_once("://")
        .map(|(_, rest)| rest)
        .or_else(|| trimmed_uri.strip_prefix("mailto:"))
        .unwrap_or(trimmed_uri)
        .trim_end_matches('/')
        .to_ascii_lowercase();
    low_lbl.len() >= 4
        && (low_lbl.contains('.') || low_lbl.contains('/'))
        && (uri_body.contains(&low_lbl) || low_lbl.contains(&uri_body))
}

fn is_url_embedded_match(chars: &[PlacedChar], a: usize, b: usize) -> bool {
    if a > 0 {
        let prev = chars[a - 1].ch;
        if prev.is_ascii_alphanumeric() || matches!(prev, '/' | ':' | '@' | '_') {
            return true;
        }
        if prev == '.' && a >= 2 && chars[a - 2].ch.is_ascii_alphanumeric() {
            return true;
        }
    }
    if let Some(next) = chars.get(b).map(|c| c.ch) {
        if next.is_ascii_alphanumeric() || matches!(next, '/' | '@' | '_') {
            return true;
        }
        if next == '.' && chars.get(b + 1).is_some_and(|c| c.ch.is_ascii_alphanumeric() || c.ch == '/') {
            return true;
        }
    }
    false
}

/// 定位非 URL 可见标签（如 "GitHub"、"project page"）在译文中的精确位置，
/// 严格排除嵌套在明文网址内部（如 `https://github.com/...`）或其它英文单词内部的误匹配。
fn find_uri_label_spans(chars: &[PlacedChar], label: &str) -> Vec<(usize, usize)> {
    let clean = clean_link_label(label);
    if clean.chars().count() < 2 {
        return vec![];
    }
    find_anchor_spans(chars, &clean)
        .into_iter()
        .filter(|&(a, b)| !is_url_embedded_match(chars, a, b))
        .collect()
}

fn join_label_fragments(fragments: &[&str]) -> String {
    let mut out = String::new();
    for frag in fragments {
        let t = frag.trim();
        if t.is_empty() {
            continue;
        }
        if out.ends_with('-') && t.chars().next().is_some_and(|c| c.is_ascii_alphabetic()) {
            out.pop();
            out.push_str(t);
        } else {
            if !out.is_empty() {
                out.push(' ');
            }
            out.push_str(t);
        }
    }
    out
}

fn source_label_chars(target: &LocatedTarget, glyphs: &[&crate::trace::Glyph]) -> Vec<PlacedChar> {
    let mut src_chars = Vec::new();
    for &id in &target.glyph_ids {
        let g = glyphs[id];
        if let Some(u) = &g.unicode {
            for ch in u.chars() {
                src_chars.push(PlacedChar { ch, bbox: g.bbox });
            }
        }
    }
    src_chars
}

fn uri_clusters(uri:&str,indices:&[usize],parts:&BTreeMap<usize,(Rect,&str)>)->Vec<Vec<usize>> {
    let mut ordered: Vec<usize> = indices.to_vec();
    // Use a total order. Pairwise vertical tolerances in a sort comparator
    // are not transitive for lines of different heights.
    ordered.sort_by(|a,b| {
        let (ra,rb)=(parts[a].0,parts[b].0);
        ra[1].total_cmp(&rb[1]).then_with(||ra[0].total_cmp(&rb[0]))
    });

    // 将同一 URI 的相邻折行碎片归并为逻辑热点实例，但绝不把独立可见标签（如 "GitHub"）与独立明文网址合并
    let mut clusters: Vec<Vec<usize>> = Vec::new();
    for idx in ordered {
        let cur = &parts[&idx];
        let merge_with_prev = if let Some(last_cluster) = clusters.last() {
            let prev = &parts[last_cluster.last().unwrap()];
            let adj = academic::neighbors(prev.0, cur.0);
            let prev_is_url = label_is_url_like(prev.1, uri);
            let cur_is_url = label_is_url_like(cur.1, uri);
            let joined_no_ws: String = last_cluster
                .iter()
                .chain(std::iter::once(&idx))
                .flat_map(|&i| parts[&i].1.chars().filter(|c| !c.is_whitespace()))
                .collect();
            let combined_is_url = label_is_url_like(&joined_no_ws, uri);
            let repeated = clean_link_label(prev.1)==clean_link_label(cur.1);
            let wrapped=(prev.0[1]-cur.0[1]).abs()>0.55*(prev.0[3]-prev.0[1]).max(1.);
            let uri_body=uri.split_once("://").map_or(uri,|(_,u)|u).trim_end_matches('/');
            let continuous=uri.contains(joined_no_ws.trim_end_matches('.')) ||
                joined_no_ws.trim_end_matches('.')==uri_body;
            // A nearby URL is not part of a label merely because both are linked.
            let includes_lead_in=|label:&str|{
                let s=normalize_no_space(label);
                let s=s.trim_end_matches('.');
                !uri_body.is_empty() && s.ends_with(uri_body) &&
                    ![uri,uri_body].iter().any(|v|s==v.trim_end_matches('/'))
            };
            let sentence_wrap=wrapped && combined_is_url &&
                (includes_lead_in(prev.1) || includes_lead_in(cur.1));
            adj && !repeated && (continuous || sentence_wrap ||
                (wrapped && !prev_is_url && !cur_is_url))
        } else {
            false
        };
        if merge_with_prev {
            clusters.last_mut().unwrap().push(idx);
        } else {
            clusters.push(vec![idx]);
        }
    }

    clusters
}

/// Reconstruct logical visible labels from actual page glyphs and annotation
/// geometry. A wrapped URL, including its lead-in, can become one annotation.
pub(crate) fn uri_labels<'a>(tr:&'a Trace,translated:Option<&crate::locate::Plan>)->BTreeMap<(&'a str,String),usize> {
    let atoms=crate::extract::atoms(tr);
    let mut groups=BTreeMap::<&str,Vec<(Rect,String)>>::new();
    for link in &tr.links {
        if let Some(uri)=link.uri.as_deref(){
            let area=pdf_rect_to_view_rot(tr.crop_box,tr.rotation,link.rect);
            groups.entry(uri).or_default().push((area,text_inside_rect(tr,area)));
        }
    }
    let mut labels=BTreeMap::new();
    for (uri,items) in groups {
        let parts=items.iter().enumerate().map(|(i,(area,s))|(i,(*area,s.as_str()))).collect();
        for group in uri_clusters(uri,&(0..items.len()).collect::<Vec<_>>(),&parts){
            let fragments=group.iter().map(|&i|items[i].1.as_str()).collect::<Vec<_>>();
            let mut text=normalize_no_space(&clean_link_label(&join_label_fragments(&fragments)));
            if text.is_empty() || label_is_url_like(&text,uri) {continue}
            // Whole-entry labels can be translated. Require the complete
            // destination text only when the source hotspot owned every glyph.
            if let Some(plan)=translated {
                for (_,row) in &plan.rows {
                    if row.p!=tr.page || row.dst.is_empty() ||
                       normalize_no_space(&clean_link_label(&row.src))!=text {continue}
                    let Some([a,b])=row.glyphs else {continue};
                    if atoms[a..b].iter().all(|atom| {
                        let [x,y,u,v]=atom.g.bbox;
                        group.iter().any(|&i|rect_contains_point(items[i].0,[(x+u)*0.5,(y+v)*0.5]))
                    }){
                        text=normalize_no_space(&clean_link_label(&row.dst));
                        break
                    }
                }
            }
            if !text.is_empty() {
                *labels.entry((uri,text)).or_insert(0)+=1;
            }
        }
    }
    labels
}

fn relocate_uri_group(
    uri: &str,
    indices: &[usize],
    parsed: &[ParsedLink],
    target: &LocatedTarget,
    glyphs: &[&crate::trace::Glyph],
    layout: &LayoutResult,
) -> Vec<(Vec<usize>, Vec<Rect>)> {
    let parts=indices.iter().map(|&i|(i,(parsed[i].view_rect,parsed[i].label.as_str()))).collect();
    let clusters=uri_clusters(uri,indices,&parts);
    let mut url_clusters: Vec<Vec<usize>> = Vec::new();
    let mut label_clusters: Vec<(Vec<usize>, String)> = Vec::new();
    for cl in clusters {
        let frags: Vec<&str> = cl.iter().map(|&i| parsed[i].label.as_str()).collect();
        let joined = join_label_fragments(&frags);
        let joined_compact: String = frags
            .iter()
            .flat_map(|s| s.chars().filter(|c| !c.is_whitespace()))
            .collect();
        if label_is_url_like(&joined_compact, uri) || label_is_url_like(&joined, uri) {
            url_clusters.push(cl);
        } else {
            label_clusters.push((cl, joined));
        }
    }

    let mut assigned = Vec::new();
    if !url_clusters.is_empty() {
        let hits = find_uri_spans(&layout.chars, uri);
        if hits.len() == url_clusters.len() {
            for (cl, (a, b)) in url_clusters.into_iter().zip(hits) {
                let rects = span_to_line_rects(&layout.chars, a, b);
                if !rects.is_empty() {
                    assigned.push((cl, rects));
                }
            }
        }
    }

    let src_chars = source_label_chars(target,glyphs);
    for (cl, joined) in label_clusters {
        if normalize_no_space(&clean_link_label(&target.src))==normalize_no_space(&clean_link_label(&joined))
            && !label_is_url_like(&target.dst,uri) && !layout.chars.is_empty() {
            assigned.push((cl,span_to_line_rects(&layout.chars,0,layout.chars.len())));
            continue;
        }
        let dst_hits = find_uri_label_spans(&layout.chars, &joined);
        let src_hits = find_uri_label_spans(&src_chars,&joined);
        // Every visible occurrence matters, including unlinked labels and
        // identical labels pointing elsewhere. Never collapse two onto one.
        let chosen = if src_hits.len()==dst_hits.len() && !src_hits.is_empty() {
            let mut ranks=src_hits.iter().enumerate().filter(|(_, (a,b))| {
                src_chars[*a..*b].iter().all(|pc|{
                    let [x,y,u,v]=pc.bbox;
                    cl.iter().any(|&i|rect_contains_point(parsed[i].view_rect,[(x+u)*0.5,(y+v)*0.5]))
                })
            }).map(|(rank,_)|rank);
            match (ranks.next(),ranks.next()) {
                (Some(rank),None)=>Some(dst_hits[rank]),
                _=>None,
            }
        } else {None};
        if let Some((a, b)) = chosen {
            let rects = span_to_line_rects(&layout.chars, a, b);
            if !rects.is_empty() {
                assigned.push((cl, rects));
            }
        }
    }
    assigned
}

fn find_uri_spans(chars: &[PlacedChar], uri: &str) -> Vec<(usize, usize)> {
    let trimmed = uri.trim();
    let stripped = trimmed
        .split_once("://")
        .map(|(_, rest)| rest)
        .or_else(|| trimmed.strip_prefix("mailto:"))
        .unwrap_or(trimmed);
    let mut candidates = vec![trimmed.to_string(), stripped.to_string()];
    let no_slash = stripped.trim_end_matches('/');
    if no_slash != stripped {
        candidates.push(no_slash.to_string());
    }
    for cand in candidates {
        if cand.len() >= 4 {
            let h = find_anchor_spans(chars, &cand);
            if !h.is_empty() {
                return h;
            }
        }
    }
    vec![]
}

/// 将字符区间按行拆分为 1 个或多个同行矩形（跨行时绝不合并为覆盖无关文字的大矩形）。
fn span_to_line_rects(chars: &[PlacedChar], a: usize, b: usize) -> Vec<Rect> {
    if a >= b || b > chars.len() {
        return vec![];
    }
    let mut out = Vec::new();
    let mut cur = chars[a].bbox;
    let mut cur_y = cur[1];
    let mut cur_h = (cur[3] - cur[1]).max(1.0);
    for pc in &chars[a + 1..b] {
        if (pc.bbox[1] - cur_y).abs() > cur_h * 0.65 {
            out.push([cur[0] - 0.5, cur[1] - 0.5, cur[2] + 0.5, cur[3] + 0.5]);
            cur = pc.bbox;
            cur_y = cur[1];
            cur_h = (cur[3] - cur[1]).max(1.0);
        } else {
            cur = rect_union(cur, pc.bbox);
        }
    }
    out.push([cur[0] - 0.5, cur[1] - 0.5, cur[2] + 0.5, cur[3] + 0.5]);
    out
}

/// 在已重写的文档上更新受影响链接的 `/Rect`，并安全合并可合并的跨行引文碎片。
pub fn relocate_page_links(
    doc: &mut Document,
    trace: &Trace,
    targets: &[LocatedTarget],
    layouts: &HashMap<usize, LayoutResult>,
) -> Result<LinkReport> {
    let parsed: Vec<ParsedLink> = trace
        .links
        .iter()
        .enumerate()
        .map(|(index, link)| {
            let view_rect = pdf_rect_to_view_rot(trace.crop_box, trace.rotation, link.rect);
            let label = text_inside_rect(trace, view_rect);
            let named_dest = extract_named_dest(doc, link.annot_ref, &link.destination);
            let uri = link.uri.clone();
            ParsedLink {
                index,
                link: link.clone(),
                view_rect,
                label,
                named_dest,
                uri,
            }
        })
        .collect();

    let total_before = parsed.len();
    let mut items = Vec::with_capacity(total_before);
    let mut preserved_untouched = 0usize;
    let mut relocated = 0usize;
    let mut merged_fragments = 0usize;
    let mut unresolved = 0usize;

    // 归属到各个被替换条目
    let mut by_entry_dest: BTreeMap<(usize, String), Vec<usize>> = BTreeMap::new();
    let mut owned_by: HashMap<usize, usize> = HashMap::new();

    for pl in &parsed {
        let cx = (pl.view_rect[0] + pl.view_rect[2]) * 0.5;
        let cy = (pl.view_rect[1] + pl.view_rect[3]) * 0.5;
        let mut owners: Vec<usize> = targets
            .iter()
            .filter(|t|layouts.contains_key(&t.entry))
            .filter(|t| {
                let box_union = rect_union(t.rect, t.glyph_bbox);
                let expanded = [
                    box_union[0] - 2.0,
                    box_union[1] - 2.0,
                    box_union[2] + 2.0,
                    box_union[3] + 2.0,
                ];
                rect_contains_point(expanded, [cx, cy])
            })
            .map(|t| t.entry)
            .collect();
        if pl.uri.is_some() && !pl.label.is_empty() {
            // The centre of a wide annotation may lie outside its text.
            let covered:HashSet<_>=trace.shows.iter().flat_map(|s|&s.glyphs).filter_map(|g|{
                let [x,y,u,v]=g.bbox;
                rect_contains_point(pl.view_rect,[(x+u)*0.5,(y+v)*0.5]).then_some(g.id)
            }).collect();
            let actual:Vec<_>=targets.iter().filter(|t|layouts.contains_key(&t.entry) &&
                t.glyph_ids.iter().any(|id|covered.contains(id))).map(|t|t.entry).collect();
            if !actual.is_empty(){owners=actual;}
        }
        if owners.len() == 1 {
            let entry = owners[0];
            owned_by.insert(pl.index, entry);
            by_entry_dest
                .entry((entry, pl.link.destination.clone()))
                .or_default()
                .push(pl.index);
        }
    }

    // 决定每组同目标链接的新矩形或合并删除列表
    let mut new_rects: HashMap<usize, Rect> = HashMap::new();
    let mut more: BTreeMap<usize, Vec<Rect>> = BTreeMap::new();
    let mut merged_away: HashSet<usize> = HashSet::new();
    let mut status_map: HashMap<usize, String> = HashMap::new();

    let glyphs:Vec<_>=trace.shows.iter().flat_map(|s|s.glyphs.iter()).collect();
    let mut paragraphs=HashMap::new();
    for ((entry, _dest), indices) in &by_entry_dest {
        let Some(layout) = layouts.get(entry) else {
            continue;
        };
        let first = &parsed[indices[0]];
        let named = first.named_dest.as_deref().unwrap_or("");

        let target=targets.iter().find(|t|t.entry==*entry).ok_or_else(||anyhow::anyhow!("missing link owner"))?;
        let paragraph=paragraphs.entry(*entry).or_insert_with(||academic::Paragraph::new(target,&glyphs,layout));
        let assignments=if let Some(uri)=first.uri.as_deref() {
            Some(relocate_uri_group(uri,indices,&parsed,target,&glyphs,layout))
        }else if named.starts_with("cite.") {
            paragraph.citations(indices,&parsed,&glyphs,layout)
        }else if let Some(abbr)=named.strip_prefix("glo:"){
            paragraph.glossary(abbr,indices,&parsed,&glyphs,layout)
        }else if named.starts_with("Hfootnote.") {
            Some(indices.iter().filter_map(|&idx|academic::footnote(&parsed[idx].label,layout)
                .map(|r|(vec![idx],vec![r]))).collect())
        }else if let [idx]=indices.as_slice() {
            academic::toc(&parsed[*idx],target,layout).map(|area|vec![(vec![*idx],vec![area])])
        }else{None};
        if let Some(assigned)=assignments {
            for (ids,areas) in assigned {
                let count=ids.len().min(areas.len());
                if count==0 {continue}
                for n in 0..count{
                    new_rects.insert(ids[n],areas[n]);
                    status_map.insert(ids[n],"relocated".into());
                }
                if areas.len()>count{more.insert(ids[count-1],areas[count..].to_vec());}
                for &dup in &ids[count..]{
                    merged_away.insert(dup);
                    new_rects.insert(dup,areas[0]);
                    status_map.insert(dup,"merged".into());
                }
            }
            continue;
        }

        // 1. 尝试整组联合匹配（URI 链接、术语 glo:*、跨行作者-年份引文组）
        let mut group_hits: Vec<(usize, usize)> = Vec::new();
        if named.starts_with("glo:") {
            group_hits = find_glossary_spans(&layout.chars, &named[4..]);
        } else if indices.len() >= 2 {
            // 组合所有碎片的文本尝试多种常见学术引文写法
            let joined_comma = indices
                .iter()
                .map(|&i| parsed[i].label.trim().trim_end_matches(',').to_string())
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join(", ");
            let joined_plain = indices
                .iter()
                .map(|&i| parsed[i].label.trim().to_string())
                .collect::<Vec<_>>()
                .join("");
            let last_lbl = parsed[*indices.last().unwrap()].label.trim();
            let first_lbl = parsed[indices[0]].label.trim().trim_end_matches(',');
            for cand in [
                format!("[{joined_comma}]"),
                joined_comma.clone(),
                joined_plain,
                format!("{first_lbl}, {last_lbl}"),
                format!("{first_lbl} [{last_lbl}]"),
            ] {
                if cand.len() >= 4 {
                    let h = find_anchor_spans(&layout.chars, &cand);
                    if h.len() == 1 {
                        group_hits = h;
                        break;
                    }
                }
            }
        }

        if group_hits.len() == 1 {
            let (a, b) = group_hits[0];
            let line_rects = span_to_line_rects(&layout.chars, a, b);
            if !line_rects.is_empty() {
                // 若译文引文跨行且原链接有足够碎片，按行一对一映射；多余碎片安全合并
                let assign_n = line_rects.len().min(indices.len());
                for k in 0..assign_n {
                    new_rects.insert(indices[k], line_rects[k]);
                    status_map.insert(indices[k], "relocated".to_string());
                }
                if line_rects.len()>assign_n {
                    more.insert(indices[assign_n-1],line_rects[assign_n..].to_vec());
                }
                for &dup in &indices[assign_n..] {
                    merged_away.insert(dup);
                    new_rects.insert(dup, line_rects[0]);
                    status_map.insert(dup, "merged".to_string());
                }
                continue;
            }
        }

        // 2. 逐碎片独立匹配（支持同段落内同一文献多次独立出现时按顺序一对一绑定）
        let mut per_item_hits: Vec<(usize, Vec<(usize, usize)>)> = Vec::with_capacity(indices.len());
        for &idx in indices {
            let pl = &parsed[idx];
            let lbl = pl.label.trim();
            let clean_num = lbl.trim_matches(|c: char| {
                matches!(c, ',' | ';' | '.' | '[' | ']' | '(' | ')' | ' ' | '，' | '；' | '。' | '、')
            });
            let hits = if !clean_num.is_empty()
                && clean_num.chars().all(|c| c.is_ascii_digit())
                && named.starts_with("cite.")
            {
                find_numeric_cite_spans(&layout.chars, clean_num)
            } else if let Some((kind_prefix, _)) = named.split_once('.')
                && is_prefixed_ref_target(kind_prefix, clean_num)
            {
                let mut h = find_prefixed_ref_spans(&layout.chars, kind_prefix, clean_num);
                if h.is_empty()
                    && clean_num.len() >= 2
                    && !clean_num.chars().all(|c| c.is_ascii_digit())
                {
                    h = find_bounded_anchor_spans(&layout.chars, clean_num);
                }
                h
            } else if lbl.len() >= 2 {
                let mut h = find_anchor_spans(&layout.chars, lbl);
                if h.is_empty() && clean_num.len() >= 2 && clean_num != lbl {
                    h = find_bounded_anchor_spans(&layout.chars, clean_num);
                }
                h
            } else {
                vec![]
            };
            per_item_hits.push((idx, hits));
        }

        // 若同组全部链接命中完全相同的候选集合且数量刚好一一对应，按顺序配对
        let one_to_one = indices.len() > 1
            && per_item_hits
                .iter()
                .all(|(_, h)| h.len() == indices.len() && *h == per_item_hits[0].1);
        if one_to_one {
            for (pos, (idx, hits)) in per_item_hits.into_iter().enumerate() {
                let line_rects = span_to_line_rects(&layout.chars, hits[pos].0, hits[pos].1);
                if let Some(&rect) = line_rects.first() {
                    new_rects.insert(idx, rect);
                    if line_rects.len()>1 { more.insert(idx, line_rects[1..].to_vec()); }
                    status_map.insert(idx, "relocated".to_string());
                } else {
                    status_map.insert(idx, "unresolved_kept_original".to_string());
                }
            }
        } else {
            for (idx, hits) in per_item_hits {
                if hits.len() == 1 {
                    let line_rects = span_to_line_rects(&layout.chars, hits[0].0, hits[0].1);
                    if let Some(&rect) = line_rects.first() {
                        new_rects.insert(idx, rect);
                    if line_rects.len()>1 { more.insert(idx, line_rects[1..].to_vec()); }
                        status_map.insert(idx, "relocated".to_string());
                        continue;
                    }
                }
                status_map.insert(idx, "unresolved_kept_original".to_string());
            }
        }
    }

    // 实际应用到 PDF 注释对象

    for pl in &parsed {
        let entry = owned_by.get(&pl.index).copied();
        if entry.is_none() {
            preserved_untouched += 1;
            items.push(LinkAuditItem {
                annot_ref: pl.link.annot_ref,
                destination: pl.link.destination.clone(),
                original_label: pl.label.clone(),
                status: "preserved_untouched".to_string(),
                entry: None,
                old_rect_view: pl.view_rect,
                new_rect_view: Some(pl.view_rect),
            });
            continue;
        }
        let st = status_map
            .get(&pl.index)
            .cloned()
            .unwrap_or_else(|| "unresolved_kept_original".to_string());
        if merged_away.contains(&pl.index) {
            merged_fragments += 1;
            items.push(LinkAuditItem {
                annot_ref: pl.link.annot_ref,
                destination: pl.link.destination.clone(),
                original_label: pl.label.clone(),
                status: st,
                entry,
                old_rect_view: pl.view_rect,
                new_rect_view: new_rects.get(&pl.index).copied(),
            });
        } else if let Some(&rect_view) = new_rects.get(&pl.index) {
            relocated += 1;
            items.push(LinkAuditItem {
                annot_ref: pl.link.annot_ref,
                destination: pl.link.destination.clone(),
                original_label: pl.label.clone(),
                status: st,
                entry,
                old_rect_view: pl.view_rect,
                new_rect_view: Some(rect_view),
            });
        } else {
            unresolved += 1;
            items.push(LinkAuditItem {
                annot_ref: pl.link.annot_ref,
                destination: pl.link.destination.clone(),
                original_label: pl.label.clone(),
                status: st,
                entry,
                old_rect_view: pl.view_rect,
                new_rect_view: None,
            });
        }
    }

    // Each translated line needs a real hit area. Rebuild only this page's
    // annotation array, including direct annotations. Never edit a link
    // dictionary or array that may be shared with a different page.
    let added_fragments:usize=more.values().map(Vec::len).sum();
    if !new_rects.is_empty() {
        let original=doc.get_dictionary(trace.page_ref)?.get_deref(b"Annots",doc)?.as_array()?.clone();
        let mut out=Vec::with_capacity(original.len()+added_fragments);
        let mut link_index=0usize;
        for obj in original {
            let entry=doc.dereference(&obj)?.1;
            let Ok(dict)=entry.as_dict() else {out.push(obj);continue};
            if !matches!(dict.get(b"Subtype").and_then(Object::as_name),Ok(b"Link")) ||
                !(dict.has(b"Dest") || dict.has(b"A")) {
                out.push(obj);
                continue;
            }
            let idx=link_index;
            link_index+=1;
            if merged_away.contains(&idx) {continue}
            let Some(&rect)=new_rects.get(&idx) else {out.push(obj);continue};
            let mut relocated_dict=dict.clone();
            // PDF readers can give QuadPoints priority over Rect. Neither the
            // old quadrilateral nor its old appearance describes the new line.
            relocated_dict.remove(b"QuadPoints");
            relocated_dict.remove(b"AP");
            for (part,&r) in std::iter::once(&rect).chain(more.get(&idx).into_iter().flatten()).enumerate(){
                let mut link=relocated_dict.clone();
                if part>0 {link.remove(b"NM");}
                let pdf_r=view_rect_to_pdf_rot(trace.crop_box,trace.rotation,r);
                link.set("Rect",pdf_r.into_iter().map(Object::Real).collect::<Vec<_>>());
                out.push(Object::Reference(doc.add_object(link)));
            }
        }
        anyhow::ensure!(link_index==total_before,"link index disagrees with page annotations");
        doc.get_dictionary_mut(trace.page_ref)?.set("Annots",out);
    }
    let total_after=total_before-merged_fragments+added_fragments;
    Ok(LinkReport {
        total_before,
        total_after,
        preserved_untouched,
        relocated,
        merged_fragments,
        added_fragments,
        unresolved,
        items,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn placed(s: &str) -> Vec<PlacedChar> {
        s.chars()
            .enumerate()
            .map(|(i, ch)| PlacedChar {
                ch,
                bbox: [i as f64, 0.0, (i + 1) as f64, 10.0],
            })
            .collect()
    }

    fn slice_text(chars: &[PlacedChar], (a, b): (usize, usize)) -> String {
        chars[a..b].iter().map(|c| c.ch).collect()
    }

    #[test]
    fn roman_section_and_table_refs_do_not_collide() {
        let c1 = placed("第 II 节概述背景；第 III 节探讨架构；第 IV 节阐述训练。");
        let h_ii = find_prefixed_ref_spans(&c1, "section", "II");
        let h_iii = find_prefixed_ref_spans(&c1, "section", "III");
        let h_iv = find_prefixed_ref_spans(&c1, "section", "IV");
        assert_eq!(h_ii.len(), 1);
        assert_eq!(slice_text(&c1, h_ii[0]), "第 II 节");
        assert_eq!(h_iii.len(), 1);
        assert_eq!(slice_text(&c1, h_iii[0]), "第 III 节");
        assert_eq!(h_iv.len(), 1);
        assert_eq!(slice_text(&c1, h_iv[0]), "第 IV 节");

        let c2 = placed("第 V 节和第 VI 节回顾评估；第 VII 节总结挑战。");
        assert_eq!(find_prefixed_ref_spans(&c2, "section", "V").len(), 1);
        assert_eq!(find_prefixed_ref_spans(&c2, "section", "VI").len(), 1);
        assert_eq!(find_prefixed_ref_spans(&c2, "section", "VII").len(), 1);

        let c3 = placed("表 I 概述模型，表 V 与表 X 汇总基准结果。");
        assert_eq!(find_prefixed_ref_spans(&c3, "table", "I").len(), 1);
        assert_eq!(find_prefixed_ref_spans(&c3, "table", "V").len(), 1);
        assert_eq!(find_prefixed_ref_spans(&c3, "table", "X").len(), 1);
    }

    #[test]
    fn enumerated_and_subsection_refs_and_negative_guards() {
        let c1 = placed("详见第 V 和 VI 节，以及表 I 和 II。");
        assert_eq!(find_prefixed_ref_spans(&c1, "section", "V").len(), 1);
        assert_eq!(find_prefixed_ref_spans(&c1, "section", "VI").len(), 1);
        assert_eq!(find_prefixed_ref_spans(&c1, "table", "I").len(), 1);
        assert_eq!(find_prefixed_ref_spans(&c1, "table", "II").len(), 1);

        let c2 = placed("如第 IV 节与第 IV-B 节所述，参见公式 1 和图 2–3。");
        let h_iv = find_prefixed_ref_spans(&c2, "section", "IV");
        let h_ivb = find_prefixed_ref_spans(&c2, "subsection", "IV-B");
        assert_eq!(h_iv.len(), 1);
        assert_eq!(slice_text(&c2, h_iv[0]), "第 IV 节");
        assert_eq!(h_ivb.len(), 1);
        assert_eq!(slice_text(&c2, h_ivb[0]), "第 IV-B 节");
        assert_eq!(find_prefixed_ref_spans(&c2, "equation", "1").len(), 1);
        assert_eq!(find_prefixed_ref_spans(&c2, "figure", "2").len(), 1);
        assert_eq!(find_prefixed_ref_spans(&c2, "figure", "3").len(), 1);

        // 负样本：“第 2 个模型”不应命中 section 2
        let c3 = placed("第 2 个模型表现最佳，见第 2 和 3 个样本。");
        assert!(find_prefixed_ref_spans(&c3, "section", "2").is_empty());
        assert!(find_prefixed_ref_spans(&c3, "section", "3").is_empty());
    }

    #[test]
    fn uri_visible_label_does_not_bind_to_plain_url() {
        let uri = "https://github.com/org/repo";
        assert!(!label_is_url_like("GitHub", uri));
        assert!(!label_is_url_like("project page", uri));
        assert!(label_is_url_like("https://github.com/org/repo", uri));
        assert!(label_is_url_like("github.com/org/repo", uri));

        let c1 = placed("代码可在 GitHub（https://github.com/org/repo）获取。");
        let hits = find_uri_label_spans(&c1, "GitHub");
        assert_eq!(hits.len(), 1);
        assert_eq!(slice_text(&c1, hits[0]), "GitHub");

        let c2 = placed("代码可在 github（https://github.com/org/repo）获取。");
        let hits2 = find_uri_label_spans(&c2, "github");
        assert_eq!(hits2.len(), 1);
        assert_eq!(slice_text(&c2, hits2[0]), "github");

        // 译文丢弃了 "GitHub" 仅剩明文网址时，绝不误绑到明文网址
        let c3 = placed("代码可在 https://github.com/org/repo 获取。");
        assert!(find_uri_label_spans(&c3, "GitHub").is_empty());
        assert!(find_uri_label_spans(&c3, "github").is_empty());
    }
}

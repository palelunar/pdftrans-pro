//! 中英混排断行与框内自适应排版，支持多字体回退链（主字体 + 数学/符号回退字体），
//! 精确输出每行起点与每字符视口包围框（供内容流写入与链接重定位共享）。
mod contents;
use crate::{embed::FontChain, geometry::Rect, locate::LocatedTarget};
use anyhow::{Result, bail, ensure};
use serde::Serialize;

pub const SUP_SCALE: f64 = 0.70;
pub const SUP_RISE_RATIO: f64 = 0.36;
pub const SUB_DROP_RATIO: f64 = 0.16;

fn is_zero(v: &usize) -> bool {
    *v == 0
}

fn is_zero_f64(v: &f64) -> bool {
    v.abs() < 1e-9
}

#[derive(Debug, Clone, Serialize)]
pub struct PlacedLine {
    #[serde(skip)]
    pub stops: std::collections::BTreeMap<usize, f64>,
    pub text: String,
    /// 行起点在视口坐标系中的坐标 (x, baseline_y)（自顶向下，单位 pt）
    pub x: f64,
    pub baseline_y: f64,
    pub width: f64,
    /// 本行前 `bold_chars` 个 Unicode 字符使用粗体/标题字体链渲染
    #[serde(default, skip_serializing_if = "is_zero")]
    pub bold_chars: usize,
    /// 本行内使用矢量上标渲染的字符区间 `[start_char, end_char)`
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sup_ranges: Vec<[usize; 2]>,
    /// 本行上标基线抬升量（视口坐标系向上 pt）
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub sup_rise: f64,
    /// 本行内使用矢量下标渲染的字符区间 `[start_char, end_char)`
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sub_ranges: Vec<[usize; 2]>,
    /// 本行下标基线沉降量（视口坐标系向下 pt）
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub sub_drop: f64,
}

#[derive(Debug, Clone)]
pub struct PlacedChar {
    pub ch: char,
    /// 视口坐标系中的字符包围框 [x0, y0, x1, y1]
    pub bbox: Rect,
}

#[derive(Debug, Clone)]
pub struct LayoutResult {
    pub font_size: f64,
    pub source_size: f64,
    pub shrink_ratio: f64,
    pub lineheight: f64,
    pub lines: Vec<PlacedLine>,
    pub chars: Vec<PlacedChar>,
}

const OPENING_PUNCT: &str = "（([【《「『“‘";
const CLOSING_PUNCT: &str = "，。！？、：；,.!?;:）)]】》」』”’%％";

fn is_opening(c: char) -> bool {
    OPENING_PUNCT.contains(c)
}

fn is_closing(c: char) -> bool {
    CLOSING_PUNCT.contains(c)
}

fn is_combining_mark(c: char) -> bool {
    matches!(c as u32, 0x0300..=0x036F | 0x1AB0..=0x1AFF | 0x20D0..=0x20FF)
}

/// 将一段文字切分为不可随意劈开的排版原子（保留英文单词、数值、方括号引文如 `[1, 2]` 及避头尾标点）。
fn tokenize_units(paragraph: &str) -> Vec<String> {
    let chars: Vec<char> = paragraph.chars().collect();
    let mut raw_tokens: Vec<String> = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        // Keep a reference label and its number on the same baseline. Splitting
        // "表 3" used to leave only the prefix clickable on a narrow line.
        if matches!(c, '表' | '图' | '式') {
            let mut j = i + 1;
            while j < chars.len() && chars[j].is_whitespace() { j += 1; }
            let begin = j;
            while j < chars.len() && chars[j].is_ascii_digit() { j += 1; }
            if j > begin {
                while j + 1 < chars.len() && matches!(chars[j], '.' | '–' | '-')
                    && chars[j+1].is_ascii_digit() {
                    j += 1;
                    while j < chars.len() && chars[j].is_ascii_digit() { j += 1; }
                }
                raw_tokens.push(chars[i..j].iter().collect());
                i = j;
                continue;
            }
        }
        if c == '[' && i + 1 < chars.len() && chars[i + 1].is_ascii_digit() {
            let mut j = i + 1;
            while j < chars.len()
                && (chars[j].is_ascii_digit()
                    || matches!(chars[j], ',' | ';' | ' ' | '–' | '—' | '-' | '，' | '；' | '、'))
            {
                j += 1;
            }
            if j < chars.len() && chars[j] == ']' {
                raw_tokens.push(chars[i..=j].iter().collect());
                i = j + 1;
                continue;
            }
        }
        // 比较符号与紧跟的数值不断行（如 "< 10%"、"≤ 0.05"）
        if matches!(c, '<' | '>' | '≤' | '≥') {
            let mut k = i + 1;
            if k < chars.len() && chars[k] == ' ' {
                k += 1;
            }
            if k < chars.len() && (chars[k].is_ascii_digit() || matches!(chars[k], '+' | '-' | '−' | '±')) {
                let mut j = k + 1;
                while j < chars.len() {
                    let nc = chars[j];
                    if nc.is_ascii_alphanumeric() || nc == '_' || nc == '%' || nc == '％' {
                        j += 1;
                    } else if matches!(nc, '.' | '/' | ':' | '+' | '–' | '−' | '-' | '×')
                        && j + 1 < chars.len()
                        && chars[j + 1].is_ascii_alphanumeric()
                    {
                        j += 2;
                    } else {
                        break;
                    }
                }
                raw_tokens.push(chars[i..j].iter().collect());
                i = j;
                continue;
            }
        }
        let signed_num = matches!(c, '+' | '-' | '−' | '±')
            && i + 1 < chars.len()
            && chars[i + 1].is_ascii_digit();
        if c.is_ascii_alphanumeric() || c == '_' || signed_num {
            let mut j = i + 1;
            while j < chars.len() {
                let nc = chars[j];
                if nc.is_ascii_alphanumeric() || nc == '_' {
                    j += 1;
                } else if matches!(nc, '.' | '/' | ':' | '@' | '+' | '–' | '−' | '-' | '×')
                    && j + 1 < chars.len()
                    && (chars[j + 1].is_ascii_alphanumeric() || chars[j + 1] == '_')
                {
                    j += 2;
                } else {
                    break;
                }
            }
            raw_tokens.push(chars[i..j].iter().collect());
            i = j;
            continue;
        }
        if c.is_whitespace() {
            let mut j = i + 1;
            while j < chars.len() && chars[j].is_whitespace() {
                j += 1;
            }
            raw_tokens.push(chars[i..j].iter().collect());
            i = j;
            continue;
        }
        raw_tokens.push(c.to_string());
        i += 1;
    }

    let mut units: Vec<String> = Vec::new();
    for token in raw_tokens {
        let Some(first) = token.chars().next() else {
            continue;
        };
        if !units.is_empty() && (is_closing(first) || is_combining_mark(first)) {
            if units.last().is_some_and(|u| u.chars().all(char::is_whitespace)) {
                units.pop();
            }
            if let Some(last) = units.last_mut() {
                last.push_str(&token);
                continue;
            }
        }
        if let Some(last) = units.last_mut() {
            if last.chars().last().is_some_and(is_opening)
                && !token.chars().all(char::is_whitespace)
            {
                last.push_str(&token);
                continue;
            }
        }
        units.push(token);
    }
    units
}

/// 按粗体前缀字符数切分字符串为 (粗体段, 常规段)
pub fn split_by_chars(text: &str, count: usize) -> (&str, &str) {
    if count == 0 {
        return ("", text);
    }
    match text.char_indices().nth(count) {
        Some((byte_idx, _)) => (&text[..byte_idx], &text[byte_idx..]),
        None => (text, ""),
    }
}

pub fn is_in_ranges(idx: usize, ranges: &[[usize; 2]]) -> bool {
    ranges.iter().any(|&[a, b]| idx >= a && idx < b)
}

fn collect_local_sup_ranges(flags: &[bool]) -> Vec<[usize; 2]> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < flags.len() {
        if flags[i] {
            let start = i;
            while i < flags.len() && flags[i] {
                i += 1;
            }
            out.push([start, i]);
        } else {
            i += 1;
        }
    }
    out
}

fn measure_styled(
    text: &str,
    bold_chars: usize,
    sup_ranges: &[[usize; 2]],
    sub_ranges: &[[usize; 2]],
    body: &FontChain,
    heading: Option<&FontChain>,
    size: f64,
) -> Result<f64> {
    if sup_ranges.is_empty() && sub_ranges.is_empty() {
        if bold_chars == 0 || heading.is_none() {
            return body.measure_text(text, size);
        }
        let hc = heading.unwrap();
        let (b_part, r_part) = split_by_chars(text, bold_chars);
        let mut w = 0.0;
        if !b_part.is_empty() {
            w += hc.measure_text(b_part, size)?;
        }
        if !r_part.is_empty() {
            w += body.measure_text(r_part, size)?;
        }
        return Ok(w);
    }
    let mut w = 0.0;
    for (idx, ch) in text.chars().enumerate() {
        let font = if idx < bold_chars {
            heading.unwrap_or(body)
        } else {
            body
        };
        let sz = if is_in_ranges(idx, sup_ranges) || is_in_ranges(idx, sub_ranges) {
            size * SUP_SCALE
        } else {
            size
        };
        w += font.char_advance_em(ch)?.1 * sz;
    }
    Ok(w)
}

#[allow(clippy::type_complexity)]
pub fn wrap_lines_styled(
    text: &str,
    bold_prefix_chars: usize,
    sup_ranges: &[[usize; 2]],
    sub_ranges: &[[usize; 2]],
    body: &FontChain,
    heading: Option<&FontChain>,
    size: f64,
    max_width: f64,
) -> Result<Vec<(String, usize, Vec<[usize; 2]>, Vec<[usize; 2]>)>> {
    ensure!(max_width > 1.0 && size > 0.5, "invalid wrap width or size");
    let effective_bold = if heading.is_some() { bold_prefix_chars } else { 0 };
    let mut lines = Vec::new();
    let mut global_char_pos = 0usize;
    let paragraphs: Vec<&str> = text.split('\n').collect();
    for (p_idx, paragraph) in paragraphs.iter().enumerate() {
        let raw_units = tokenize_units(paragraph);
        let mut styled_units: Vec<(String, bool, usize)> = Vec::with_capacity(raw_units.len() + 1);
        for u in raw_units {
            let u_len = u.chars().count();
            let start = global_char_pos;
            let end = start + u_len;
            global_char_pos = end;
            if end <= effective_bold {
                styled_units.push((u, true, start));
            } else if start >= effective_bold {
                styled_units.push((u, false, start));
            } else {
                let split_at = effective_bold - start;
                let (b_part, r_part) = split_by_chars(&u, split_at);
                if !b_part.is_empty() {
                    styled_units.push((b_part.to_string(), true, start));
                }
                if !r_part.is_empty() {
                    styled_units.push((r_part.to_string(), false, start + split_at));
                }
            }
        }
        if p_idx + 1 < paragraphs.len() {
            global_char_pos += 1;
        }

        let mut line = String::new();
        let mut line_bold = 0usize;
        let mut line_sups: Vec<bool> = Vec::new();
        let mut line_subs: Vec<bool> = Vec::new();
        let mut used = 0.0;
        let flush_line = |line: &mut String,
                          line_bold: &mut usize,
                          line_sups: &mut Vec<bool>,
                          line_subs: &mut Vec<bool>,
                          used: &mut f64,
                          out: &mut Vec<(String, usize, Vec<[usize; 2]>, Vec<[usize; 2]>)>| {
            let trimmed = line.trim_end().to_string();
            let t_len = trimmed.chars().count();
            let bc = (*line_bold).min(t_len);
            let sr = collect_local_sup_ranges(&line_sups[..t_len.min(line_sups.len())]);
            let br = collect_local_sup_ranges(&line_subs[..t_len.min(line_subs.len())]);
            out.push((trimmed, bc, sr, br));
            line.clear();
            *line_bold = 0;
            line_sups.clear();
            line_subs.clear();
            *used = 0.0;
        };

        for (unit, is_bold, u_start) in styled_units {
            let font = if is_bold { heading.unwrap_or(body) } else { body };
            let is_space = unit.chars().all(char::is_whitespace);
            let mut adv = 0.0;
            for (k, ch) in unit.chars().enumerate() {
                let is_script = is_in_ranges(u_start + k, sup_ranges) || is_in_ranges(u_start + k, sub_ranges);
                let sz = if is_script { size * SUP_SCALE } else { size };
                adv += font.char_advance_em(ch)?.1 * sz;
            }
            if !is_space && adv > max_width + 0.25 {
                if !unit.starts_with('[') && unit.chars().count() > 1 {
                    for (k, ch) in unit.chars().enumerate() {
                        let is_sup = is_in_ranges(u_start + k, sup_ranges);
                        let is_sub = !is_sup && is_in_ranges(u_start + k, sub_ranges);
                        let cw = font.char_advance_em(ch)?.1 * if is_sup || is_sub { size * SUP_SCALE } else { size };
                        if !line.is_empty() && used + cw > max_width + 0.1 {
                            flush_line(&mut line, &mut line_bold, &mut line_sups, &mut line_subs, &mut used, &mut lines);
                        }
                        line.push(ch);
                        if is_bold {
                            line_bold += 1;
                        }
                        line_sups.push(is_sup);
                        line_subs.push(is_sub);
                        used += cw;
                    }
                    continue;
                }
                bail!("unit {unit:?} ({adv:.2}pt) exceeds line width {max_width:.2}pt");
            }
            if !line.is_empty() && used + adv > max_width + 0.1 {
                flush_line(&mut line, &mut line_bold, &mut line_sups, &mut line_subs, &mut used, &mut lines);
            }
            if line.is_empty() && is_space {
                continue;
            }
            for (k, ch) in unit.chars().enumerate() {
                let is_sup = is_in_ranges(u_start + k, sup_ranges);
                let is_sub = !is_sup && is_in_ranges(u_start + k, sub_ranges);
                line.push(ch);
                if is_bold {
                    line_bold += 1;
                }
                line_sups.push(is_sup);
                line_subs.push(is_sub);
            }
            used += adv;
        }
        flush_line(&mut line, &mut line_bold, &mut line_sups, &mut line_subs, &mut used, &mut lines);
    }
    Ok(lines)
}

fn align_factor(align: &str) -> f64 {
    match align {
        "center" => 0.5,
        "right" => 1.0,
        _ => 0.0,
    }
}

fn try_layout(
    target: &LocatedTarget,
    body: &FontChain,
    heading: Option<&FontChain>,
    size: f64,
    lineheight: f64,
) -> Result<Option<LayoutResult>> {
    let rect_w = (target.rect[2] - target.rect[0]).max(1.0);
    let rect_h = (target.rect[3] - target.rect[1]).max(1.0);
    let af = align_factor(&target.align);
    let total_chars = target.dst.chars().count();
    let bold_prefix = if heading.is_some() {
        target.bold_prefix_chars.min(total_chars)
    } else {
        0
    };
    let all_bold = bold_prefix >= total_chars && total_chars > 0;
    let primary = if all_bold {
        heading.unwrap_or(body).primary()
    } else {
        body.primary()
    };

    if target.one_line {
        let line_sups: Vec<[usize; 2]> = target
            .sup_ranges
            .iter()
            .filter_map(|&[a, b]| {
                let b2 = b.min(total_chars);
                (a < b2).then_some([a, b2])
            })
            .collect();
        let line_subs: Vec<[usize; 2]> = target
            .sub_ranges
            .iter()
            .filter_map(|&[a, b]| {
                let b2 = b.min(total_chars);
                (a < b2).then_some([a, b2])
            })
            .collect();
        let sup_rise = if line_sups.is_empty() { 0.0 } else { size * SUP_RISE_RATIO };
        let sub_drop = if line_subs.is_empty() { 0.0 } else { size * SUB_DROP_RATIO };
        let w = measure_styled(&target.dst, bold_prefix, &line_sups, &line_subs, body, heading, size)?;
        if w > rect_w + 0.6 {
            return Ok(None);
        }
        let x = target.rect[0] + (rect_w - w) * af;
        let baseline_y = target.baseline_y;
        let chars = layout_line_chars(
            &target.dst, bold_prefix, &line_sups, sup_rise, &line_subs, sub_drop, x, baseline_y, size, body, heading,
        )?;
        return Ok(Some(LayoutResult {
            font_size: size,
            source_size: target.source_size,
            shrink_ratio: size / target.source_size.max(0.1),
            lineheight,
            lines: vec![PlacedLine {
                stops: Default::default(),
                text: target.dst.clone(),
                x,
                baseline_y,
                width: w,
                bold_chars: bold_prefix,
                sup_ranges: line_sups,
                sup_rise,
                sub_ranges: line_subs,
                sub_drop,
            }],
            chars,
        }));
    }

    let Ok(wrapped) = wrap_lines_styled(
        &target.dst,
        bold_prefix,
        &target.sup_ranges,
        &target.sub_ranges,
        body,
        heading,
        size,
        rect_w,
    ) else {
        return Ok(None);
    };
    let steps = wrapped.len().saturating_sub(1) as f64;
    let font_h = (primary.ascent_em - primary.descent_em).max(1.0);
    let height = (font_h + steps * lineheight) * size;
    if height > rect_h + 0.5 {
        return Ok(None);
    }

    let mut lines = Vec::with_capacity(wrapped.len());
    let mut chars = Vec::new();
    for (idx, (text, bold_chars, line_sups, line_subs)) in wrapped.into_iter().enumerate() {
        let sup_rise = if line_sups.is_empty() { 0.0 } else { size * SUP_RISE_RATIO };
        let sub_drop = if line_subs.is_empty() { 0.0 } else { size * SUB_DROP_RATIO };
        let w = measure_styled(&text, bold_chars, &line_sups, &line_subs, body, heading, size)?;
        let x = target.rect[0] + (rect_w - w) * af;
        let baseline_y = target.rect[1] + (primary.ascent_em + idx as f64 * lineheight) * size;
        chars.extend(layout_line_chars(
            &text, bold_chars, &line_sups, sup_rise, &line_subs, sub_drop, x, baseline_y, size, body, heading,
        )?);
        lines.push(PlacedLine {
            stops: Default::default(),
            text,
            x,
            baseline_y,
            width: w,
            bold_chars,
            sup_ranges: line_sups,
            sup_rise,
            sub_ranges: line_subs,
            sub_drop,
        });
    }

    Ok(Some(LayoutResult {
        font_size: size,
        source_size: target.source_size,
        shrink_ratio: size / target.source_size.max(0.1),
        lineheight,
        lines,
        chars,
    }))
}

#[allow(clippy::too_many_arguments)]
fn layout_line_chars(
    text: &str,
    bold_chars: usize,
    sup_ranges: &[[usize; 2]],
    sup_rise: f64,
    sub_ranges: &[[usize; 2]],
    sub_drop: f64,
    start_x: f64,
    baseline_y: f64,
    size: f64,
    body: &FontChain,
    heading: Option<&FontChain>,
) -> Result<Vec<PlacedChar>> {
    let total = text.chars().count();
    let primary = if bold_chars >= total && total > 0 {
        heading.unwrap_or(body).primary()
    } else {
        body.primary()
    };
    let mut out = Vec::with_capacity(total);
    let mut cur_x = start_x;
    for (idx, ch) in text.chars().enumerate() {
        let font = if idx < bold_chars {
            heading.unwrap_or(body)
        } else {
            body
        };
        let is_sup = is_in_ranges(idx, sup_ranges);
        let is_sub = !is_sup && is_in_ranges(idx, sub_ranges);
        let eff_size = if is_sup || is_sub { size * SUP_SCALE } else { size };
        let eff_base = if is_sup {
            baseline_y - sup_rise
        } else if is_sub {
            baseline_y + sub_drop
        } else {
            baseline_y
        };
        let y0 = eff_base - primary.ascent_em * eff_size;
        let y1 = eff_base - primary.descent_em * eff_size;
        let adv = font.char_advance_em(ch)?.1 * eff_size;
        out.push(PlacedChar {
            ch,
            bbox: [cur_x, y0, cur_x + adv, y1],
        });
        cur_x += adv;
    }
    Ok(out)
}

pub fn fit_target(
    trace: &crate::trace::Trace,
    target: &LocatedTarget,
    body: &FontChain,
    heading: Option<&FontChain>,
) -> Result<LayoutResult> {
    let initial_size = target.explicit_size.unwrap_or(target.source_size);
    ensure!(
        initial_size > 1.0,
        "entry #{}: invalid font size {initial_size}",
        target.entry
    );

    if let Some(res)=contents::fit(trace,target,body,heading)?{return Ok(res);}
    if let Some(res) = try_layout(target, body, heading, initial_size, target.lineheight)? {
        return Ok(res);
    }

    if !target.one_line && target.lineheight > 1.02 {
        for lh in [1.05, 1.02, 1.0] {
            if lh < target.lineheight {
                if let Some(res) = try_layout(target, body, heading, initial_size, lh)? {
                    return Ok(res);
                }
            }
        }
    }

    let min_size = initial_size * 0.55;
    let lh = if target.one_line {
        target.lineheight
    } else {
        target.lineheight.min(1.05)
    };
    let Some(mut best) = try_layout(target, body, heading, min_size, lh)? else {
        bail!(
            "entry #{}: translation ({} chars) does not fit inside rect {:?} even at 55% size ({:.2}pt)",
            target.entry,
            target.dst.chars().count(),
            target.rect,
            min_size
        );
    };

    let mut lo = min_size;
    let mut hi = initial_size;
    for _ in 0..8 {
        let mid = (lo + hi) * 0.5;
        if let Some(candidate) = try_layout(target, body, heading, mid, lh)? {
            lo = mid;
            best = candidate;
        } else {
            hi = mid;
        }
    }
    Ok(best)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reference_numbers_stay_with_their_labels() {
        let parts = tokenize_units("见表 3，图12和图 2.1，文献[1，2]。");
        for expected in ["表 3，", "图12", "图 2.1，", "[1，2]。"] {
            assert!(parts.iter().any(|s|s==expected),"{parts:?}");
        }
    }

    #[test]
    fn tokenize_preserves_words_citations_and_punct() {
        let units = tokenize_units("对于 SimCLR [Chen et al., 2020] 等方法，血管像素 < 10%，采用 [1, 2] 指标（如 0.95），提升 +0.21 与 ±0.02，使用 3×3 卷积和 592×592×3 输入。");
        assert!(units.iter().any(|u| u == "SimCLR"));
        assert!(units.iter().any(|u| u == "[1, 2]"));
        assert!(units.iter().any(|u| u == "< 10%，"));
        assert!(units.iter().any(|u| u == "+0.21"));
        assert!(units.iter().any(|u| u == "±0.02，"));
        assert!(units.iter().any(|u| u == "3×3"));
        assert!(units.iter().any(|u| u == "592×592×3"));
        assert!(units.iter().any(|u| u.ends_with('，')));
        assert!(units.iter().any(|u| u.ends_with('。')));
        assert!(units.iter().any(|u| u.starts_with('（')));
    }
}

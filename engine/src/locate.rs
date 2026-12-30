//! 将计划条目（RECT / PARA / SPAN）或显式字形范围精确定位回 Trace 中的字形与原始指令。
//! 禁止硬编码任何页码、坐标、字体名或块号；所有定位仅依赖源文件 Trace 与计划内容。
use crate::{
    geometry::{Matrix, Rect, rect_union},
    scan::Span,
    trace::{Call, FillColor, Glyph, Show, Trace},
};
use anyhow::{Context, Result, bail, ensure};
use lopdf::ObjectId;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PlanMeta {
    #[allow(dead_code)]
    pub meta: u32,
    pub source_sha256: String,
    #[serde(default,skip_serializing_if="Option::is_none")]
    pub engine: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PlanRow {
    pub p: u32,
    #[serde(default)]
    #[allow(dead_code)]
    pub b: Option<usize>,
    #[serde(default,skip_serializing_if="Option::is_none")]
    pub glyphs: Option<[usize;2]>,
    #[serde(default,skip_serializing_if="Option::is_none")]
    pub role: Option<String>,
    #[serde(default,skip_serializing_if="Option::is_none")]
    pub reason: Option<String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String,serde_json::Value>,
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default,skip_serializing_if="Option::is_none")]
    pub rect: Option<Rect>,
    #[serde(default)]
    pub src: String,
    #[serde(default)]
    pub dst: String,
    #[serde(default,skip_serializing_if="Option::is_none")]
    pub status: Option<String>,
    #[serde(default,skip_serializing_if="Option::is_none")]
    pub size: Option<f64>,
    #[serde(default,skip_serializing_if="Option::is_none")]
    pub style: Option<String>,
    #[serde(default,skip_serializing_if="Option::is_none")]
    pub align: Option<String>,
    #[serde(default,skip_serializing_if="Option::is_none")]
    pub lineheight: Option<f64>,
}

#[derive(Debug, Clone)]
pub struct Plan {
    pub meta: PlanMeta,
    /// (1-based entry_id, PlanRow)
    pub rows: Vec<(usize, PlanRow)>,
}

/// 第一轮验证用的显式字形范围规格。
#[derive(Debug, Clone, Deserialize)]
pub struct ExplicitTargetSpec {
    pub id: usize,
    pub glyph_start: usize,
    pub glyph_end: usize,
    pub dst: String,
    #[serde(default,skip_serializing_if="Option::is_none")]
    pub rect: Option<Rect>,
    #[serde(default,skip_serializing_if="Option::is_none")]
    pub size: Option<f64>,
    #[serde(default,skip_serializing_if="Option::is_none")]
    pub style: Option<String>,
    #[serde(default,skip_serializing_if="Option::is_none")]
    pub align: Option<String>,
    #[serde(default,skip_serializing_if="Option::is_none")]
    pub lineheight: Option<f64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ShowSlice {
    pub show_index: usize,
    pub stream: ObjectId,
    pub path: Vec<Call>,
    pub op: usize,
    pub operator: String,
    pub op_range: Span,
    pub glyph_ids: Vec<usize>,
    pub byte_spans: Vec<Span>,
    pub full_show: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct LocatedTarget {
    pub entry: usize,
    pub kind: String,
    pub src: String,
    pub dst: String,
    pub method: String,
    pub style: String,
    pub align: String,
    pub lineheight: f64,
    pub explicit_size: Option<f64>,
    pub source_size: f64,
    pub one_line: bool,
    /// 段首粗体引导词或整条粗体在 `dst` 中占用的前导 Unicode 字符数（0 表示全常规体）
    #[serde(default)]
    pub bold_prefix_chars: usize,
    /// 源字形溯源确认的译文上标字符区间 `[start_char, end_char)`（已排序且互不重叠）
    #[serde(default)]
    pub sup_ranges: Vec<[usize; 2]>,
    /// 源字形溯源确认的译文下标字符区间 `[start_char, end_char)`（已排序且互不重叠）
    #[serde(default)]
    pub sub_ranges: Vec<[usize; 2]>,
    /// 排版用视口矩形 [x0, y0, x1, y1]（自顶向下）
    pub rect: Rect,
    /// 实际命中的字形紧密包围框（视口自顶向下）
    pub glyph_bbox: Rect,
    /// 首行基线在视口坐标系中的 Y 坐标
    pub baseline_y: f64,
    pub fill_color: FillColor,
    pub stroke_color: FillColor,
    pub render_mode: i64,
    pub line_width: f64,
    pub restore_alpha: Option<[f64;2]>,
    /// 插入译文所在流与 Form 调用路径（与被替换首个字形一致）
    pub owner_path: Vec<Call>,
    pub insert_et_stream: ObjectId,
    pub insert_et_op: usize,
    pub insert_et_range: Span,
    pub insert_et_ctm: Matrix,
    pub glyph_ids: Vec<usize>,
    pub matched_text: String,
    pub slices: Vec<ShowSlice>,
}

#[derive(Debug, Clone, Serialize)]
pub struct LocateReport {
    pub page: u32,
    pub source_sha256: String,
    pub targets: Vec<LocatedTarget>,
    pub unmatched: Vec<(usize, String)>,
}

pub fn load_plan(text: &str, expected_source_sha: &str) -> Result<Plan> {
    let mut lines = text.lines().filter(|l| !l.trim().is_empty());
    let first = lines.next().context("empty plan.jsonl")?;
    let meta: PlanMeta = serde_json::from_str(first.trim_start_matches('\u{feff}')).context("invalid plan meta header")?;
    ensure!(meta.meta == 1,"unsupported plan version");
    ensure!(
        meta.source_sha256.eq_ignore_ascii_case(expected_source_sha),
        "plan source_sha256 ({}) does not match input PDF ({expected_source_sha})",
        meta.source_sha256
    );
    let mut rows = Vec::new();
    for (idx, line) in lines.enumerate() {
        let row: PlanRow = serde_json::from_str(line)
            .with_context(|| format!("invalid plan row #{}", idx + 1))?;
        rows.push((idx + 1, row));
    }
    Ok(Plan { meta, rows })
}

/// 平铺页面全部字形并附带所在 Show 索引，按 Trace 遍历顺序（即内容流阅读/绘制顺序）。
struct FlatGlyph<'a> {
    show_idx: usize,
    show: &'a Show,
    glyph: &'a Glyph,
}

fn flatten(trace: &Trace) -> Vec<FlatGlyph<'_>> {
    let mut out = Vec::new();
    for (show_idx, show) in trace.shows.iter().enumerate() {
        for glyph in &show.glyphs {
            out.push(FlatGlyph {
                show_idx,
                show,
                glyph,
            });
        }
    }
    out
}

/// 规范化字符串用于稳健文本比对：展开常见连字、统一减号/引号、去除全部空白与零宽字符。
fn normalize_char(c: char, out: &mut String) {
    match c {
        'ﬁ' => out.push_str("fi"),
        'ﬂ' => out.push_str("fl"),
        'ﬀ' => out.push_str("ff"),
        'ﬃ' => out.push_str("ffi"),
        'ﬄ' => out.push_str("ffl"),
        '−' | '–' | '—' | '‐' | '‑' => out.push('-'),
        '“' | '”' => out.push('"'),
        '‘' | '’' | '′' => out.push('\''),
        '\u{00AD}' | '\u{200B}' | '\u{FEFF}' => {}
        c if c.is_whitespace() => {}
        // 去除常见组合变音符号以便匹配分离绘制的重音字母（如 ä -> ¨ + a）
        '\u{0300}'..='\u{036F}' => {}
        // 常见西欧拉丁带重音字符归一化到基字符
        'ä' | 'á' | 'à' | 'â' | 'ã' | 'å' => out.push('a'),
        'Ä' | 'Á' | 'À' | 'Â' | 'Ã' | 'Å' => out.push('A'),
        'ö' | 'ó' | 'ò' | 'ô' | 'õ' => out.push('o'),
        'Ö' | 'Ó' | 'Ò' | 'Ô' | 'Õ' => out.push('O'),
        'ü' | 'ú' | 'ù' | 'û' => out.push('u'),
        'Ü' | 'Ú' | 'Ù' | 'Û' => out.push('U'),
        'ë' | 'é' | 'è' | 'ê' => out.push('e'),
        'Ë' | 'É' | 'È' | 'Ê' => out.push('E'),
        'ï' | 'í' | 'ì' | 'î' => out.push('i'),
        'Ï' | 'Í' | 'Ì' | 'Î' => out.push('I'),
        'ñ' => out.push('n'),
        'ç' => out.push('c'),
        '¨' | '´' | '`' | 'ˆ' | '˜' => {}
        other => out.push(other),
    }
}

fn normalize_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        normalize_char(c, &mut out);
    }
    out
}

/// 投影为规范化字符序列，同时记录每个规范化字符对应的源字形索引（在 flat 切片中的下标）。
fn project_glyphs(flat: &[&FlatGlyph<'_>], ascii_alnum_only: bool) -> (Vec<char>, Vec<usize>) {
    let mut chars = Vec::new();
    let mut owners = Vec::new();
    for (idx, fg) in flat.iter().enumerate() {
        if let Some(u) = &fg.glyph.unicode {
            let norm = normalize_str(u);
            for ch in norm.chars() {
                if ascii_alnum_only && !ch.is_ascii_alphanumeric() {
                    continue;
                }
                chars.push(ch);
                owners.push(idx);
            }
        }
    }
    (chars, owners)
}

fn find_all_subslice(haystack: &[char], needle: &[char]) -> Vec<usize> {
    if needle.is_empty() || needle.len() > haystack.len() {
        return vec![];
    }
    let mut hits = Vec::new();
    for i in 0..=(haystack.len() - needle.len()) {
        if haystack[i..i + needle.len()] == *needle {
            hits.push(i);
        }
    }
    hits
}

/// 严格几何过滤：只选取水平中心和垂直中心落在 rect 内、且垂直重叠比例足够的字形，
/// 防止擦除相邻行上下伸部或旁边数学符号（如 VLM p6 负号与 ESRVS p6 擦边字形）。
fn geometric_candidates<'a>(flat: &'a [FlatGlyph<'a>], rect: Rect) -> Vec<&'a FlatGlyph<'a>> {
    let [x0, y0, x1, y1] = rect;
    let mut out = Vec::new();
    for fg in flat {
        let [gx0, gy0, gx1, gy1] = fg.glyph.bbox;
        let cx = (gx0 + gx1) * 0.5;
        let cy = (gy0 + gy1) * 0.5;
        if cx < x0 - 0.5 || cx > x1 + 0.5 {
            continue;
        }
        let gh = (gy1 - gy0).max(0.0);
        let overlap_y = (gy1.min(y1) - gy0.max(y0)).max(0.0);
        // 基线或中心必须在矩形内，且纵向重叠 >= 40%
        let in_y_center = cy >= y0 - 0.5 && cy <= y1 + 0.5;
        let in_y_ratio = if gh > 0.1 { overlap_y / gh >= 0.40 } else { in_y_center };
        if in_y_center && in_y_ratio {
            out.push(fg);
        }
    }
    out
}

/// 在字形集合上按文本规范化匹配（阶段 1 精确非空匹配；阶段 2 仅当允许弹性时按 ASCII 锚点匹配）。
fn match_glyphs_by_text<'a>(
    candidates: &[&'a FlatGlyph<'a>],
    src: &str,
    allow_anchor_fallback: bool,
) -> Result<(Vec<&'a FlatGlyph<'a>>, &'static str)> {
    let target_norm: Vec<char> = normalize_str(src).chars().collect();
    ensure!(!target_norm.is_empty(), "empty normalized src");

    // 阶段 1：精确非空规范化匹配
    let (hay, owners) = project_glyphs(candidates, false);
    let hits = find_all_subslice(&hay, &target_norm);
    if hits.len() == 1 {
        let pos = hits[0];
        let start_idx = owners[pos];
        let end_idx = owners[pos + target_norm.len() - 1];
        return Ok((candidates[start_idx..=end_idx].to_vec(), "exact_normalized"));
    }

    // 尝试去掉行末断词连字符后再精确匹配（例如 "data-\naugmented"）
    if src.contains("-\n") {
        let dehyph = src.replace("-\n", "");
        let target2: Vec<char> = normalize_str(&dehyph).chars().collect();
        let hits2 = find_all_subslice(&hay, &target2);
        if hits2.len() == 1 {
            let pos = hits2[0];
            let start_idx = owners[pos];
            let end_idx = owners[pos + target2.len() - 1];
            return Ok((candidates[start_idx..=end_idx].to_vec(), "exact_dehyphenated"));
        }
    }

    if !allow_anchor_fallback {
        if hits.is_empty() {
            bail!("src text not found in candidate glyphs");
        } else {
            bail!("ambiguous src text ({} matches)", hits.len());
        }
    }

    // 阶段 2：针对含行内数学符号/特殊重音字符的长段落，使用 ASCII 字母数字首尾锚点严格唯一定位
    let src_ascii: Vec<char> = normalize_str(src)
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect();
    ensure!(
        src_ascii.len() >= 6,
        "cannot uniquely locate short text with symbol mismatch ({} ASCII chars)",
        src_ascii.len()
    );
    let (hay_a, owners_a) = project_glyphs(candidates, true);

    // 优先整串 ASCII 精确匹配
    let full_hits = find_all_subslice(&hay_a, &src_ascii);
    if full_hits.len() == 1 {
        let pos = full_hits[0];
        let s_idx = owners_a[pos];
        let e_idx = extend_trailing_punct(candidates, owners_a[pos + src_ascii.len() - 1], src);
        return Ok((candidates[s_idx..=e_idx].to_vec(), "ascii_exact"));
    }

    // 尝试前缀 + 后缀唯一锚点匹配（容忍段落中间有极少数数学字母如 θ/∼ 差异）
    let mut prefix_len = 24.min(src_ascii.len() / 2).max(6);
    let mut suffix_len = 24.min(src_ascii.len() / 2).max(6);
    if prefix_len + suffix_len > src_ascii.len() {
        prefix_len = src_ascii.len() / 2;
        suffix_len = src_ascii.len() - prefix_len;
    }
    let pre = &src_ascii[..prefix_len];
    let suf = &src_ascii[src_ascii.len() - suffix_len..];
    let pre_hits = find_all_subslice(&hay_a, pre);
    let suf_hits = find_all_subslice(&hay_a, suf);

    let mut pairs = Vec::new();
    for &p in &pre_hits {
        for &s in &suf_hits {
            if s < p {
                continue;
            }
            let span_len = s + suffix_len - p;
            // 长度必须在 src_ascii 的 0.80 ~ 1.20 倍之间（避免误跨多段）
            let lo = (src_ascii.len() as f64 * 0.80) as usize;
            let hi = (src_ascii.len() as f64 * 1.20).ceil() as usize + 6;
            if span_len >= lo && span_len <= hi {
                let ratio = subsequence_match_ratio(&src_ascii, &hay_a[p..s + suffix_len]);
                if ratio >= 0.88 {
                    pairs.push((p, s + suffix_len - 1, ratio));
                }
            }
        }
    }
    ensure!(
        pairs.len() == 1,
        "ambiguous or missing anchor match for paragraph (found {} candidate spans)",
        pairs.len()
    );
    let (a_start, a_end, _) = pairs[0];
    let s_idx = extend_leading_punct(candidates, owners_a[a_start], src);
    let e_idx = extend_trailing_punct(candidates, owners_a[a_end], src);
    Ok((candidates[s_idx..=e_idx].to_vec(), "ascii_anchor"))
}

/// 简单的双指针有序公共子序列匹配率（用于校验首尾锚点区间内的内容一致性）。
fn subsequence_match_ratio(a: &[char], b: &[char]) -> f64 {
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    let mut matched = 0usize;
    let mut j = 0usize;
    for &ca in a {
        // 允许在窗口内向前找 16 个字符以跳过少量未映射数学字母
        let limit = (j + 24).min(b.len());
        if let Some(rel) = b[j..limit].iter().position(|&cb| cb == ca) {
            matched += 1;
            j = j + rel + 1;
        }
    }
    matched as f64 / a.len().max(b.len()) as f64
}

fn extend_leading_punct(candidates: &[&FlatGlyph<'_>], start_idx: usize, src: &str) -> usize {
    let trimmed = src.trim_start();
    let leading_punct: Vec<char> = trimmed
        .chars()
        .take_while(|c| !c.is_ascii_alphanumeric())
        .filter(|c| !c.is_whitespace())
        .collect();
    if leading_punct.is_empty() || start_idx == 0 {
        return start_idx;
    }
    let mut cur = start_idx;
    for &expected in leading_punct.iter().rev() {
        if cur == 0 {
            break;
        }
        let prev = candidates[cur - 1];
        let base = candidates[cur];
        if (prev.glyph.origin[1] - base.glyph.origin[1]).abs() > base.show.state.size * 0.6 {
            break;
        }
        if prev
            .glyph
            .unicode
            .as_deref()
            .map(normalize_str)
            .as_deref()
            == Some(normalize_str(&expected.to_string()).as_str())
        {
            cur -= 1;
        } else {
            break;
        }
    }
    cur
}

fn extend_trailing_punct(candidates: &[&FlatGlyph<'_>], end_idx: usize, src: &str) -> usize {
    let trimmed = src.trim_end();
    let trailing_punct: Vec<char> = trimmed
        .chars()
        .rev()
        .take_while(|c| !c.is_ascii_alphanumeric())
        .filter(|c| !c.is_whitespace())
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    if trailing_punct.is_empty() {
        return end_idx;
    }
    let mut cur = end_idx;
    for expected in trailing_punct {
        if cur + 1 >= candidates.len() {
            break;
        }
        let next = candidates[cur + 1];
        let base = candidates[cur];
        if (next.glyph.origin[1] - base.glyph.origin[1]).abs() > base.show.state.size * 0.6 {
            break;
        }
        if next
            .glyph
            .unicode
            .as_deref()
            .map(normalize_str)
            .as_deref()
            == Some(normalize_str(&expected.to_string()).as_str())
        {
            cur += 1;
        } else {
            break;
        }
    }
    cur
}

fn is_bold_font_name(name: &str) -> bool {
    let raw = name.split_once('+').map(|(_, rest)| rest).unwrap_or(name);
    let low = raw.to_ascii_lowercase();
    if [
        "bold", "medi", "demi", "heavy", "black", "semibold", "extrab", "ultrab", "hebo", "tibo",
    ]
    .iter()
    .any(|k| low.contains(k))
    {
        return true;
    }
    [
        "cmbx", "sfbx", "ecbx", "tcbx", "lmbx", "ptmb", "phvb", "bchb", "pncb", "pplb", "cmb10",
        "cmssbx",
    ]
    .iter()
    .any(|p| low.starts_with(p))
}

fn is_cjk(c: char) -> bool {
    matches!(
        c as u32,
        0x4E00..=0x9FFF | 0x3400..=0x4DBF | 0xF900..=0xFAFF | 0x3040..=0x30FF | 0xAC00..=0xD7AF
    )
}

fn match_figure_table_label(dst: &str) -> usize {
    let chars: Vec<char> = dst.chars().collect();
    let prefixes: &[&str] = &[
        "图",
        "表",
        "算法",
        "清单",
        "Figure",
        "figure",
        "Fig.",
        "fig.",
        "Fig",
        "fig",
        "Table",
        "table",
        "Tab.",
        "tab.",
        "Algorithm",
        "algorithm",
        "Alg.",
        "alg.",
    ];
    let mut pos = None;
    for p in prefixes {
        if dst.starts_with(p) {
            pos = Some(p.chars().count());
            break;
        }
    }
    let Some(mut i) = pos else { return 0 };
    while i < chars.len() && chars[i].is_whitespace() {
        i += 1;
    }
    let num_start = i;
    let mut has_digit = false;
    while i < chars.len()
        && (chars[i].is_ascii_alphanumeric()
            || (matches!(chars[i], '.' | '-')
                && i + 1 < chars.len()
                && chars[i + 1].is_ascii_alphanumeric()))
    {
        if chars[i].is_ascii_digit() {
            has_digit = true;
        }
        i += 1;
    }
    if i == num_start || !has_digit {
        return 0;
    }
    // 附带紧跟的标签结束标点（如 "图 1."、"表 2："）
    if i < chars.len() && matches!(chars[i], '.' | '。' | ':' | '：') {
        i += 1;
    }
    if i < chars.len() { i } else { 0 }
}

fn match_dst_lead_chars(src_lead: &str, dst: &str) -> usize {
    let dst_chars: Vec<char> = dst.chars().collect();
    if dst_chars.len() < 4 {
        return 0;
    }
    let lead_low = src_lead.trim_start().to_ascii_lowercase();
    if [
        "fig.", "fig ", "figure ", "table ", "tab.", "algorithm ", "alg.",
    ]
    .iter()
    .any(|p| lead_low.starts_with(p))
    {
        return match_figure_table_label(dst);
    }

    // 规则 B：行内粗体小标题 / 关键词（如 "Component Analysis "、"Abstract."、"Initial Pseudo-Label Generation."）
    let has_word = src_lead
        .split(|c: char| !c.is_alphabetic())
        .any(|w| w.len() >= 3);
    if !has_word {
        return 0;
    }
    let src_ends_punct = src_lead
        .trim_end()
        .ends_with(['.', ':', '—', '–']);
    let max_len = (src_lead.chars().count() + 10)
        .clamp(14, 36)
        .min(dst_chars.len() * 55 / 100);
    if max_len < 2 {
        return 0;
    }

    let mut paren_depth: i32 = 0;
    for i in 0..max_len {
        let c = dst_chars[i];
        if matches!(c, '(' | '（' | '[' | '【') {
            paren_depth += 1;
            continue;
        }
        if matches!(c, ')' | '）' | ']' | '】') {
            paren_depth = (paren_depth - 1).max(0);
            continue;
        }
        if paren_depth > 0 || i < 1 {
            continue;
        }
        let has_more = i + 1 < dst_chars.len() && dst_chars[i + 1..].iter().any(|ch| !ch.is_whitespace());
        if !has_more {
            break;
        }
        // 1. 显式冒号/破折号分隔（如 "关键词："、"摘要："、"组件分析："）
        if matches!(c, '：' | ':' | '—') {
            return i + 1;
        }
        // 2. 原文粗体引导词以句点/冒号收尾，或译文在段首短语（<=18字且无逗号/分号）后使用句号分隔
        let short_heading_period = c == '。'
            && i <= 18
            && !dst_chars[..i].iter().any(|ch| matches!(ch, '，' | ',' | '；' | ';'));
        if (src_ends_punct || short_heading_period)
            && matches!(c, '。' | '.')
            && !(c == '.'
                && dst_chars[i - 1].is_ascii_digit()
                && dst_chars.get(i + 1).is_some_and(char::is_ascii_digit))
        {
            return i + 1;
        }
        // 3. 中文中段首行内小标题与正文之间的空格分隔（"CJK/右括号 + 空格 + CJK"，跳过中英混排空格）
        if c == ' ' {
            let prev_ch = dst_chars[i - 1];
            let next_nonws = dst_chars[i + 1..].iter().copied().find(|ch| !ch.is_whitespace());
            if (is_cjk(prev_ch) || matches!(prev_ch, '）' | ')'))
                && next_nonws.is_some_and(is_cjk)
            {
                return i;
            }
        }
    }
    0
}

fn detect_bold_prefix_chars(matched: &[&FlatGlyph<'_>], style: &str, dst: &str) -> usize {
    let dst_len = dst.chars().count();
    if dst_len == 0 {
        return 0;
    }
    if matches!(style, "title" | "heading" | "headc") {
        return dst_len;
    }
    let non_ws: Vec<&FlatGlyph<'_>> = matched
        .iter()
        .copied()
        .filter(|fg| {
            fg.glyph
                .unicode
                .as_deref()
                .is_some_and(|u| !u.chars().all(char::is_whitespace))
        })
        .collect();
    if non_ws.is_empty() {
        return 0;
    }
    let bold_total = non_ws
        .iter()
        .filter(|fg| is_bold_font_name(&fg.show.base_font))
        .count();
    if bold_total == 0 {
        return 0;
    }
    // 整条源文本几乎全为粗体（如无显式 heading 标记的粗体小节标题或粗体表头）
    if bold_total * 100 >= non_ws.len() * 85 {
        return dst_len;
    }

    // 扫描段首连续粗体字形区间（允许末尾挂接一个常规体的 '.'/':'/'—'，如 "Table 1" 后的 "."）
    let mut lead_bold_nonws = 0usize;
    let mut lead_end_idx = 0usize;
    for (idx, fg) in matched.iter().enumerate() {
        let u = fg.glyph.unicode.as_deref().unwrap_or("");
        if u.chars().all(char::is_whitespace) {
            if lead_bold_nonws > 0 {
                lead_end_idx = idx + 1;
            }
            continue;
        }
        if is_bold_font_name(&fg.show.base_font) {
            lead_bold_nonws += 1;
            lead_end_idx = idx + 1;
        } else {
            // 允许粗体前缀末尾附带一个非粗体标点（如 "Fig. 2" + "."）
            if lead_bold_nonws >= 2 && matches!(u.trim(), "." | ":" | "—" | "–") {
                lead_end_idx = idx + 1;
            }
            break;
        }
    }
    if lead_bold_nonws < 2
        || lead_bold_nonws > 64
        || non_ws.len().saturating_sub(lead_bold_nonws) < 10
        || lead_bold_nonws * 100 > non_ws.len() * 45
    {
        return 0;
    }

    let mut src_lead = String::new();
    for (idx, fg) in matched[..lead_end_idx].iter().enumerate() {
        let u = fg.glyph.unicode.as_deref().unwrap_or("");
        if idx > 0 {
            let prev = matched[idx - 1];
            let gap = fg.glyph.origin[0] - prev.glyph.origin[0] - prev.glyph.advance[0];
            let sz = crate::extract::em(prev.show).min(crate::extract::em(fg.show));
            if gap > sz * 0.126 && !u.starts_with(char::is_whitespace) && !src_lead.ends_with(char::is_whitespace) {
                src_lead.push(' ');
            }
        }
        src_lead.push_str(u);
    }
    match_dst_lead_chars(src_lead.trim(), dst)
}

fn is_minus_like(c: char) -> bool {
    matches!(c, '-' | '−' | '–')
}

fn is_math_base_char(c: char) -> bool {
    c.is_ascii_alphabetic() || matches!(c as u32, 0x0391..=0x03C9 | 0x03D5 | 0x03F5)
}

fn is_valid_script_char(c: char) -> bool {
    c.is_ascii_alphanumeric()
        || matches!(c, '×' | '+' | '-' | '−' | '–' | '*' | '′' | '\'' | 'ϕ' | 'φ' | 'θ' | 'λ' | 'α' | 'β' | 'γ' | 'δ' | 'ϵ' | 'ε' | 'µ' | 'σ' | 'τ' | 'ω')
}

fn is_common_two_letter_word(base: char, script: &str) -> bool {
    if !base.is_ascii_lowercase() || script.len() != 1 {
        return false;
    }
    let Some(s0) = script.chars().next() else { return false };
    if !s0.is_ascii_lowercase() {
        return false;
    }
    let pair = [base as u8, s0 as u8];
    matches!(
        &pair,
        b"in" | b"is" | b"it" | b"of" | b"on" | b"or" | b"to" | b"by" | b"as" | b"at"
            | b"an" | b"be" | b"do" | b"go" | b"if" | b"no" | b"so" | b"up" | b"us" | b"we"
    )
}

fn dedup_non_overlapping(mut ranges: Vec<[usize; 2]>) -> Vec<[usize; 2]> {
    ranges.sort_by_key(|r| (r[0], r[1]));
    let mut merged: Vec<[usize; 2]> = Vec::with_capacity(ranges.len());
    for r in ranges {
        if r[0] >= r[1] {
            continue;
        }
        if let Some(last) = merged.last() {
            if r[0] < last[1] {
                continue;
            }
        }
        merged.push(r);
    }
    merged
}

/// 在译文中按源字形确认的机构编号、科学计数法指数及一般行内变量上下标，定位 `(sup_ranges, sub_ranges)`。
fn match_dst_script_ranges(
    lead_sup: Option<&str>,
    sci_exps: &[(Option<char>, String)],
    var_scripts: &[(char, bool, String)],
    dst: &str,
) -> (Vec<[usize; 2]>, Vec<[usize; 2]>) {
    let chars: Vec<char> = dst.chars().collect();
    if chars.is_empty() {
        return (vec![], vec![]);
    }
    let mut sups: Vec<[usize; 2]> = Vec::new();
    let mut subs: Vec<[usize; 2]> = Vec::new();

    // 1. 段首机构编号上标（如 "1丹麦..."、"2江西..."，避开 "1. 引言" / "10%"）
    if let Some(lead) = lead_sup {
        let lead_chars: Vec<char> = lead.chars().collect();
        if !lead_chars.is_empty()
            && chars.len() > lead_chars.len()
            && chars[..lead_chars.len()] == lead_chars[..]
        {
            let next = chars[lead_chars.len()];
            if !next.is_ascii_digit() && !matches!(next, '.' | '、' | ')' | '）' | '%' | '％') {
                sups.push([0, lead_chars.len()]);
            }
        }
    }

    // 2. 科学计数法指数（仅匹配与源字形实际出现的 10^exp 一致的紧邻指数，避免误伤 "10 - 3"）
    if !sci_exps.is_empty() && chars.len() >= 3 {
        let mut i = 0;
        while i + 2 < chars.len() {
            let prev_ok = i == 0 || (!chars[i - 1].is_ascii_digit() && chars[i - 1] != '.');
            if prev_ok && chars[i] == '1' && chars[i + 1] == '0' {
                let exp_start = i + 2;
                let mut best_end = None;
                for (sign, digits) in sci_exps {
                    let mut p = exp_start;
                    match sign {
                        Some('-') => {
                            if p < chars.len() && is_minus_like(chars[p]) {
                                p += 1;
                            } else {
                                continue;
                            }
                        }
                        Some('+') => {
                            if p < chars.len() && chars[p] == '+' {
                                p += 1;
                            } else {
                                continue;
                            }
                        }
                        None => {}
                        _ => continue,
                    }
                    let d_chars: Vec<char> = digits.chars().collect();
                    if p + d_chars.len() <= chars.len() && chars[p..p + d_chars.len()] == d_chars[..] {
                        let end = p + d_chars.len();
                        let next_ok = end == chars.len() || !chars[end].is_ascii_digit();
                        if next_ok {
                            best_end = Some(end);
                            break;
                        }
                    }
                }
                if let Some(end) = best_end {
                    sups.push([exp_start, end]);
                    i = end;
                    continue;
                }
            }
            i += 1;
        }
    }

    // 3. 一般行内数学变量上下标（如 yi, pi, LMCC, Ltotal, λ1, Fe, Fd, f 7×7，按词边界严格匹配）
    if !var_scripts.is_empty() && chars.len() >= 2 {
        // 长的 script 优先匹配，避免前缀截短
        let mut sorted_vars: Vec<&(char, bool, String)> = var_scripts.iter().collect();
        sorted_vars.sort_by(|a, b| b.2.chars().count().cmp(&a.2.chars().count()));
        let mut i = 0;
        while i + 1 < chars.len() {
            let prev_ok = i == 0 || (!chars[i - 1].is_ascii_alphanumeric() && chars[i - 1] != '_');
            if prev_ok {
                let mut matched_end = None;
                for &&(base_ch, is_sup, ref script) in &sorted_vars {
                    if chars[i] != base_ch {
                        continue;
                    }
                    let sc: Vec<char> = script.chars().collect();
                    // 允许基变量与脚本之间有 0 或 1 个空格（如 "f 7×7" / "F e" / "yi"）
                    for gap in [0usize, 1usize] {
                        let start = i + 1 + gap;
                        if gap == 1 && chars.get(i + 1) != Some(&' ') {
                            continue;
                        }
                        let end = start + sc.len();
                        if end > chars.len() || chars[start..end] != sc[..] {
                            continue;
                        }
                        let next_ok = end == chars.len()
                            || (!chars[end].is_ascii_alphanumeric() && chars[end] != '_');
                        if !next_ok {
                            continue;
                        }
                        // 若基变量与脚本之间带空格且脚本是纯 ASCII 单词（如 "F and" 不会进 var_scripts，但多一层防护）
                        if gap == 1 && sc.len() == 1 && sc[0].is_ascii_alphabetic() {
                            // 允许单字母上标（如 "F e" / "F d"），确认基变量为大写或数学字母
                            if !base_ch.is_ascii_uppercase() && base_ch.is_ascii() {
                                continue;
                            }
                        }
                        if is_sup {
                            sups.push([start, end]);
                        } else {
                            subs.push([start, end]);
                        }
                        matched_end = Some(end);
                        break;
                    }
                    if matched_end.is_some() {
                        break;
                    }
                }
                if let Some(end) = matched_end {
                    i = end;
                    continue;
                }
            }
            i += 1;
        }
    }

    let sups = dedup_non_overlapping(sups);
    // 防止同一字符同时落在上标和下标中（优先保留上标）
    let subs: Vec<[usize; 2]> = dedup_non_overlapping(subs)
        .into_iter()
        .filter(|&[a, b]| !sups.iter().any(|&[sa, sb]| a < sb && sa < b))
        .collect();
    (sups, subs)
}

fn leading_mark(matched:&[&FlatGlyph<'_>],source_size:f64,baseline_y:f64)->Option<String>{
    // 规则 1：检测段首缩小且基线相对紧随正文抬升的机构上标编号（如 "1Department" / "2School"）
    let mut lead_sup = String::new();
    let mut lead_ys: Vec<f64> = Vec::new();
    let mut idx = 0usize;
    while idx < matched.len() && lead_sup.chars().count() < 2 {
        let fg = matched[idx];
        let u = fg.glyph.unicode.as_deref().unwrap_or("");
        if u.chars().all(char::is_whitespace) {
            idx += 1;
            continue;
        }
        let sz = crate::extract::em(fg.show);
        let small = sz < source_size * 0.85;
        let valid_ch = u.chars().all(|c| c.is_ascii_digit() || matches!(c, '*' | '†' | '‡'));
        if small && valid_ch && !u.is_empty() {
            lead_sup.push_str(u);
            lead_ys.push(fg.glyph.origin[1]);
            idx += 1;
        } else {
            break;
        }
    }
    let valid_lead = if !lead_sup.is_empty() {
        // 后继必须紧跟常规大小的字母正文，且段首字符基线高于后继正文基线
        matched[idx..]
            .iter()
            .find(|fg| {
                fg.glyph
                    .unicode
                    .as_deref()
                    .is_some_and(|u| !u.chars().all(char::is_whitespace))
            })
            .is_some_and(|fg| {
                let ref_y = fg.glyph.origin[1].max(baseline_y);
                crate::extract::em(fg.show) >= source_size * 0.85
                    && fg
                        .glyph
                        .unicode
                        .as_deref()
                        .is_some_and(|u| u.chars().any(char::is_alphabetic))
                    && lead_ys.iter().all(|&y| y < ref_y - source_size * 0.15)
            })
    } else {
        false
    };

    valid_lead.then_some(lead_sup)
}

/// Reuse the glyph evidence used by typesetting. Do not treat a numbered
/// heading, a date or the start of a measurement as an affiliation marker.
pub fn source_marker(tr:&Trace, [a,b]:Span)->Option<String>{
    let flat=flatten(tr);
    let leading=flat.get(a..b)?.iter().take(12).collect::<Vec<_>>();
    let size=leading.iter().map(|g|crate::extract::em(g.show)).reduce(f64::max)?;
    leading_mark(&leading,size,f64::NEG_INFINITY)
}

fn detect_script_ranges(
    matched: &[&FlatGlyph<'_>],
    source_size: f64,
    baseline_y: f64,
    dst: &str,
) -> (Vec<[usize; 2]>, Vec<[usize; 2]>) {
    if matched.len() < 3 || source_size <= 1.0 || dst.is_empty() {
        return (vec![], vec![]);
    }

    let marker = leading_mark(matched, source_size, baseline_y);

    // 规则 2：检测源字形中真实存在的 10^exp 科学计数法上标
    let mut sci_exps: Vec<(Option<char>, String)> = Vec::new();
    let mut i = 0usize;
    while i + 2 < matched.len() {
        let g0 = matched[i];
        let g1 = matched[i + 1];
        let u0 = g0.glyph.unicode.as_deref().unwrap_or("");
        let u1 = g1.glyph.unicode.as_deref().unwrap_or("");
        let s0 = crate::extract::em(g0.show);
        let s1 = crate::extract::em(g1.show);
        if u0 == "1"
            && u1 == "0"
            && s0 >= source_size * 0.85
            && s1 >= source_size * 0.85
            && (g0.glyph.origin[1] - g1.glyph.origin[1]).abs() < source_size * 0.15
        {
            let base_y = g1.glyph.origin[1];
            let mut j = i + 2;
            let mut exp_str = String::new();
            while j < matched.len() && exp_str.chars().count() < 4 {
                let gj = matched[j];
                let uj = gj.glyph.unicode.as_deref().unwrap_or("");
                let sj = crate::extract::em(gj.show);
                if sj < source_size * 0.85
                    && gj.glyph.origin[1] < base_y - source_size * 0.15
                    && !uj.is_empty()
                    && uj.chars().all(|c| c.is_ascii_digit() || is_minus_like(c) || c == '+')
                {
                    exp_str.push_str(uj);
                    j += 1;
                } else {
                    break;
                }
            }
            if !exp_str.is_empty() {
                let mut cs = exp_str.chars().peekable();
                let sign = match cs.peek().copied() {
                    Some(c) if is_minus_like(c) => {
                        cs.next();
                        Some('-')
                    }
                    Some('+') => {
                        cs.next();
                        Some('+')
                    }
                    _ => None,
                };
                let digits: String = cs.collect();
                if !digits.is_empty() && digits.chars().all(|c| c.is_ascii_digit()) {
                    let item = (sign, digits);
                    if !sci_exps.contains(&item) {
                        sci_exps.push(item);
                    }
                    i = j;
                    continue;
                }
            }
        }
        i += 1;
    }

    // 规则 3：检测源字形中真实存在的一般行内数学变量上标/下标（单字符基变量 + 缩小且上下偏移的脚本簇）
    let mut var_scripts: Vec<(char, bool, String)> = Vec::new();
    let mut k = 1usize;
    while k < matched.len() {
        let g = matched[k];
        let u = g.glyph.unicode.as_deref().unwrap_or("");
        let sz = crate::extract::em(g.show);
        if u.is_empty() || u.chars().all(char::is_whitespace) || sz >= source_size * 0.85 {
            k += 1;
            continue;
        }
        // 查找紧邻的常规大小前导字形（同一行，间距不过大）
        let prev = matched[k - 1];
        let prev_u = prev.glyph.unicode.as_deref().unwrap_or("");
        let prev_sz = crate::extract::em(prev.show);
        let gap_prev = g.glyph.origin[0] - prev.glyph.origin[0] - prev.glyph.advance[0];
        let prev_single: Option<char> = {
            let mut it = prev_u.chars();
            match (it.next(), it.next()) {
                (Some(c), None) if is_math_base_char(c) => Some(c),
                _ => None,
            }
        };
        let Some(base_ch) = prev_single else {
            k += 1;
            continue;
        };
        if prev_sz < source_size * 0.85 || gap_prev < -source_size * 0.3 || gap_prev > source_size * 0.65 {
            k += 1;
            continue;
        }
        // 确认 prev 为独立单字符基变量（左边不是同一英文词内相连字母）
        let isolated_left = if k < 2 {
            true
        } else {
            let p2 = matched[k - 2];
            let p2_u = p2.glyph.unicode.as_deref().unwrap_or("");
            let gap2 = prev.glyph.origin[0] - p2.glyph.origin[0] - p2.glyph.advance[0];
            let dy2 = (prev.glyph.origin[1] - p2.glyph.origin[1]).abs();
            dy2 > source_size * 0.4
                || gap2 > source_size * 0.12
                || !p2_u.chars().last().is_some_and(|c| c.is_ascii_alphabetic())
        };
        if !isolated_left {
            k += 1;
            continue;
        }

        let dy = g.glyph.origin[1] - prev.glyph.origin[1];
        let is_sup = if dy < -source_size * 0.12 {
            true
        } else if dy > source_size * 0.08 {
            false
        } else {
            k += 1;
            continue;
        };

        // 收集同一上下标高度的连续缩小字形簇（1..=6 字符）
        let ref_y = g.glyph.origin[1];
        let mut j = k;
        let mut script = String::new();
        while j < matched.len() && script.chars().count() < 6 {
            let gj = matched[j];
            let uj = gj.glyph.unicode.as_deref().unwrap_or("");
            let sj = crate::extract::em(gj.show);
            if sj < source_size * 0.85
                && (gj.glyph.origin[1] - ref_y).abs() < source_size * 0.15
                && !uj.is_empty()
                && uj.chars().all(is_valid_script_char)
            {
                if j > k {
                    let gp = gj.glyph.origin[0] - matched[j - 1].glyph.origin[0] - matched[j - 1].glyph.advance[0];
                    if gp > source_size * 0.35 || gp < -source_size * 0.3 {
                        break;
                    }
                }
                script.push_str(uj);
                j += 1;
            } else {
                break;
            }
        }
        if !script.is_empty() && !is_common_two_letter_word(base_ch, &script) {
            let item = (base_ch, is_sup, script);
            if !var_scripts.contains(&item) {
                var_scripts.push(item);
            }
            k = j;
            continue;
        }
        k += 1;
    }

    match_dst_script_ranges(marker.as_deref(), &sci_exps, &var_scripts, dst)
}

fn build_target(
    trace: &Trace,
    entry: usize,
    kind: String,
    src: String,
    dst: String,
    method: &str,
    explicit_rect: Option<Rect>,
    explicit_size: Option<f64>,
    style: Option<String>,
    align: Option<String>,
    lineheight: Option<f64>,
    matched: &[&FlatGlyph<'_>],
) -> Result<LocatedTarget> {
    ensure!(!matched.is_empty(), "entry #{entry}: no matched glyphs");
    let first = matched[0];
    let paint=&first.show.state;
    ensure!(matched.iter().all(|f|!f.show.protected_paint()),
        "entry #{entry}: ActualText or unsupported graphics state, use fallback");
    ensure!(matched.iter().all(|f|{
        let s=&f.show.state;
        s.render==paint.render && (s.fill_alpha,s.stroke_alpha)==(paint.fill_alpha,paint.stroke_alpha)
            && (s.render==0 || (s.stroke_color==paint.stroke_color && s.line_width==paint.line_width))
    }),"entry #{entry}: mixed opacity or stroke, split or use fallback");
    let owner_path = first.show.path.clone();
    for fg in matched {
        ensure!(
            fg.show.path == owner_path,
            "entry #{entry}: matched glyphs cross different Form XObject call paths"
        );
    }

    // 计算字形紧密包围框、主流字号与主流填充色（避免段首灰色引文链接拉灰整段正文）
    let mut glyph_bbox = first.glyph.bbox;
    let mut size_hist: BTreeMap<i64, usize> = BTreeMap::new();
    let mut color_hist: BTreeMap<String, (usize, FillColor)> = BTreeMap::new();
    for fg in matched {
        glyph_bbox = rect_union(glyph_bbox, fg.glyph.bbox);
        let key = (crate::extract::em(fg.show) * 100.0).round() as i64;
        *size_hist.entry(key).or_insert(0) += 1;
        let ckey = fg.show.state.fill_color.to_pdf_ops();
        color_hist
            .entry(ckey)
            .and_modify(|(cnt, _)| *cnt += 1)
            .or_insert_with(|| (1, fg.show.state.fill_color.clone()));
    }
    let source_size = size_hist
        .into_iter()
        .max_by_key(|&(_, count)| count)
        .map(|(k, _)| k as f64 / 100.0)
        .unwrap_or(first.show.state.size);
    let dominant_color = color_hist
        .into_values()
        .max_by_key(|(cnt, _)| *cnt)
        .map(|(_, c)| c)
        .unwrap_or_else(|| first.show.state.fill_color.clone());

    let rect = explicit_rect.unwrap_or(glyph_bbox);
    let style_str = style.unwrap_or_else(|| "body".to_string());
    let align_str = align.unwrap_or_else(|| {
        if matches!(style_str.as_str(), "title" | "headc" | "caption") {
            "center".to_string()
        } else {
            "left".to_string()
        }
    });
    let lh = lineheight.unwrap_or(1.1);
    ensure!((1.0..=2.0).contains(&lh), "entry #{entry}: lineheight {lh} out of range [1, 2]");

    let eff_size = explicit_size.unwrap_or(source_size);
    let rect_h = (rect[3] - rect[1]).max(0.0);
    let one_line = !dst.contains('\n')
        && (kind == "SPAN"
            || (kind == "RECT" && rect_h < eff_size * 1.65)
            || (glyph_bbox[3] - glyph_bbox[1] < eff_size * 1.65 && explicit_rect.is_none()));

    // 首行基线：取与最顶部字形同一行的字形的典型基线 Y
    let top_y = matched
        .iter()
        .map(|fg| fg.glyph.origin[1])
        .fold(f64::INFINITY, f64::min);
    let baseline_y = matched
        .iter()
        .filter(|fg| (fg.glyph.origin[1] - top_y).abs() <= eff_size * 0.35)
        .max_by_key(|fg| (fg.show.state.size * 100.0).round() as i64)
        .map(|fg| fg.glyph.origin[1])
        .unwrap_or(first.glyph.origin[1]);

    // 按 Show 分组生成溯源切片
    let mut by_show: BTreeMap<usize, Vec<&Glyph>> = BTreeMap::new();
    let mut glyph_ids = Vec::with_capacity(matched.len());
    let mut matched_text = String::new();
    for fg in matched {
        glyph_ids.push(fg.glyph.id);
        by_show.entry(fg.show_idx).or_default().push(fg.glyph);
        if let Some(u) = &fg.glyph.unicode {
            matched_text.push_str(u);
        }
    }

    let mut slices = Vec::with_capacity(by_show.len());
    for (show_idx, glyphs) in by_show {
        let show = &trace.shows[show_idx];
        let gids: Vec<usize> = glyphs.iter().map(|g| g.id).collect();
        let byte_spans: Vec<Span> = glyphs.iter().map(|g| g.bytes).collect();
        slices.push(ShowSlice {
            show_index: show_idx,
            stream: show.stream,
            path: show.path.clone(),
            op: show.op,
            operator: show.name.clone(),
            op_range: show.range,
            full_show: gids.len() == show.glyphs.len(),
            glyph_ids: gids,
            byte_spans,
        });
    }

    // 插入点：放在该条目最后一个受影响 Show 所属的 BT..ET 块之后，保持原有层叠顺序
    let last = matched[matched.len() - 1];
    let bold_prefix_chars = detect_bold_prefix_chars(matched, &style_str, &dst);
    let (mut sup_ranges, sub_ranges) = detect_script_ranges(matched, source_size, baseline_y, &dst);
    sup_ranges.extend(crate::links::academic::footnote_ranges(trace,&glyph_ids,source_size,&dst));
    let sup_ranges=dedup_non_overlapping(sup_ranges);

    Ok(LocatedTarget {
        entry,
        kind,
        src,
        dst,
        method: method.to_string(),
        style: style_str,
        align: align_str,
        lineheight: lh,
        explicit_size,
        source_size,
        one_line,
        bold_prefix_chars,
        sup_ranges,
        sub_ranges,
        rect,
        glyph_bbox,
        baseline_y,
        fill_color: dominant_color,
        stroke_color: paint.stroke_color.clone(),
        render_mode: paint.render,
        line_width: paint.line_width,
        restore_alpha: last.show.reset_alpha.then_some([paint.fill_alpha,paint.stroke_alpha]),
        owner_path,
        insert_et_stream: last.show.et_stream,
        insert_et_op: last.show.et_op,
        insert_et_range: last.show.et_range,
        insert_et_ctm: last.show.et_ctm,
        glyph_ids,
        matched_text,
        slices,
    })
}

/// 根据计划文件自动定位本页所有待写回条目（或仅定位 entry_filter 指定的条目编号集合）。
pub fn locate_plan(
    trace: &Trace,
    plan: &Plan,
    entry_filter: Option<&HashSet<usize>>,
) -> Result<LocateReport> {
    let flat = flatten(trace);
    let all_refs: Vec<&FlatGlyph<'_>> = flat.iter().collect();
    let mut targets = Vec::new();
    let mut unmatched = Vec::new();
    let mut claimed: HashSet<usize> = HashSet::new();

    for (entry_id, row) in &plan.rows {
        if row.p != trace.page {
            continue;
        }
        if let Some(filter) = entry_filter {
            if !filter.contains(entry_id) {
                continue;
            }
        }
        if row.dst.trim().is_empty()
            || matches!(row.status.as_deref(), Some("skip") | Some("fallback"))
        {
            continue;
        }

        let res: Result<(Vec<&FlatGlyph<'_>>, &str)> = match row.kind.as_str() {
            _ if row.glyphs.is_some() => {
                let [a,b]=row.glyphs.unwrap();
                ensure!(a<b && b<=flat.len(),"entry #{entry_id}: glyphs outside page");
                let chosen=&all_refs[a..b];
                let actual:String=chosen.iter().filter_map(|fg|fg.glyph.unicode.as_deref()).collect();
                ensure!(!row.src.trim().is_empty() && actual.split_whitespace().collect::<String>()==row.src.split_whitespace().collect::<String>(),
                        "entry #{entry_id}: native source changed");
                ensure!(!chosen.iter().any(|f|crate::extract::unsafe_glyph(f.show,f.glyph)), "entry #{entry_id}: protected or unmapped glyphs");
                Ok((chosen.to_vec(),"source_glyph_range"))
            }
            "RECT" => {
                let rect = row
                    .rect
                    .with_context(|| format!("entry #{entry_id}: RECT missing rect"))?;
                let geo = geometric_candidates(&flat, rect);
                if geo.is_empty() {
                    Err(anyhow::anyhow!("no glyphs inside rect {rect:?}"))
                } else if row.src.trim().is_empty() {
                    Ok((geo, "rect_geometry_only"))
                } else {
                    match_glyphs_by_text(&geo, &row.src, false)
                }
            }
            "PARA" | "SPAN" => {
                if let Some(rect) = row.rect {
                    let geo = geometric_candidates(&flat, rect);
                    if !geo.is_empty() && !row.src.trim().is_empty() {
                        match_glyphs_by_text(&geo, &row.src, true)
                    } else if !geo.is_empty() {
                        Ok((geo, "rect_geometry_only"))
                    } else {
                        match_glyphs_by_text(&all_refs, &row.src, true)
                    }
                } else {
                    match_glyphs_by_text(&all_refs, &row.src, true)
                }
            }
            other => Err(anyhow::anyhow!("unsupported plan row type {other}")),
        };

        match res {
            Ok((matched, method)) => {
                // 检查字形互斥性，防止两条目争抢同一原字形
                let overlap = matched.iter().any(|fg| claimed.contains(&fg.glyph.id));
                if overlap {
                    unmatched.push((
                        *entry_id,
                        "glyph overlap with another located entry".to_string(),
                    ));
                    continue;
                }
                match build_target(
                    trace,
                    *entry_id,
                    row.kind.clone(),
                    row.src.clone(),
                    row.dst.clone(),
                    method,
                    row.rect,
                    row.size,
                    row.style.clone(),
                    row.align.clone(),
                    row.lineheight,
                    &matched,
                ) {
                    Ok(target) => {
                        for &gid in &target.glyph_ids {
                            claimed.insert(gid);
                        }
                        targets.push(target);
                    }
                    Err(e) => unmatched.push((*entry_id, e.to_string())),
                }
            }
            Err(e) => unmatched.push((*entry_id, e.to_string())),
        }
    }

    Ok(LocateReport {
        page: trace.page,
        source_sha256: plan.meta.source_sha256.clone(),
        targets,
        unmatched,
    })
}

/// 第一轮验证：直接按显式字形 ID 范围定位目标，分离“字形定位”与“写回”两个问题。
pub fn locate_explicit(
    trace: &Trace,
    source_sha256: &str,
    specs: &[ExplicitTargetSpec],
) -> Result<LocateReport> {
    let flat = flatten(trace);
    let mut targets = Vec::new();
    let mut claimed: HashSet<usize> = HashSet::new();

    for spec in specs {
        ensure!(
            spec.glyph_start <= spec.glyph_end,
            "explicit target #{}: invalid glyph range {}..={}",
            spec.id,
            spec.glyph_start,
            spec.glyph_end
        );
        let matched: Vec<&FlatGlyph<'_>> = flat
            .iter()
            .filter(|fg| fg.glyph.id >= spec.glyph_start && fg.glyph.id <= spec.glyph_end)
            .collect();
        ensure!(
            !matched.is_empty() && spec.glyph_end<flat.len() && !spec.dst.trim().is_empty(),
            "explicit target #{}: no glyphs in range {}..={}",
            spec.id,
            spec.glyph_start,
            spec.glyph_end
        );
        for fg in &matched {
            ensure!(
                claimed.insert(fg.glyph.id),
                "explicit target #{}: overlapping glyph {}",
                spec.id,
                fg.glyph.id
            );
        }
        let target = build_target(
            trace,
            spec.id,
            "EXPLICIT".to_string(),
            String::new(),
            spec.dst.clone(),
            "explicit_glyph_range",
            spec.rect,
            spec.size,
            spec.style.clone(),
            spec.align.clone(),
            spec.lineheight,
            &matched,
        )?;
        targets.push(target);
    }

    Ok(LocateReport {
        page: trace.page,
        source_sha256: source_sha256.to_string(),
        targets,
        unmatched: vec![],
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bold_font_name_and_lead_in_prefix_detection() {
        assert!(is_bold_font_name("ABCDEF+NimbusRomNo9L-Medi"));
        assert!(is_bold_font_name("SFBX1000"));
        assert!(is_bold_font_name("TeXGyreBonum-Bold"));
        assert!(is_bold_font_name("TimesNewRomanPS-BoldMT"));
        assert!(!is_bold_font_name("NimbusRomNo9L-Regu"));
        assert!(!is_bold_font_name("NimbusRomNo9L-ReguItal"));
        assert!(!is_bold_font_name("SFRM1000"));
        assert!(!is_bold_font_name("CMR10"));

        // 图表编号标签
        let f1 = "图 1. DRIVE 数据集上视网膜血管分割网络的对比。";
        assert_eq!(f1.chars().take(match_dst_lead_chars("Fig. 1.", f1)).collect::<String>(), "图 1.");
        let t3 = "表 3. DRIVE 上的消融实验（仅 BCE 损失）。";
        assert_eq!(t3.chars().take(match_dst_lead_chars("Table 3.", t3)).collect::<String>(), "表 3.");

        // 行内粗体段首小标题（CJK + space + CJK，不受中英混排空格干扰）
        let s1 = "组件分析 由于在相同通道配置下，SA-UNet 已验证了有效性。";
        assert_eq!(s1.chars().take(match_dst_lead_chars("Component Analysis", s1)).collect::<String>(), "组件分析");
        let s2 = "与最先进方法的对比 除我们从头重新训练的模型外，其余结果取自原论文。";
        assert_eq!(s2.chars().take(match_dst_lead_chars("Comparison with State-of-the-Art Methods", s2)).collect::<String>(), "与最先进方法的对比");
        let s3 = "基于 U-Net 的组件分析 我们进一步验证了各模块的独立增益。";
        assert_eq!(s3.chars().take(match_dst_lead_chars("U-Net Component Analysis", s3)).collect::<String>(), "基于 U-Net 的组件分析");
        let s4 = "初始伪标签生成。所有眼底图像均经过物理预处理流程。";
        assert_eq!(s4.chars().take(match_dst_lead_chars("Initial Pseudo-Label Generation.", s4)).collect::<String>(), "初始伪标签生成。");
        let s5 = "关键词：半监督分割、单标注学习、视网膜血管分割。";
        assert_eq!(s5.chars().take(match_dst_lead_chars("Keywords:", s5)).collect::<String>(), "关键词：");
        // 原文无句点但译文在段首短小标题后加中文句号 "。"（如 Run 3 实测）
        let s5b = "组件分析。由于 SA-UNet 在相同通道配置下已验证了模块有效性。";
        assert_eq!(s5b.chars().take(match_dst_lead_chars("Component Analysis", s5b)).collect::<String>(), "组件分析。");
        let s5c = "与最先进方法的对比。除我们从头重新训练的模型外，其余结果取自原论文。";
        assert_eq!(s5c.chars().take(match_dst_lead_chars("Comparison with State-of-the-Art Methods", s5c)).collect::<String>(), "与最先进方法的对比。");
        // 无明确边界时安全回退 0，避免误加粗整句
        let s6 = "这一整段没有明显分隔符因此不能随意截断加粗。";
        assert_eq!(match_dst_lead_chars("Lead Heading", s6), 0);

        // 源字形溯源驱动的上下标区间匹配：机构编号 + 科学计数法指数 + 一般行内数学变量
        assert_eq!(
            match_dst_script_ranges(Some("1"), &[], &[], "1丹麦技术大学应用数学与计算机科学系").0,
            vec![[0, 1]]
        );
        assert_eq!(match_dst_script_ranges(Some("1"), &[], &[], "1. 引言").0, Vec::<[usize; 2]>::new());
        let sci = "加入 ϵ = 10−7 以保证数值稳定，学习率为 1 × 10-3，而 10 - 3 = 7 不变。";
        let exps = vec![(Some('-'), "7".to_string()), (Some('-'), "3".to_string())];
        let (hits, _) = match_dst_script_ranges(None, &exps, &[], sci);
        let extracted: Vec<String> = hits
            .iter()
            .map(|&[a, b]| sci.chars().skip(a).take(b - a).collect())
            .collect();
        assert_eq!(extracted, vec!["−7", "-3"]);

        // 一般行内数学变量（上标 F e / f 7×7，下标 yi / pi / LMCC / Ltotal / λ1 / λ2，且不误伤 pixel / Layer）
        let vars = vec![
            ('F', true, "e".to_string()),
            ('f', true, "7×7".to_string()),
            ('y', false, "i".to_string()),
            ('p', false, "i".to_string()),
            ('L', false, "total".to_string()),
            ('L', false, "BCE".to_string()),
            ('L', false, "MCC".to_string()),
            ('λ', false, "1".to_string()),
            ('λ', false, "2".to_string()),
        ];
        let math_dst = "其中 f 7×7(·) 作用于特征 F e，对 pixel 中 yi 与 pi 计算 Ltotal = λ1 LBCE + λ2 LMCC（Layer 不变）。";
        let (v_sups, v_subs) = match_dst_script_ranges(None, &[], &vars, math_dst);
        let sup_txts: Vec<String> = v_sups.iter().map(|&[a, b]| math_dst.chars().skip(a).take(b - a).collect()).collect();
        let sub_txts: Vec<String> = v_subs.iter().map(|&[a, b]| math_dst.chars().skip(a).take(b - a).collect()).collect();
        assert_eq!(sup_txts, vec!["7×7", "e"]);
        assert_eq!(sub_txts, vec!["i", "i", "total", "1", "BCE", "2", "MCC"]);
    }
}

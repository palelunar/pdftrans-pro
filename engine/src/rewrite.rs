//! 字形级无损内容流重写引擎：
//! 1. 共享 Form XObject 递归写时复制（Copy-on-Write），确保未选中调用实例零改动；
//! 2. 精确删改 Tj / TJ / ' / " 中的选定字形，并以精确等价 TJ 位移补偿保持 Tm/Tlm 零漂移；
//! 3. 在受控 `q ... Q` 图形状态与原层叠位置插入中文子集译文（支持主字体 + 数学符号回退字体链），禁止白色矩形覆盖；
//! 4. 重写完成后立即执行严格重新加载、重新 Trace 验证与链接重定位。
use crate::{
    embed::{EmbeddedFontChain, EmbeddedFontStats, FontChain},
    geometry::Matrix,
    layout::{self, LayoutResult, PlacedLine},
    links::{self, LinkReport},
    locate::LocatedTarget,
    scan,
    trace::{self, Show, Trace},
};
use anyhow::{Context, Result, ensure};
use lopdf::{Dictionary, Document, Object, ObjectId};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

#[derive(Debug, Clone, Serialize)]
pub struct RewrittenEntryReport {
    pub entry: usize,
    pub kind: String,
    pub method: String,
    pub src: String,
    pub dst: String,
    pub deleted_glyphs: usize,
    pub source_size: f64,
    pub placed_size: f64,
    pub shrink_ratio: f64,
    pub lineheight: f64,
    pub lines: Vec<PlacedLine>,
    pub form_cow: bool,
    pub target_stream: ObjectId,
}

#[derive(Debug, Clone, Serialize)]
pub struct VerifySummary {
    pub reload_ok: bool,
    pub retrace_shows: usize,
    pub retrace_glyphs: usize,
    pub translations_verified: usize,
    pub missing_translations: Vec<usize>,
    pub residual_source_hits: Vec<(usize, String)>,
}

#[derive(Debug, Clone, Serialize)]
pub struct RewriteReport {
    pub page: u32,
    pub entries_requested: usize,
    pub entries_written: usize,
    pub fonts_embedded: Vec<EmbeddedFontStats>,
    pub cloned_forms: Vec<(ObjectId, ObjectId, String)>,
    pub written: Vec<RewrittenEntryReport>,
    pub skipped_fit_failure: Vec<(usize, String)>,
    pub links: LinkReport,
    pub column_separators: Vec<crate::spacing::Separator>,
    pub verification: VerifySummary,
}

#[derive(Debug, Clone)]
struct BytePatch {
    start: usize,
    end: usize,
    replacement: Vec<u8>,
}

fn is_heading_style(style: &str) -> bool {
    matches!(style, "heading" | "title" | "headc")
}

fn ensure_own_page_resources(doc: &mut Document, page_ref: ObjectId) -> Result<Dictionary> {
    let dict = doc.get_dictionary(page_ref)?;
    let existing = trace::inherited(doc, dict, b"Resources")?
        .context("page missing /Resources")?
        .as_dict()?
        .clone();
    Ok(existing)
}

fn register_resource(
    doc: &Document,
    resources: &mut Dictionary,
    sub_key: &[u8],
    prefix: &str,
    obj_id: ObjectId,
) -> Result<String> {
    let mut sub = if resources.has(sub_key) {
        resources.get_deref(sub_key, doc)?.as_dict()?.clone()
    } else {
        Dictionary::new()
    };
    let mut n = 0usize;
    let name = loop {
        let cand = format!("{prefix}{n}");
        if !sub.has(cand.as_bytes()) {
            break cand;
        }
        n += 1;
    };
    sub.set(name.as_bytes().to_vec(), Object::Reference(obj_id));
    resources.set(sub_key.to_vec(), Object::Dictionary(sub));
    Ok(name)
}

fn fmt_num(v: f64) -> String {
    if v.abs() < 1e-7 {
        return "0".to_string();
    }
    let rounded = (v * 10000.0).round() / 10000.0;
    if (rounded - rounded.round()).abs() < 1e-7 {
        format!("{}", rounded.round() as i64)
    } else {
        let s = format!("{rounded:.4}");
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    }
}

fn encode_retained_bytes(bytes: &[u8], is_cid: bool) -> String {
    if is_cid {
        let mut s = String::with_capacity(bytes.len() * 2 + 2);
        s.push('<');
        for &b in bytes {
            std::fmt::Write::write_fmt(&mut s, format_args!("{b:02X}")).unwrap();
        }
        s.push('>');
        return s;
    }
    let mut s = String::with_capacity(bytes.len() + 2);
    s.push('(');
    for &b in bytes {
        match b {
            b'(' => s.push_str(r"\("),
            b')' => s.push_str(r"\)"),
            b'\\' => s.push_str(r"\\"),
            b'\n' => s.push_str(r"\n"),
            b'\r' => s.push_str(r"\r"),
            b'\t' => s.push_str(r"\t"),
            0x20..=0x7E => s.push(b as char),
            _ => std::fmt::Write::write_fmt(&mut s, format_args!("\\{b:03o}")).unwrap(),
        }
    }
    s.push(')');
    s
}

/// PDF 1.7 §9.4.4 精确位移补偿：删除一个字形时返回等效 TJ 调整值。
fn glyph_equiv_tj_adjustment(show: &Show, width: f64, code: u32) -> f64 {
    let g = &show.state;
    if g.size.abs() < 1e-9 {
        return 0.0;
    }
    let word = if !show.font_is_cid && code == 32 {
        g.word_space
    } else {
        0.0
    };
    -(width + (g.char_space + word) * 1000.0 / g.size)
}

fn rewrite_show_op(show: &Show, deleted_ids: &HashSet<usize>, separator: Option<&crate::spacing::Draw>) -> Result<Vec<u8>> {
    let mut adjs_by_item: BTreeMap<usize, f64> = BTreeMap::new();
    let mut max_item = 0usize;
    for &(item, val) in &show.adjustments {
        adjs_by_item.insert(item, val);
        max_item = max_item.max(item);
    }
    let mut glyphs_by_item: BTreeMap<usize, Vec<&trace::Glyph>> = BTreeMap::new();
    for g in &show.glyphs {
        glyphs_by_item.entry(g.item).or_default().push(g);
        max_item = max_item.max(g.item);
    }

    let mut tj_tokens: Vec<String> = Vec::new();
    let mut retained_bytes: Vec<u8> = Vec::new();
    let mut pending_adj = 0.0_f64;

    let flush_retained = |buf: &mut Vec<u8>, out: &mut Vec<String>, is_cid: bool| {
        if !buf.is_empty() {
            out.push(encode_retained_bytes(buf, is_cid));
            buf.clear();
        }
    };
    let flush_adj = |adj: &mut f64, out: &mut Vec<String>| {
        if adj.abs() > 1e-6 {
            out.push(fmt_num(*adj));
            *adj = 0.0;
        }
    };

    for item in 0..=max_item {
        if let Some(&adj) = adjs_by_item.get(&item) {
            flush_retained(&mut retained_bytes, &mut tj_tokens, show.font_is_cid);
            pending_adj += adj;
        }
        if let Some(glyphs) = glyphs_by_item.get(&item) {
            for g in glyphs {
                if deleted_ids.contains(&g.id) {
                    flush_retained(&mut retained_bytes, &mut tj_tokens, show.font_is_cid);
                    pending_adj += glyph_equiv_tj_adjustment(show, g.width, g.code);
                } else {
                    if let Some(tab)=separator.filter(|tab|!tab.at_end && tab.before==Some(g.id)) {
                        flush_retained(&mut retained_bytes,&mut tj_tokens,show.font_is_cid);
                        pending_adj+=tab.advance;
                        flush_adj(&mut pending_adj,&mut tj_tokens);
                        if tj_tokens.is_empty() { tj_tokens.push("0".into()); }
                        tj_tokens.push(format!("] TJ\n{}\n[",tab.operators));
                    }
                    flush_adj(&mut pending_adj, &mut tj_tokens);
                    if show.font_is_cid {
                        let cid = u16::try_from(g.code).context("CID > u16::MAX")?;
                        retained_bytes.extend_from_slice(&cid.to_be_bytes());
                    } else {
                        retained_bytes.push(u8::try_from(g.code).context("code > u8::MAX")?);
                    }
                }
            }
        }
    }
    flush_retained(&mut retained_bytes, &mut tj_tokens, show.font_is_cid);
    let end_sep = separator.filter(|tab| tab.at_end);
    if let Some(tab) = end_sep {
        pending_adj += tab.advance;
    }
    flush_adj(&mut pending_adj, &mut tj_tokens);

    let mut prefix = String::new();
    match show.name.as_str() {
        "'" => prefix.push_str("T* "),
        "\"" => {
            prefix.push_str(&format!(
                "{} Tw {} Tc T* ",
                fmt_num(show.state.word_space),
                fmt_num(show.state.char_space)
            ));
        }
        _ => {}
    }

    let mut body = if tj_tokens.is_empty() {
        prefix.trim_end().to_string()
    } else {
        format!("{prefix}[{}] TJ", tj_tokens.join(" "))
    };
    if let Some(tab) = end_sep {
        if !body.is_empty() {
            body.push('\n');
        }
        body.push_str(&tab.operators);
    }
    Ok(body.into_bytes())
}

fn build_translation_draw_block(
    target: &LocatedTarget,
    alpha_name: Option<&str>,
    layout: &LayoutResult,
    body_chain: &FontChain,
    embedded_body: Option<&EmbeddedFontChain>,
    body_slot_names: &[Option<String>],
    heading_chain: Option<&FontChain>,
    embedded_heading: Option<&EmbeddedFontChain>,
    heading_slot_names: &[Option<String>],
    crop_box: [f64; 4],
    rotation: i32,
) -> Result<Vec<u8>> {
    let view = crate::geometry::pdf_to_view_matrix(crop_box, rotation);
    let view_to_pdf = view.invert().context("non-invertible page view matrix")?;
    let inv_et_ctm = target
        .insert_et_ctm
        .invert()
        .with_context(|| format!("entry #{}: non-invertible CTM at ET", target.entry))?;

    let mut out = String::new();
    out.push_str("\nq\n");
    if let Some(name)=alpha_name {out.push_str(&format!("/{name} gs\n"));}
    if target.render_mode!=1 {out.push_str(&target.fill_color.to_pdf_ops());}
    if target.render_mode!=0 {
        out.push_str(&format!("\n{} {} w",target.stroke_color.to_pdf_ops().to_ascii_uppercase(),fmt_num(target.line_width)));
    }
    out.push_str(&format!("\nBT\n0 Tc 0 Tw 100 Tz 0 Ts {} Tr\n",target.render_mode));

    // script_mode: 0 = 常规，1 = 上标，2 = 下标
    let mut current_font: Option<(bool, usize, u8)> = None;
    let has_heading = heading_chain.is_some() && embedded_heading.is_some();

    for line in &layout.lines {
        if line.text.is_empty() {
            continue;
        }
        // 将本行按 (is_bold, script_mode) 拆分为连续同样式片段，确保基线与字号精确匹配
        let mut segments: Vec<(bool, u8, String, Option<f64>)> = Vec::new();
        for (idx, ch) in line.text.chars().enumerate() {
            let is_bold = has_heading && idx < line.bold_chars;
            let script_mode: u8 = if layout::is_in_ranges(idx, &line.sup_ranges) {
                1
            } else if layout::is_in_ranges(idx, &line.sub_ranges) {
                2
            } else {
                0
            };
            let tab=line.stops.get(&idx).copied();
            if tab.is_none() && let Some(last) = segments.last_mut() {
                if last.0 == is_bold && last.1 == script_mode {
                    last.2.push(ch);
                    continue;
                }
            }
            let mut s = String::new();
            s.push(ch);
            segments.push((is_bold, script_mode, s, tab));
        }

        let mut cur_x = line.x;
        let mut prev_mode: Option<u8> = None;
        for (is_bold, script_mode, seg, tab) in segments {
            if let Some(x)=tab {cur_x=x;prev_mode=None;}
            let seg_size = if script_mode != 0 {
                layout.font_size * layout::SUP_SCALE
            } else {
                layout.font_size
            };
            // 行首或基线在常规/上标/下标之间切换时，发射精确 Tm 定位
            if prev_mode != Some(script_mode) {
                let eff_y = match script_mode {
                    1 => line.baseline_y - line.sup_rise,
                    2 => line.baseline_y + line.sub_drop,
                    _ => line.baseline_y,
                };
                let glyph_to_pdf = view_to_pdf.concat(Matrix([1., 0., 0., -1., cur_x, eff_y]));
                let tm = inv_et_ctm.concat(glyph_to_pdf);
                out.push_str(&format!(
                    "{} {} {} {} {} {} Tm\n",
                    fmt_num(tm.0[0]),
                    fmt_num(tm.0[1]),
                    fmt_num(tm.0[2]),
                    fmt_num(tm.0[3]),
                    fmt_num(tm.0[4]),
                    fmt_num(tm.0[5]),
                ));
                prev_mode = Some(script_mode);
            }

            let (chain, emb_chain, slot_names) = if is_bold {
                (
                    heading_chain.context("missing heading font chain")?,
                    embedded_heading.context("missing embedded heading font chain")?,
                    heading_slot_names,
                )
            } else {
                (
                    body_chain,
                    embedded_body.context("missing embedded body font chain")?,
                    body_slot_names,
                )
            };
            let runs = emb_chain.split_runs(&seg)?;
            for (slot_idx, run_text) in runs {
                if current_font != Some((is_bold, slot_idx, script_mode)) {
                    let res_name = slot_names
                        .get(slot_idx)
                        .and_then(|o| o.as_deref())
                        .context("missing registered resource name for font slot")?;
                    out.push_str(&format!("/{res_name} {} Tf ", fmt_num(seg_size)));
                    current_font = Some((is_bold, slot_idx, script_mode));
                }
                let emb = emb_chain.slots[slot_idx]
                    .as_ref()
                    .context("missing embedded font for slot")?;
                let hex = emb.encode_hex(&run_text)?;
                out.push_str(&format!("<{hex}> Tj\n"));
                cur_x += chain.measure_text(&run_text, seg_size)?;
            }
        }
    }

    out.push_str("ET\nQ\n");
    Ok(out.into_bytes())
}

fn apply_byte_patches(original: &[u8], patches: &mut [BytePatch]) -> Result<Vec<u8>> {
    patches.sort_by_key(|p| (p.start, p.end));
    let mut cursor = 0usize;
    let mut out = Vec::with_capacity(original.len() + 256);
    for p in patches.iter() {
        ensure!(
            p.start >= cursor && p.end >= p.start && p.end <= original.len(),
            "overlapping or out-of-bounds stream patch: cursor={cursor}, patch={}..{}, len={}",
            p.start,
            p.end,
            original.len()
        );
        out.extend_from_slice(&original[cursor..p.start]);
        if !p.replacement.is_empty() {
            if let (Some(&prev), Some(&first)) = (out.last(), p.replacement.first()) {
                if !prev.is_ascii_whitespace() && !first.is_ascii_whitespace() {
                    out.push(b' ');
                }
            }
            out.extend_from_slice(&p.replacement);
            if p.end < original.len() {
                if let Some(&last) = p.replacement.last() {
                    let next = original[p.end];
                    if !last.is_ascii_whitespace() && !next.is_ascii_whitespace() {
                        out.push(b' ');
                    }
                }
            }
        }
        cursor = p.end;
    }
    out.extend_from_slice(&original[cursor..]);
    Ok(out)
}

fn find_op_range(stream_bytes: &[u8], target_op: usize) -> Result<[usize; 2]> {
    let mut found = None;
    scan::visit(stream_bytes, |idx, op| {
        if idx == target_op {
            found = Some(op.range);
        }
        Ok(())
    })?;
    found.with_context(|| format!("operation #{target_op} not found in stream"))
}

// Detach content slots shared by pages or repeated within a Contents array.
// Do this before tracing so the new object identities become the patch keys.
pub fn isolate_page(doc: &mut Document, p:u32)->Result<()>{
    let pages=doc.get_pages();
    let page=*pages.get(&p).context("page out of range")?;
    let mut slots=doc.get_page_contents(page);
    let mut seen=HashSet::new();
    let mut shared=HashSet::new();
    for id in pages.values().flat_map(|id|doc.get_page_contents(*id)){
        if !seen.insert(id){shared.insert(id);}
    }
    let mut changed=false;
    for id in &mut slots{
        if shared.contains(id){
            *id=doc.add_object(doc.get_object(*id)?.as_stream()?.clone());
            changed=true;
        }
    }
    if changed {
        let contents:Vec<Object>=slots.into_iter().map(Object::Reference).collect();
        doc.get_dictionary_mut(page)?.set("Contents",contents);
    }
    Ok(())
}

pub fn rewrite_page(
    doc:&mut Document,tr:&Trace,targets:&[LocatedTarget],body:&FontChain,heading:Option<&FontChain>
)->Result<(Vec<u8>, RewriteReport)>{
    let mut report=edit_page(doc,tr,targets,body,heading)?;
    ensure!(
        report.entries_written > 0,
        "all targets failed layout fitting: {:?}",
        report.skipped_fit_failure
    );
    let mut bytes=vec![];
    doc.save_to(&mut bytes)?;
    let after=trace::page(&crate::load(&bytes)?,tr.page)?;
    let written=targets.iter().filter(|t|report.written.iter().any(|w|w.entry==t.entry)).collect::<Vec<_>>();
    report.verification=self_verify(&after,&written)?;
    Ok((bytes, report))
}

pub fn edit_page(
    doc: &mut Document,
    trace: &Trace,
    targets: &[LocatedTarget],
    body_chain: &FontChain,
    heading_chain: Option<&FontChain>,
) -> Result<RewriteReport> {
    ensure!(!targets.is_empty(), "no targets to rewrite");

    // 1. 严格检查全部目标文本的字符覆盖率（同时支持整条粗体与段首粗体引导词）
    let mut body_texts: Vec<&str> = Vec::new();
    let mut heading_texts: Vec<&str> = Vec::new();
    for t in targets {
        if heading_chain.is_some() && (is_heading_style(&t.style) || t.bold_prefix_chars > 0) {
            let bold_n = if is_heading_style(&t.style) {
                t.dst.chars().count()
            } else {
                t.bold_prefix_chars
            };
            let (b_part, r_part) = layout::split_by_chars(&t.dst, bold_n);
            if !b_part.is_empty() {
                heading_texts.push(b_part);
            }
            if !r_part.is_empty() {
                body_texts.push(r_part);
            }
        } else {
            body_texts.push(&t.dst);
        }
    }
    if !body_texts.is_empty() {
        body_chain.check_coverage(&body_texts)?;
    }
    if let Some(hc) = heading_chain {
        if !heading_texts.is_empty() {
            hc.check_coverage(&heading_texts)?;
        }
    }

    let mut layouts: HashMap<usize, LayoutResult> = HashMap::new();
    let mut active_targets: Vec<&LocatedTarget> = Vec::new();
    let mut skipped_fit_failure: Vec<(usize, String)> = Vec::new();

    for t in targets {
        match layout::fit_target(trace,t, body_chain, heading_chain) {
            Ok(lay) => {
                layouts.insert(t.entry, lay);
                active_targets.push(t);
            }
            Err(e) => skipped_fit_failure.push((t.entry, e.to_string())),
        }
    }
    if active_targets.is_empty() {
        return Ok(RewriteReport {
            column_separators: vec![],
            page: trace.page,
            entries_requested: targets.len(),
            entries_written: 0,
            fonts_embedded: vec![],
            cloned_forms: vec![],
            written: vec![],
            skipped_fit_failure,
            links: LinkReport {
                total_before: trace.links.len(),
                total_after: trace.links.len(),
                preserved_untouched: trace.links.len(),
                relocated: 0,
                merged_fragments: 0,
                added_fragments: 0,
                unresolved: 0,
                items: vec![],
            },
            verification: VerifySummary {
                reload_ok: true,
                retrace_shows: trace.shows.len(),
                retrace_glyphs: trace.shows.iter().map(|s| s.glyphs.len()).sum(),
                translations_verified: 0,
                missing_translations: vec![],
                residual_source_hits: vec![],
            },
        });
    }

    // 2. 收集实际使用字符并按需子集化嵌入主字体及触发到的回退字体
    let mut body_chars: BTreeSet<char> = BTreeSet::new();
    let mut heading_chars: BTreeSet<char> = BTreeSet::new();
    for t in &active_targets {
        let lay = &layouts[&t.entry];
        let has_heading = heading_chain.is_some();
        for line in &lay.lines {
            for (idx, ch) in line.text.chars().enumerate() {
                if has_heading && idx < line.bold_chars {
                    heading_chars.insert(ch);
                } else {
                    body_chars.insert(ch);
                }
            }
        }
    }

    let embedded_body = if !body_chars.is_empty() {
        Some(body_chain.embed_subsets(doc, &body_chars)?)
    } else {
        None
    };
    let embedded_heading = if let (Some(hc), false) = (heading_chain, heading_chars.is_empty()) {
        Some(hc.embed_subsets(doc, &heading_chars)?)
    } else {
        None
    };

    // 3. 共享 Form XObject 递归写时复制（Copy-on-Write）
    let mut page_resources = ensure_own_page_resources(doc, trace.page_ref)?;
    let mut page_resources_dirty = false;
    let mut form_resources: HashMap<ObjectId, Dictionary> = HashMap::new();
    let mut cow_map: HashMap<Vec<(ObjectId, usize)>, ObjectId> = HashMap::new();
    let mut do_rewrites: HashMap<ObjectId, BTreeMap<usize, Vec<u8>>> = HashMap::new();
    let mut cloned_forms: Vec<(ObjectId, ObjectId, String)> = Vec::new();

    // A Form seen only once on this page can still be reused on another page.
    // Isolate the selected invocation at every depth.

    let mut resolved_targets: Vec<(Option<ObjectId>, bool)> = Vec::with_capacity(active_targets.len());
    for t in &active_targets {
        let path = &t.owner_path;
        if path.is_empty() {
            resolved_targets.push((None, false));
            continue;
        }
        let mut prefix: Vec<(ObjectId, usize)> = Vec::new();
        let mut parent_actual = path[0].caller;
        let mut current_form = path[0].form;

        for (depth, call) in path.iter().enumerate() {
            prefix.push((call.caller, call.op));
            if let Some(&existing_clone) = cow_map.get(&prefix) {
                parent_actual = existing_clone;
                current_form = existing_clone;
                continue;
            }
            let orig_stream = doc.get_object(call.form)?.as_stream()?.clone();
            let orig_res = if orig_stream.dict.has(b"Resources") {
                orig_stream
                    .dict
                    .get_deref(b"Resources", doc)?
                    .as_dict()?
                    .clone()
            } else if depth == 0 {
                page_resources.clone()
            } else {
                form_resources
                    .get(&parent_actual)
                    .cloned()
                    .unwrap_or_else(|| page_resources.clone())
            };
            let new_form_id = doc.add_object(orig_stream);
            form_resources.insert(new_form_id, orig_res);

            let new_xobj_name = if depth == 0 {
                page_resources_dirty = true;
                register_resource(doc, &mut page_resources, b"XObject", "PDFT_X", new_form_id)?
            } else {
                let p_res = form_resources
                    .entry(parent_actual)
                    .or_insert_with(|| page_resources.clone());
                register_resource(doc, p_res, b"XObject", "PDFT_X", new_form_id)?
            };
            do_rewrites
                .entry(parent_actual)
                .or_default()
                .insert(call.op, format!("/{new_xobj_name} Do").into_bytes());
            cloned_forms.push((call.form, new_form_id, new_xobj_name));
            cow_map.insert(prefix.clone(), new_form_id);
            parent_actual = new_form_id;
            current_form = new_form_id;
        }
        resolved_targets.push((Some(current_form), true));
    }

    // 4. 归集删除补丁与插入补丁
    let mut deletions_by_stream: HashMap<ObjectId, BTreeMap<usize, HashSet<usize>>> = HashMap::new();
    let mut insertions_by_stream: HashMap<ObjectId, BTreeMap<usize, Vec<u8>>> = HashMap::new();
    let mut container_font_name: HashMap<(Option<ObjectId>, ObjectId), String> = HashMap::new();
    let mut written_reports = Vec::with_capacity(active_targets.len());

    for (t, &(target_form, did_cow)) in active_targets.iter().zip(resolved_targets.iter()) {
        let lay = &layouts[&t.entry];
        let needs_heading = heading_chain.is_some()
            && embedded_heading.is_some()
            && lay.lines.iter().any(|l| l.bold_chars > 0);
        let needs_body = embedded_body.is_some()
            && lay
                .lines
                .iter()
                .any(|l| !needs_heading || l.bold_chars < l.text.chars().count());

        let mut register_chain_slots = |emb_chain: &EmbeddedFontChain, prefix: &str| -> Result<Vec<Option<String>>> {
            let mut slot_names: Vec<Option<String>> = Vec::with_capacity(emb_chain.slots.len());
            for slot in &emb_chain.slots {
                if let Some(emb) = slot {
                    let name = if let Some(cached) =
                        container_font_name.get(&(target_form, emb.font_id))
                    {
                        cached.clone()
                    } else {
                        let n = if let Some(fid) = target_form {
                            let res = form_resources.entry(fid).or_insert_with(|| {
                                doc.get_object(fid)
                                    .ok()
                                    .and_then(|o| o.as_stream().ok())
                                    .and_then(|s| s.dict.get_deref(b"Resources", doc).ok())
                                    .and_then(|o| o.as_dict().ok())
                                    .cloned()
                                    .unwrap_or_else(|| page_resources.clone())
                            });
                            register_resource(doc, res, b"Font", prefix, emb.font_id)?
                        } else {
                            page_resources_dirty = true;
                            register_resource(doc, &mut page_resources, b"Font", prefix, emb.font_id)?
                        };
                        container_font_name.insert((target_form, emb.font_id), n.clone());
                        n
                    };
                    slot_names.push(Some(name));
                } else {
                    slot_names.push(None);
                }
            }
            Ok(slot_names)
        };

        let body_slot_names = if needs_body {
            register_chain_slots(embedded_body.as_ref().unwrap(), "PDFT_F")?
        } else {
            Vec::new()
        };
        let heading_slot_names = if needs_heading {
            register_chain_slots(embedded_heading.as_ref().unwrap(), "PDFT_H")?
        } else {
            Vec::new()
        };

        for slice in &t.slices {
            let actual_stream = target_form.unwrap_or(slice.stream);
            let entry_set = deletions_by_stream
                .entry(actual_stream)
                .or_default()
                .entry(slice.show_index)
                .or_default();
            for &gid in &slice.glyph_ids {
                entry_set.insert(gid);
            }
        }

        let actual_et_stream = target_form.unwrap_or(t.insert_et_stream);
        let alpha_name=if let Some([fill,stroke])=t.restore_alpha {
            let mut gs=Dictionary::new();
            gs.set("Type","ExtGState");
            gs.set("ca",Object::Real(fill));
            gs.set("CA",Object::Real(stroke));
            let id=doc.add_object(gs);
            let res=if let Some(fid)=target_form {
                form_resources.get_mut(&fid).context("missing form graphics resources")?
            } else {
                page_resources_dirty=true;
                &mut page_resources
            };
            Some(register_resource(doc,res,b"ExtGState","PDFT_G",id)?)
        }else{None};
        let draw_bytes = build_translation_draw_block(
            t,
            alpha_name.as_deref(),
            lay,
            body_chain,
            embedded_body.as_ref(),
            &body_slot_names,
            heading_chain,
            embedded_heading.as_ref(),
            &heading_slot_names,
            trace.crop_box,
            trace.rotation,
        )?;
        insertions_by_stream
            .entry(actual_et_stream)
            .or_default()
            .entry(t.insert_et_range[1])
            .or_default()
            .extend_from_slice(&draw_bytes);

        written_reports.push(RewrittenEntryReport {
            entry: t.entry,
            kind: t.kind.clone(),
            method: t.method.clone(),
            src: t.src.clone(),
            dst: t.dst.clone(),
            deleted_glyphs: t.glyph_ids.len(),
            source_size: lay.source_size,
            placed_size: lay.font_size,
            shrink_ratio: lay.shrink_ratio,
            lineheight: lay.lineheight,
            lines: lay.lines.clone(),
            form_cow: did_cow,
            target_stream: actual_et_stream,
        });
    }

    let mut column_separators=Vec::new();
    let mut tab_draw=HashMap::new();
    let mut tab_stats=None;
    if let Some((font,separators))=crate::spacing::plan(trace,&active_targets,body_chain) {
        let chars=separators.iter().flat_map(|s|s.characters).collect();
        let embedded=font.subset(doc,&chars,true)?;
        let name=register_resource(doc,&mut page_resources,b"Font","PDFT_S",embedded.font_id)?;
        page_resources_dirty=true;
        for sep in &separators {
            let show=&trace.shows[sep.show];
            let g=&show.state;
            let mut ops=format!("/{name} {} Tf",fmt_num(g.size));
            for (&c,&scale) in sep.characters.iter().zip(&sep.scales) {
                if scale>0.0 {
                    ops.push_str(&format!(" {:.8} Tz <{:04X}> Tj",scale*100.*g.scale,embedded.char_to_cid[&c]));
                }
            }
            ops.push_str(&format!(" {} Tz /{} {} Tf",fmt_num(g.scale*100.),g.resource,fmt_num(g.size)));
            tab_draw.insert(sep.show, crate::spacing::Draw{before:sep.before,at_end:sep.at_end,advance:sep.advance,operators:ops});
            deletions_by_stream.entry(show.stream).or_default().entry(sep.show).or_default();
        }
        tab_stats=Some(embedded.stats);
        column_separators=separators;
    }

    // 5. 对受影响内容流应用原子字节补丁
    let mut touched_streams: BTreeSet<ObjectId> = BTreeSet::new();
    touched_streams.extend(do_rewrites.keys().copied());
    touched_streams.extend(deletions_by_stream.keys().copied());
    touched_streams.extend(insertions_by_stream.keys().copied());

    for stream_id in touched_streams {
        let orig_plain = {
            let s = doc.get_object(stream_id)?.as_stream()?;
            s.get_plain_content_with_limit(32 << 20)?
        };
        let mut patches: Vec<BytePatch> = Vec::new();

        if let Some(ops) = do_rewrites.get(&stream_id) {
            for (&op_idx, repl) in ops {
                let range = find_op_range(&orig_plain, op_idx)?;
                patches.push(BytePatch {
                    start: range[0],
                    end: range[1],
                    replacement: repl.clone(),
                });
            }
        }
        if let Some(show_dels) = deletions_by_stream.get(&stream_id) {
            for (&show_idx, del_ids) in show_dels {
                let show = &trace.shows[show_idx];
                let repl = rewrite_show_op(show, del_ids, tab_draw.get(&show_idx))?;
                patches.push(BytePatch {
                    start: show.range[0],
                    end: show.range[1],
                    replacement: repl,
                });
            }
        }
        if let Some(inserts) = insertions_by_stream.get(&stream_id) {
            for (&pos, bytes) in inserts {
                patches.push(BytePatch {
                    start: pos,
                    end: pos,
                    replacement: bytes.clone(),
                });
            }
        }

        let new_plain = apply_byte_patches(&orig_plain, &mut patches)?;
        let stream_mut = doc.get_object_mut(stream_id)?.as_stream_mut()?;
        stream_mut.set_plain_content(new_plain);
        stream_mut.compress()?;
    }

    // 6. 写回更新后的 Resources
    if page_resources_dirty {
        let page_dict = doc.get_dictionary_mut(trace.page_ref)?;
        page_dict.set("Resources", Object::Dictionary(page_resources));
    }
    for (fid, res_dict) in form_resources {
        let form_stream = doc.get_object_mut(fid)?.as_stream_mut()?;
        form_stream
            .dict
            .set("Resources", Object::Dictionary(res_dict));
    }

    // 7. 链接保护与重定位
    let link_report = links::relocate_page_links(doc, trace, targets, &layouts)?;
    let after = trace::page(doc,trace.page)?;
    let verification = self_verify(&after, &active_targets)?;

    let mut fonts_embedded = Vec::new();
    if let Some(eb) = &embedded_body {
        fonts_embedded.extend(eb.all_stats());
    }
    if let Some(eh) = &embedded_heading {
        fonts_embedded.extend(eh.all_stats());
    }

    fonts_embedded.extend(tab_stats);
    let report = RewriteReport {
        column_separators,
        page: trace.page,
        entries_requested: targets.len(),
        entries_written: active_targets.len(),
        fonts_embedded,
        cloned_forms,
        written: written_reports,
        skipped_fit_failure,
        links: link_report,
        verification,
    };

    Ok(report)
}

fn self_verify(after_trace: &Trace, written: &[&LocatedTarget]) -> Result<VerifySummary> {

    let retrace_glyphs: usize = after_trace.shows.iter().map(|s| s.glyphs.len()).sum();
    let full_text: String = after_trace
        .shows
        .iter()
        .flat_map(|s| s.glyphs.iter())
        .filter_map(|g| g.unicode.as_deref())
        .filter(|s| !s.chars().all(char::is_whitespace))
        .collect();

    let mut verified = 0usize;
    let mut missing_translations = Vec::new();
    let mut residual_source_hits = Vec::new();

    for t in written {
        let expected: String = t.dst.chars().filter(|c| !c.is_whitespace()).collect();
        if full_text.contains(&expected) {
            verified += 1;
        } else {
            missing_translations.push(t.entry);
        }

        let src_clean: String = t.src.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
        let dst_clean: String = t.dst.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
        if src_clean.len() >= 4 && !dst_clean.contains(&src_clean) {
            let [x0, y0, x1, y1] = t.glyph_bbox;
            let in_box: String = after_trace
                .shows
                .iter()
                .flat_map(|s| s.glyphs.iter())
                .filter(|g| {
                    let cx = (g.bbox[0] + g.bbox[2]) * 0.5;
                    let cy = (g.bbox[1] + g.bbox[3]) * 0.5;
                    cx >= x0 - 0.5 && cx <= x1 + 0.5 && cy >= y0 - 0.5 && cy <= y1 + 0.5
                })
                .filter_map(|g| g.unicode.as_deref())
                .flat_map(|s| s.chars())
                .filter(|c| c.is_ascii_alphanumeric())
                .collect();
            if in_box.contains(&src_clean) {
                residual_source_hits.push((t.entry, src_clean));
            }
        }
    }

    Ok(VerifySummary {
        reload_ok: true,
        retrace_shows: after_trace.shows.len(),
        retrace_glyphs,
        translations_verified: verified,
        missing_translations,
        residual_source_hits,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixture;

    #[test]
    fn partial_tj_deletion_preserves_exact_following_origin() -> Result<()> {
        let (pdf_bytes, plan_text) = fixture::files()?;
        let doc = crate::load(&pdf_bytes)?;
        let before = trace::page(&doc, 1)?;
        let plan = crate::locate::load_plan(&plan_text, &crate::sha(&pdf_bytes))?;
        let loc = crate::locate::locate_plan(&before, &plan, None)?;
        assert_eq!(loc.targets.len(), 2, "should locate Replace and Shared text");
        assert!(loc.unmatched.is_empty());

        let replace_target = &loc.targets[0];
        let slice = &replace_target.slices[0];
        let show = &before.shows[slice.show_index];
        let del_set: HashSet<usize> = slice.glyph_ids.iter().copied().collect();
        let rewritten = String::from_utf8(rewrite_show_op(show, &del_set, None)?)?;
        assert!(rewritten.contains("Keep  "), "left Keep retained: {rewritten}");
        assert!(rewritten.contains("  Keep    x"), "right Keep retained: {rewritten}");
        assert!(rewritten.contains("-4260"), "exact TJ compensation -4260: {rewritten}");
        assert!(!rewritten.contains("pl"), "Replace removed: {rewritten}");
        Ok(())
    }
}

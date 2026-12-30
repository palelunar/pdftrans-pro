//! Text runs in paint order. The plan contains a half-open, page-local interval
//! for every run (including protected content); nothing is silently marked done.
use crate::{trace::{Trace,Show,Glyph},geometry::{Rect,rect_union},locate::{Plan,PlanMeta,PlanRow}};
use anyhow::{Result,ensure};
use lopdf::Document;

pub const ENGINE:&str="pdftrace-1";
pub fn em(s:&Show)->f64{
    let [_,_,c,d,_,_]=s.state.ctm.concat(s.start_matrix).0;
    (s.state.size*c.hypot(d)).abs()
}
pub fn rotated(s:&Show)->bool{
    let [a,b,c,d,_,_]=crate::geometry::upright_orientation(s.page_rotation)
        .concat(s.state.ctm.concat(s.start_matrix)).0;
    a<=0. || d<=0. || b.abs()>a*0.01 || c.abs()>d*0.1 || s.state.scale<=0.
}
pub fn unsafe_glyph(s:&Show,g:&Glyph)->bool{
    s.protected_paint() || rotated(s) || s.state.size<=0. || g.unicode.as_ref().is_none_or(|u|u.is_empty() ||
        u.chars().any(|c|matches!(c,'\u{0338}'|'\u{fffd}'|'\u{e000}'..='\u{f8ff}')))
}

#[derive(Clone,Copy)]
pub struct Atom<'a>{pub show:&'a Show,pub g:&'a Glyph}
pub fn atoms(tr:&Trace)->Vec<Atom<'_>>{
    tr.shows.iter().flat_map(|s|s.glyphs.iter().map(move|g|Atom{show:s,g})).collect()
}
fn gap(left:Atom<'_>,right:Atom<'_>)->f64 {
    right.g.origin[0]-left.g.origin[0]-left.g.advance[0]
}
fn new_line(a:Atom<'_>,b:Atom<'_>)->bool{
    if a.show.path!=b.show.path || rotated(a.show)!=rotated(b.show) {return true}
    if rotated(a.show){return a.show.op!=b.show.op}
    let size=em(a.show).max(em(b.show)).max(1.);
    let dy=(a.g.origin[1]-b.g.origin[1]).abs();
    dy>size*0.56 || gap(a,b)< -size*0.9
}
pub fn text(slice:&[Atom<'_>])->String{
    let mut out=String::new();
    for (i,&c) in slice.iter().enumerate(){
        let u=c.g.unicode.as_deref().unwrap_or("\u{fffd}");
        if i!=0 {
            let l=slice[i-1];
            if new_line(l,c){out.push('\n')}
            else if !rotated(c.show) && gap(l,c)>em(l.show).min(em(c.show))*0.126 &&
              !u.starts_with(char::is_whitespace) && !out.ends_with(char::is_whitespace) {
                out.push(' ');
            }
        }
        out.push_str(u)
    }
    out.trim().to_owned()
}
pub fn bounds(slice:&[Atom<'_>])->Rect{
    slice.iter().map(|a|a.g.bbox).reduce(rect_union).unwrap_or_default()
}
fn extent(s:&[Atom<'_>])->f64{
    let mut sizes=s.iter().map(|a|em(a.show)).collect::<Vec<_>>();
    sizes.sort_by(f64::total_cmp);
    sizes[sizes.len()/2].max(0.1)
}
#[derive(Debug)]
struct Line {
    a:usize,b:usize,rect:Rect,base:f64,size:f64,role:&'static str,heading:bool, cells:Vec<usize>,
}
fn line(all:&[Atom<'_>],a:usize,b:usize)->Line {
    let chars=&all[a..b];
    let size=extent(chars);
    let s=text(chars);
    let digits=s.chars().filter(char::is_ascii_digit).count();
    let words=s.split(|c:char|!c.is_alphabetic()).filter(|word|word.len()>=3).count();
    let mut cells=chars.windows(2).enumerate().filter_map(|(i,p)|
        (gap(p[0],p[1])>size*0.80).then_some(a+i+1)).collect::<Vec<_>>();
    let table=cells.len()>=2 && chars.windows(2).any(|p|gap(p[0],p[1])>size*1.12);
    if table {
        cells=chars.windows(2).enumerate().filter_map(|(i,p)|(gap(p[0],p[1])>size*0.46).then_some(a+i+1)).collect();
    }
    let role=if rotated(all[a].show) {"rotated"}
        else if chars.iter().any(|c|unsafe_glyph(c.show,c.g)) {"protected"}
        else if !all[a].show.path.is_empty() && size<8. {"figure"}
        else if s.is_empty() {"space"}
        else if table && (digits>=7 || s.matches('–').count()>=3) {"values"}
        else if table {"cells"}
        else if words==0 && chars.iter().any(|c|c.g.width==0. || c.g.advance[1]!=0.) {"formula"}
        else if (words==0 && (s.contains(['=','∈','⊗','∑','×','√']) || chars.iter().any(|c|(em(c.show)-size).abs()>size*0.23)))
           || (words<=1 && s.contains('=') && chars.len()>9) {"formula"}
        else if digits>0 && words==0 && !s.contains(|c:char|c.is_alphabetic()) {"number"}
        else {"body"};
    let caps=s.chars().filter(char::is_ascii_uppercase).count();
    let lower=s.chars().filter(char::is_ascii_lowercase).count();
    let section=s.split_whitespace().next().is_some_and(|x|
        x.starts_with(|c:char|c.is_ascii_digit()) && x.ends_with('.') &&
        x.chars().all(|c|c.is_ascii_digit()|| c=='.'));
    let heading=role=="body" && ((caps>=4 && lower==0) || (section && s.len()<54));
    let mut ys=chars.iter().map(|c|c.g.origin[1]).collect::<Vec<_>>();
    ys.sort_by(f64::total_cmp);
    Line{a,b,rect:bounds(chars),base:ys[ys.len()/2],size,role,heading,cells}
}

fn follows(prev:&Line,next:&Line,all:&[Atom<'_>])->bool {
    if prev.role!=next.role || prev.heading!=next.heading ||
       !matches!(prev.role,"body"|"values"|"formula"|"protected") ||
       all[prev.a].show.path!=all[next.a].show.path {return false}
    let dy=(next.base-prev.base)/prev.size;
    if !(0.65..=1.54).contains(&dy) || (next.size/prev.size - 1.).abs()>0.14 {return false}
    let x=(prev.rect[0]-next.rect[0])/prev.size;
    let centered=(prev.rect[0]+prev.rect[2]-next.rect[0]-next.rect[2]).abs()<prev.size*0.9;
    if x.abs()>2.1 && !centered {return false}
    if prev.heading{return centered && prev.size>=11.}
    let next_text=text(&all[next.a..next.b]);
    if next_text.starts_with('[') && next_text.split_once(']').is_some_and(|(n,_)|n[1..].chars().all(|c|c.is_ascii_digit())){return false}
    if x < -0.7 && !centered && !text(&all[prev.a..prev.b]).starts_with('[') {return false}
    if next_text.starts_with(|c:char|c.is_ascii_digit()) && em(all[next.a].show)<next.size*0.8 && centered{return false}
    true
}

pub fn row(p:u32,block:usize,all:&[Atom<'_>],a:usize,b:usize,role:&str)->PlanRow{
    let src=text(&all[a..b]);
    let mut row=PlanRow{p,b:Some(block),src,kind:"PARA".into(),glyphs:Some([a,b]),..Default::default()};
    if role!="body" {row.role=Some(role.into());}
    if role=="cell" {row.kind="RECT".into();row.rect=Some(bounds(&all[a..b]));}
    row
}

fn is_ref_start(s: &str) -> bool {
    let t = s.trim_start();
    if t.starts_with('[') {
        return true;
    }
    // 匹配 "17. Liu, ..." 这类编号参考文献开头
    if let Some((num, rest)) = t.split_once('.') {
        if !num.is_empty()
            && num.len() <= 4
            && num.chars().all(|c| c.is_ascii_digit())
            && rest.starts_with(char::is_whitespace)
        {
            return true;
        }
    }
    false
}

pub(crate) fn is_references_heading(raw: &str) -> bool {
    let words:Vec<_>=raw.trim().trim_end_matches(':').split_whitespace().collect();
    let title=match words.as_slice(){
        [title]=>title,
        [prefix,title]=>{
            let n=prefix.trim_end_matches('.');
            if n.is_empty() || n.len()>10 || !(n.split('.').all(|part|!part.is_empty() &&
                part.bytes().all(|c|c.is_ascii_digit())) || n.chars().all(|c|"IVXLCDM".contains(c))) {
                return false;
            }
            title
        }
        _=>return false,
    };
    title.eq_ignore_ascii_case("references") || title.eq_ignore_ascii_case("bibliography")
}

// The section heading alone never authorizes a bulk keep suggestion.
pub(crate) fn citation_evidence(raw:&str)->bool{
    let s=raw.trim();
    let Some((num,tail))=s.strip_prefix('[').and_then(|s|s.split_once(']'))
        .or_else(||s.split_once(". ")) else {return false};
    !num.is_empty() && num.len()<=4 && num.bytes().all(|b|b.is_ascii_digit()) &&
        tail.contains([',','.']) && tail.split_whitespace().count()>=3 &&
        tail.split(|c:char|!c.is_ascii_digit()).any(|s|s.len()==4 &&
            s.parse::<u16>().is_ok_and(|y|(1800..=2199).contains(&y)))
}

fn is_standalone_page_number(raw: &str, rect: Rect, prev_base: Option<f64>, base: f64, size: f64) -> bool {
    let t = raw.trim();
    if t.is_empty() || t.len() > 4 || !t.chars().all(|c| c.is_ascii_digit()) {
        return false;
    }
    // 紧跟在参考文献上一行下方的纯数字（如反向引用页码 "38"）属于该条文献续行，而非页码
    if let Some(pb) = prev_base {
        if (base - pb).abs() <= 1.8 * size {
            return false;
        }
    }
    // 页眉/页脚独立页码通常较窄且孤立
    (rect[2] - rect[0]) < size * 4.0
}

fn is_post_references_section(raw: &str, line_size: f64, page_body_size: f64) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() >= 64 || is_references_heading(trimmed) {
        return false;
    }
    let first = trimmed.split_whitespace().next().unwrap_or("");
    let lower = first.trim_end_matches(['.', ':']).to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "appendix" | "appendices" | "supplementary" | "acknowledgment" | "acknowledgments"
            | "acknowledgement" | "acknowledgements" | "glossary" | "acronyms"
    ) {
        return true;
    }
    // 大字号新章节/附录标题（如 "A Dataset Details"、"B Implementation Details"）
    let has_alpha = trimmed.chars().any(char::is_alphabetic);
    has_alpha && line_size > page_body_size * 1.15 && !is_ref_start(trimmed)
}

fn is_caption_prefix(s: &str) -> bool {
    let t = s.trim_start();
    t.starts_with("Fig.")
        || t.starts_with("Figure ")
        || t.starts_with("Table ")
        || t.starts_with("Tab.")
}

/// 判断单行图表标题是否在双栏的左栏或右栏内相对该栏正文明显缩进并居中。
fn is_column_centered_caption(
    rect: Rect,
    size: f64,
    left_col: Option<[f64; 2]>,
    right_col: Option<[f64; 2]>,
) -> bool {
    let margin = size * 0.45;
    let tol = size * 2.5;
    for col in [left_col, right_col].into_iter().flatten() {
        let [cx0, cx1] = col;
        if cx1 - cx0 < size * 10.0 {
            continue;
        }
        if rect[0] > cx0 + margin
            && rect[2] < cx1 - margin
            && ((rect[0] + rect[2]) - (cx0 + cx1)).abs() < tol
        {
            return true;
        }
    }
    false
}

#[allow(dead_code)]
pub fn blocks(tr:&Trace)->Vec<PlanRow>{
    let mut in_references = false;
    blocks_with_state(tr, &mut in_references)
}

pub fn blocks_with_state(tr:&Trace, references:&mut bool)->Vec<PlanRow>{
    let data=atoms(tr);
    let mut lines=vec![];
    // Identify text faces from this page, not fixed font names. A cluster of
    // nonprose faces around an unmapped operator must not swallow nearby prose.
    let prose_faces:std::collections::HashSet<_>=tr.shows.iter().filter(|s|
        s.glyphs.iter().filter(|g|g.unicode.as_ref().is_some_and(|u|u.chars().any(char::is_alphabetic))).count()>=12)
        .map(|s|s.state.font).collect();
    let is_special=|atom:Atom<'_>| !prose_faces.contains(&atom.show.state.font) && !rotated(atom.show) && atom.show.path.is_empty();
    let mut math=vec![false;data.len()];
    let mut at=0;
    while at<data.len(){
        if !is_special(data[at]){at+=1;continue}
        let begin=at;
        while at<data.len() && is_special(data[at]) {at+=1}
        let marked=&data[begin..at];
        if marked.iter().any(|c|unsafe_glyph(c.show,c.g)) ||
           (marked.len()>=12 && text(marked).contains(['=','√']) && marked[0].show.op!=marked.last().unwrap().show.op){
            math[begin..at].fill(true);
        }
    }
    // 先构建全部行并计算本页中位非旋转字号，用于跨页参考文献遇到大字号附录标题时准确退出
    let mut raw_lines: Vec<(Line, String, bool)> = Vec::new();
    let mut start=0;
    for i in 1..=data.len(){
        if i==data.len() || math[i-1]!=math[i] || (!math[i] && new_line(data[i-1],data[i])) {
            let l=line(&data,start,i);
            let raw=text(&data[start..i]);
            raw_lines.push((l, raw, math[start]));
            start=i;
        }
    }
    let mut body_sizes: Vec<f64> = raw_lines
        .iter()
        .filter(|(l, _, is_m)| !*is_m && l.role != "rotated" && l.role != "space")
        .map(|(l, _, _)| l.size)
        .collect();
    body_sizes.sort_by(f64::total_cmp);
    let page_body_size = body_sizes
        .get(body_sizes.len() / 2)
        .copied()
        .unwrap_or(10.0)
        .max(1.0);

    let mut prev_base: Option<f64> = None;
    for (mut l, raw, is_math) in raw_lines {
        if is_math {
            l.role="protected";l.heading=false;
        } else if l.role=="protected" {
            l.heading=false;
        } else if is_references_heading(&raw) {
            *references=true;l.heading=true;
        } else if *references {
            if is_post_references_section(&raw, l.size, page_body_size) {
                *references = false;
                l.heading = true;
            } else if !rotated(data[l.a].show)
                && l.role != "space"
                && !is_standalone_page_number(&raw, l.rect, prev_base, l.base, l.size)
            {
                l.role="reference";l.heading=false;
            }
        }
        prev_base = Some(l.base);
        lines.push(l);
    }
    // Keep the individual operators of a stacked equation together in the
    // batch. Stop at real prose, even on the same baseline.
    let symbolic=|l:&Line|{
        let s=text(&data[l.a..l.b]);
        matches!(l.role,"protected"|"formula") ||
        (s.len()<=75 && (s.starts_with('(') && s.ends_with(')') && s[1..s.len()-1].chars().all(|c|c.is_ascii_digit()) ||
        s.chars().all(|c| !c.is_alphabetic()) || (s.contains(['+','=','(',')']) && !s.contains(' ')) ||
        (s.len()<=6 && s.chars().all(|c|c.is_ascii_uppercase())) ||
        (s.contains('(') && s.contains(';') && s.split_whitespace().count()<=4)))
    };
    // 计算本页双栏正文左右边界（用于识别双栏内单行居中图表标题，避免误伤左对齐模板）
    let page_w = crate::geometry::view_size(tr.crop_box, tr.rotation)[0];
    let mid_x = page_w * 0.5;
    let mut left_col: Option<[f64; 2]> = None;
    let mut right_col: Option<[f64; 2]> = None;
    for l in &lines {
        if l.role != "body" || l.heading {
            continue;
        }
        let w = l.rect[2] - l.rect[0];
        if w < page_body_size * 10.0 || w > page_w * 0.55 {
            continue;
        }
        if l.rect[2] < mid_x + page_body_size * 1.5 {
            left_col = Some(match left_col {
                Some([a, b]) => [a.min(l.rect[0]), b.max(l.rect[2])],
                None => [l.rect[0], l.rect[2]],
            });
        } else if l.rect[0] > mid_x - page_body_size * 1.5 {
            right_col = Some(match right_col {
                Some([a, b]) => [a.min(l.rect[0]), b.max(l.rect[2])],
                None => [l.rect[0], l.rect[2]],
            });
        }
    }

    let mut out=vec![];
    let mut i=0;
    while i<lines.len(){
        let first=&lines[i];
        let mut j=i+1;
        if symbolic(first) && matches!(first.role,"body"|"protected"|"formula"|"number") {
            while j<lines.len() && symbolic(&lines[j]) &&
                 matches!(lines[j].role,"body"|"protected"|"formula"|"number") &&
                 (lines[j].base-lines[j-1].base).abs()<2.7*first.size &&
                 data[first.a].show.path==data[lines[j].a].show.path {j+=1}
            if lines[i..j].iter().any(|l|matches!(l.role,"protected"|"formula")){
                let role=if lines[i..j].iter().any(|l|l.role=="protected") {"protected"}else{"formula"};
                out.push(row(tr.page,out.len(),&data,first.a,lines[j-1].b,role));
                i=j;continue
            }
            j=i+1;
        }
        if first.role=="reference" {
            while j<lines.len() && lines[j].role=="reference" {
                let next_txt = text(&data[lines[j].a..lines[j].b]);
                let dy = lines[j].base - lines[j-1].base;
                let hanging_new = lines[j].rect[0] + first.size * 0.4 < lines[j-1].rect[0]
                    && (lines[j].rect[0] - first.rect[0]).abs() < first.size * 0.8;
                if is_ref_start(&next_txt) || dy < -0.3 * first.size || dy > 1.55 * first.size || hanging_new {
                    break;
                }
                j+=1;
            }
        } else {
            while j<lines.len() && follows(&lines[j-1],&lines[j],&data) { j+=1; }
        }
        if first.role=="cells" {
            let mut a=first.a;
            for &b in first.cells.iter().chain([first.b].iter()){
                out.push(row(tr.page,out.len(),&data,a,b,"cell"));
                a=b;
            }
        } else {
            let range=&data[first.a..lines[j-1].b];
            let rect=bounds(range);
            let mut item=row(tr.page,out.len(),&data,first.a,lines[j-1].b,first.role);
            if first.heading {
                item.style=Some(if first.size>=11. {"title"} else {"heading"}.into());
            }
            let centered=(rect[0]+rect[2]-page_w).abs()<first.size*2.;
            let col_centered_caption = j == i + 1
                && first.role == "body"
                && is_caption_prefix(&item.src)
                && is_column_centered_caption(rect, first.size, left_col, right_col);
            if centered || col_centered_caption || (first.heading && !item.src.starts_with(|c:char|c.is_ascii_digit())) {
                item.align=Some("center".into());
            }
            out.push(item);
        }
        i=j;
    }
    out
}

pub fn plan(doc:&Document,hash:&str)->Result<Plan>{
    let mut rows=vec![];
    let mut in_references=false;
    let total_pages = doc.get_pages().len();
    let mut text_pages = 0usize;
    for p in doc.get_pages().keys() {
        let tr=crate::trace::page(doc,*p).map_err(|e|anyhow::anyhow!("page {p}: {e:#}"))?;
        let page_rows = blocks_with_state(&tr,&mut in_references);
        if !page_rows.is_empty() {
            text_pages += 1;
        }
        for row in page_rows{rows.push((rows.len()+1,row));}
    }
    ensure!(
        !rows.is_empty() && text_pages > 0,
        "scanned or image-only PDF: no traceable text layer found across {total_pages} page(s); please run OCR first"
    );
    Ok(Plan{meta:PlanMeta{meta:1,source_sha256:hash.into(),engine:Some(ENGINE.into())},rows})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn references_heading_entry_and_appendix_exit_rules() {
        assert!(is_references_heading("References"));
        assert!(is_references_heading("6. References"));
        assert!(is_references_heading("BIBLIOGRAPHY"));
        assert!(is_references_heading("IV. References:"));
        assert!(!is_references_heading("For further references"));
        assert!(!is_references_heading("See bibliography"));
        assert!(!is_references_heading("See references, section 2"));

        assert!(is_ref_start("[1] Author, Title."));
        assert!(is_ref_start("17. Liu, K., et al."));
        assert!(!is_ref_start("3438, 2025."));
        assert!(!is_ref_start("2018."));

        assert!(is_post_references_section("Appendix A", 10.0, 10.0));
        assert!(is_post_references_section("A Dataset Details", 12.0, 9.5));
        assert!(!is_post_references_section("17. Author Name", 12.0, 9.5));
        assert!(!is_post_references_section("Normal ref line", 9.5, 9.5));

        // 紧邻上一行的 "38" 不应被当作独立页码，远离上一行的 "49" 才算页码
        assert!(!is_standalone_page_number("38", [86.0, 410.0, 96.0, 419.0], Some(400.0), 412.0, 10.0));
        assert!(is_standalone_page_number("49", [290.0, 760.0, 302.0, 770.0], Some(710.0), 765.0, 10.0));
        assert!(!is_standalone_page_number("3438, 2025.", [86.0, 410.0, 140.0, 419.0], None, 412.0, 10.0));

        // 双栏单行居中图表标题判定（左栏/右栏居中命中，贴左边界左对齐不误伤）
        let lcol = Some([54.0, 297.0]);
        let rcol = Some([315.0, 558.0]);
        assert!(is_column_centered_caption([94.6, 200.0, 256.3, 210.0], 10.0, lcol, rcol));
        assert!(is_column_centered_caption([60.8, 200.0, 290.1, 210.0], 10.0, lcol, rcol));
        assert!(is_column_centered_caption([332.8, 200.0, 540.2, 210.0], 10.0, lcol, rcol));
        assert!(!is_column_centered_caption([315.2, 200.0, 557.8, 210.0], 10.0, lcol, rcol));
        assert!(!is_column_centered_caption([54.1, 200.0, 210.0, 210.0], 10.0, lcol, rcol));
    }
}

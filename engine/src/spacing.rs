//! Rebuild a genuine column separator after a removed label. A single numeric
//! TJ preserves nominal advance but loses the individual rounding of fractional
//! font widths. Two actual spacing characters can preserve all three totals.
use crate::{embed::{FontChain, FontSource}, locate::LocatedTarget, trace::Trace};
use serde::Serialize;
use std::collections::HashSet;

#[derive(Clone, Debug, Serialize)]
pub struct Separator {
    pub entry: usize,
    pub show: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub before: Option<usize>,
    #[serde(default)]
    pub at_end: bool,
    pub characters: [char;2],
    pub scales: [f64;2],
    pub advance: f64,
    pub gap: f64,
    pub fractional_sum: f64,
    pub rounded_up: usize,
}

pub struct Draw {
    pub before: Option<usize>,
    pub at_end: bool,
    pub advance: f64,
    pub operators: String,
}

// These are typographical spaces, not substitute codes for removed letters.
// Use their real font metrics, unchanged. Never draw in the text or a tight gap.
fn spacing_width(font: &FontSource, ch: char) -> Option<f64> {
    let face=font.face().ok()?;
    let id=face.glyph_index(ch)?;
    if face.glyph_bounding_box(id).is_some_and(|r|r.width()!=0 && r.height()!=0) {return None}
    let width=face.glyph_hor_advance(id)? as f64 * 1000.0 / font.units_per_em;
    (width>0.).then_some(width)
}

fn scales(sum:f64, count:usize, low:f64, high:f64) -> Option<[f64;2]> {
    let (a,b)=(low.fract(),high.fract());
    if a<=0. || a>=0.5 || b<0.5 {return None}
    let n=count as f64;
    let x=(sum-n*b)/a;
    (x>=0. && x<=120. && n<=120.).then_some([x,n])
}

// 1) 表格栏间大空隙（RECT 前缀后接同字体大 TJ 间隔）；
// 2) 整行/整条 show 删空后无 Td/Tm 重置、直接续接同行未删字形（如行内公式）。
// 仅使用真实零墨迹排版空白符，绝不插入到词内或紧凑空隙中。
pub fn plan<'a>(tr:&Trace, targets:&[&LocatedTarget], chain:&'a FontChain)
    -> Option<(&'a FontSource,Vec<Separator>)>
{
    let selected:HashSet<_>=targets.iter().flat_map(|t|t.glyph_ids.iter().copied()).collect();
    let mut records=vec![];
    let mut claimed_shows:HashSet<usize>=HashSet::new();
    for &t in targets {
        if !t.owner_path.is_empty() {continue}
        // 情况 1：原有单行 RECT 栏间大空隙
        if t.one_line && t.kind=="RECT" && t.slices.len()==1 {
            let part=&t.slices[0];
            let idx=part.show_index;
            let s=&tr.shows[idx];
            let n=part.glyph_ids.len();
            if n>0 && s.glyphs.iter().take(n).map(|g|g.id).eq(part.glyph_ids.iter().copied()) {
                let widths=&s.glyphs[..n];
                let sum:f64=widths.iter().map(|g|g.width.fract()).sum();
                if sum>=1e-6 && !widths.iter().any(|g|g.width<0.) {
                    let count=widths.iter().filter(|g|g.width.fract()>=0.5).count();
                    let (dest,k)=if n==s.glyphs.len() { (idx+1,0) } else { (idx,n) };
                    if let Some(next)=tr.shows.get(dest) && let Some(g)=next.glyphs.get(k) {
                        let state=&next.state;
                        let ok = !selected.contains(&g.id) && s.stream==next.stream && s.slot==next.slot &&
                            next.name=="TJ" && s.et_range==next.et_range && s.path==next.path &&
                            (dest==idx || s.end_matrix==next.start_matrix) &&
                            state.ctm==s.state.ctm && state.scale==s.state.scale && state.size==s.state.size &&
                            state.size>0. && state.scale>0. && state.char_space==0. &&
                            state.resource.bytes().all(|c| c.is_ascii_alphanumeric() || b"_-.".contains(&c));
                        if ok {
                            let start=if k==0 {0} else {next.glyphs[k-1].item+1};
                            let gap:f64=next.adjustments.iter().filter(|(i,_)|*i>=start && *i<g.item).map(|(_,v)|-v).sum();
                            if gap >= 1500. && g.origin[0] > t.rect[2] && g.advance[0]>0. && g.advance[1].abs()<=0.01 && claimed_shows.insert(dest) {
                                records.push((t.entry,dest,Some(g.id),false,gap,sum,count));
                                continue;
                            }
                        }
                    }
                }
            }
        }

        // 情况 2：被整条删空的 show 后紧跟同一 BT..ET 内无 Td/Tm 重置的未删字形（例如正文末紧接行内公式）
        for part in &t.slices {
            if !part.full_show {continue}
            let idx=part.show_index;
            let s=&tr.shows[idx];
            if s.glyphs.is_empty() || s.state.size<=0. || s.state.scale<=0. || s.state.char_space!=0. ||
                !s.state.resource.bytes().all(|c| c.is_ascii_alphanumeric() || b"_-.".contains(&c)) {
                continue;
            }
            let Some(next)=tr.shows.get(idx+1) else {continue};
            let Some(g)=next.glyphs.first() else {continue};
            if selected.contains(&g.id) || s.stream!=next.stream || s.slot!=next.slot ||
                s.et_range!=next.et_range || s.path!=next.path || s.end_matrix!=next.start_matrix ||
                next.state.ctm!=s.state.ctm || g.advance[0]<=0. || g.advance[1].abs()>0.01 {
                continue;
            }
            let widths=&s.glyphs;
            if widths.iter().any(|w|w.width<0.) {continue}
            let sum:f64=widths.iter().map(|w|w.width.fract()).sum();
            if sum<1e-6 {continue}
            let count=widths.iter().filter(|w|w.width.fract()>=0.5).count();
            let budget:f64=widths.iter().map(|w|w.width).sum::<f64>()
                - s.adjustments.iter().map(|(_,v)|*v).sum::<f64>();
            if budget >= 1500. && claimed_shows.insert(idx) {
                records.push((t.entry,idx,None,true,budget,sum,count));
            }
        }
    }
    if records.is_empty() {return None}
    let mut best=None;
    let mut used=0;
    for font in &chain.fonts {
        let low='\u{2004}';
        let Some(a)=spacing_width(font,low) else {continue};
        let mut ok=vec![];
        for &(entry,show,before,at_end,gap,sum,count) in &records {
            for high in ['\u{200a}','\u{2006}'] {
                let Some(b)=spacing_width(font,high) else {continue};
                let Some(scale)=scales(sum,count,a,b) else {continue};
                let advance=scale[0]*a+scale[1]*b;
                if advance>gap || advance<=0. {continue}
                ok.push(Separator{entry,show,before,at_end,characters:[low,high],scales:scale,advance,gap,
                                  fractional_sum:sum,rounded_up:count});
                break;
            }
        }
        if ok.len()>used {
            used=ok.len();
            best=Some((font,ok));
        }
        if used==records.len(){break}
    }
    best
}

#[test]
fn advance_preserved_for_three_width_rules(){
    let widths:[f64;5]=[511.2,407.5,398.1,691.9,401.4];
    let spaces:[f64;2]=[333.49609375,55.6640625];
    let s=scales(widths.iter().map(|w|w.fract()).sum(),2,spaces[0],spaces[1]).unwrap();
    let distance=|f:fn(f64)->f64| widths.iter().copied().map(f).sum::<f64>()-
        (s[0]*f(spaces[0])+s[1]*f(spaces[1]));
    let exact=distance(|v|v);
    assert!((exact-distance(f64::round)).abs()<1e-8);
    assert!((exact-distance(f64::trunc)).abs()<1e-8);
    assert!(scales(0.5,1,spaces[0],spaces[1]).is_none());
}

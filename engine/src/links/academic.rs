//! Map academic links by source glyph identity and repeated occurrences.
//! All spans are half-open. Positions in the source use glyph ids, positions
//! in the translation use indices into LayoutResult::chars, never UTF-8 bytes.
use super::{ParsedLink, span_to_line_rects};
use crate::{
    geometry::{Rect, pdf_rect_to_view_rot},
    layout::{LayoutResult, PlacedChar},
    locate::LocatedTarget,
    trace::{Glyph, Trace},
};

#[derive(Default)]
struct Index {
    key: Vec<char>,
    pos: Vec<usize>,
}

fn normalized(c:char)->Option<char>{
    // Keep letters, years and a/b suffixes. Punctuation, whitespace and line
    // breaking hyphens are not reliable delimiters across PDF extraction.
    let c=match c.to_lowercase().next()? {
        'á'|'ä'|'à'|'â'|'ã'|'å'=>'a',
        'é'|'è'|'ê'|'ë'=>'e', 'í'|'ì'|'ï'|'î'=>'i',
        'ó'|'ö'|'ò'|'ô'|'õ'|'ø'=>'o', 'ü'|'û'|'ú'|'ù'=>'u',
        'ç'|'č'=>'c','ñ'=>'n','š'=>'s','ž'=>'z','ğ'=>'g','ı'=>'i',
        c=>c,
    };
    c.is_alphanumeric().then_some(c)
}

impl Index {
    fn push(&mut self, ch:char, pos:usize) {
        if let Some(k)=normalized(ch) {self.key.push(k);self.pos.push(pos)}
    }
    fn hits(&self, needle:&[char])->Vec<usize>{
        if needle.is_empty() || needle.len()>self.key.len(){return vec![]}
        self.key.windows(needle.len()).enumerate()
            .filter_map(|(i,s)|(s==needle).then_some(i)).collect()
    }

}

pub(super) struct Paragraph {
    src: Index,
    dst: Index,
}

fn contains(g:&Glyph,r:Rect)->bool{
    let [x,y,u,v]=g.bbox;
    let (x,y)=((x+u)*0.5,(y+v)*0.5);
    r[0]-0.5<=x && x<=r[2]+0.5 && r[1]-0.5<=y && y<=r[3]+0.5
}

fn has_year(key:&[char])->bool {
    key.windows(4).any(|s|matches!(s,[ '1','8'|'9',_,_] | ['2','0'|'1',_,_])
        && s[2].is_ascii_digit() && s[3].is_ascii_digit())
}

fn numeric(c:char)->bool{c.is_ascii_digit()}

pub(super) type Group = (Vec<usize>,Vec<Rect>);
impl Paragraph {
    pub fn new(target:&LocatedTarget, glyphs:&[&Glyph],layout:&LayoutResult)->Self{
        let mut src=Index::default();
        for &id in &target.glyph_ids {
            if let Some(text)=&glyphs[id].unicode {
                for c in text.chars(){src.push(c,id)}
            }
        }
        let mut dst=Index::default();
        for (i,c) in layout.chars.iter().enumerate(){ dst.push(c.ch,i); }
        Self{src,dst}
    }

    fn linked(&self, rect:Rect, glyphs:&[&Glyph])->Option<(usize,usize)>{
        let mut covered=self.src.pos.iter().enumerate().filter_map(|(i,&id)|contains(glyphs[id],rect).then_some(i));
        let a=covered.next()?;
        let b=covered.next_back().unwrap_or(a)+1;
        if self.src.pos[a..b].iter().all(|&id|contains(glyphs[id],rect)) {Some((a,b))} else {None}
    }

    // Only use appearance order when the full token has the same multiplicity
    // in source and target. A duplicate lost in translation is not a merge.
    fn aligned(&self,a:usize,b:usize)->Option<usize>{
        let needle=&self.src.key[a..b];
        let src=self.src.hits(needle);
        let dst=self.dst.hits(needle);
        if src.len()!=dst.len(){return None}
        let rank=src.iter().position(|&i|i==a)?;
        dst.get(rank).copied()
    }

    fn span(&self, at:usize, len:usize)->Option<(usize,usize)> {
        let start=*self.dst.pos.get(at)?;
        let end=*self.dst.pos.get(at+len.checked_sub(1)?)?+1;
        Some((start,end))
    }

    fn year_hit(&self,a:usize,b:usize,chars:&[PlacedChar],label:&str)->Option<(usize,usize)>{
        let key=&self.src.key[a..b];
        let suffix=key.len()==1 && key[0].is_ascii_alphabetic();
        let year_only=key.len()<=5 && has_year(key) && key[0].is_ascii_digit();
        if !suffix && !has_year(key) {return None}
        // An author and a year may straddle a paragraph or page boundary.
        // Keep an exact *leading* year fragment with its closing delimiter.
        // Do not mistake a later 2024a for the leading [2024].
        if year_only && a==0 && label.ends_with([']',')','】','）']) &&
            chars.iter().map(|p|p.ch).take(label.chars().count()).eq(label.chars()) &&
            self.dst.key.starts_with(key) {
            return self.span(0,key.len());
        }
        if suffix || year_only {
            // "2020b,a": the single letter has no meaning without the preceding
            // year. For isolated years use the preceding author if available.
            for n in (1..=a.min(48)).rev(){
                let prefix=&self.src.key[a-n..a];
                if suffix && !has_year(prefix) {continue}
                if year_only && prefix.iter().filter(|c|c.is_alphabetic()).count()<3 {continue}
                if let Some(at)=self.aligned(a-n,b) {
                    let (first,last)=self.span(at+n,b-a)?;
                    if suffix {
                        let prev=self.dst.pos[at+n-1];
                        if !chars[prev+1..first].iter().any(|c|matches!(c.ch,','|'，'|'、'|';'|'；')){continue}
                    }
                    if !adjacent_ascii(chars,last){return Some((first,last))}
                }
            }
            if suffix {return None}
            // A lone year is only safe in explicit citation punctuation, and
            // only if the same year appears once in both texts.
            if self.src.hits(key).len()!=1{return None}
        }
        let (first,last)=self.span(self.aligned(a,b)?,b-a)?;
        if adjacent_ascii(chars,last) {return None}
        if year_only {
            let left=chars[..first].iter().rev().find(|c|!c.ch.is_whitespace())?.ch;
            let right=chars[last..].iter().find(|c|!c.ch.is_whitespace())?.ch;
            if !"[（(【".contains(left) || !"]）)】".contains(right){return None}
        } else if first>0 && chars[first-1].ch.is_ascii_alphanumeric(){
            return None;
        }
        Some((first,last))
    }

    // None: ordinary numeric citation or another style, use the normal path.
    // Some(empty): recognized but ambiguous. Never assign a random "et al.".
    pub fn citations(&self,indices:&[usize],parsed:&[ParsedLink],glyphs:&[&Glyph],
                     layout:&LayoutResult)->Option<Vec<Group>>{
        let special=indices.iter().any(|&i|{
            let key=parsed[i].label.chars().filter_map(normalized).collect::<Vec<_>>();
            has_year(&key) || (key.len()==1 && key[0].is_ascii_alphabetic())
        });
        if !special {return None}
        let mut parts=vec![];
        for &idx in indices {
            let Some((a,b))=self.linked(parsed[idx].view_rect,glyphs) else {return Some(vec![])};
            parts.push((a,b,idx));
        }
        parts.sort_unstable();
        let mut instances:Vec<(usize,usize,Vec<usize>)>=vec![];
        for (a,b,idx) in parts {
            if let Some((start,end,ids))=instances.last_mut()
                && a==*end && !has_year(&self.src.key[*start..*end])
                && neighbors(parsed[*ids.last()?].view_rect,parsed[idx].view_rect) {
                *end=b;ids.push(idx);
            }else{
                instances.push((a,b,vec![idx]));
            }
        }
        let mut groups=Vec::new();
        let mut previous=0;
        for (a,b,ids) in instances {
            let Some((x,y))=self.year_hit(a,b,&layout.chars,&parsed[ids[0]].label) else {return Some(vec![])};
            if x<previous {return Some(vec![])}
            previous=y;
            let areas=span_to_line_rects(&layout.chars,x,y);
            if areas.is_empty(){return Some(vec![])}
            groups.push((ids,areas));
        }
        Some(groups)
    }

    pub fn glossary(&self,abbr:&str,indices:&[usize],parsed:&[ParsedLink],glyphs:&[&Glyph],
                    layout:&LayoutResult)->Option<Vec<Group>>{
        let key:Vec<char>=abbr.chars().filter_map(normalized).collect();
        if key.len()<2{return None}
        let hits=self.src.hits(&key);
        let mut groups=Vec::new();
        let mut seen=Vec::new();
        for &i in indices{
            let (a,b)=self.linked(parsed[i].view_rect,glyphs)?;
            let subset=hits.iter().copied().filter(|x|*x>=a && x+key.len()<=b).collect::<Vec<_>>();
            let [start]=subset.as_slice() else {return None};
            let at=self.aligned(*start,*start+key.len())?;
            let (x,y)=self.span(at,key.len())?;
            if seen.contains(&x) || (x>0 && layout.chars[x-1].ch.is_ascii_alphanumeric()) ||
                (adjacent_ascii(&layout.chars,y) && layout.chars[y].ch!='s') {return None}
            seen.push(x);
            groups.push((vec![i],span_to_line_rects(&layout.chars,x,y)));
        }
        Some(groups)
    }
}

fn adjacent_ascii(chars:&[PlacedChar],at:usize)->bool{
    chars.get(at).is_some_and(|p|p.ch.is_ascii_alphanumeric())
}

pub(super) fn neighbors(first:Rect,next:Rect)->bool{
    let h=(first[3]-first[1]).max(next[3]-next[1]).max(1.);
    let dy=next[1]-first[1];
    if dy.abs()<0.55*h {
        (next[0]-first[2]).abs()<=2.25*h
    } else {
        dy>0. && dy<2.0*h && next[0]<first[2]
    }
}

fn title_part(s:&str)->&str {
    let mut seq=0;
    let mut pos=0;
    for (i,c) in s.char_indices(){
        if c=='.' || c=='·' || c=='…' {
            if seq==0{pos=i}
            seq+=1;
            if seq>=3 {return s[..pos].trim_end()}
        }else if !c.is_whitespace(){seq=0}
    }
    s.trim_end()
}
fn letters(s:&str)->String{s.chars().filter(|c|c.is_alphabetic()).filter_map(normalized).collect()}
fn section_number(s:&str)->&str{
    let s=s.trim_start();
    s[..s.find(|c:char|!c.is_ascii_digit() && c!='.').unwrap_or(s.len())].trim_end_matches('.')
}

pub(super) fn toc(link:&ParsedLink,t:&LocatedTarget,layout:&LayoutResult)->Option<Rect>{
    let name=link.named_dest.as_deref()?;
    let (kind,sec)=name.split_once('.')?;
    if !matches!(kind,"section"|"section*"|"subsection"|"subsubsection"|"chapter"|"appendix") {return None}
    let source=t.src.lines().collect::<Vec<_>>();
    if source.len()!=layout.lines.len() || source.len()!=t.dst.lines().count(){return None}
    let label=letters(&link.label);
    if label.len()<2{return None}
    // Each annotation has to identify exactly one source heading. Do not
    // stretch a generic prose reference across the whole translated line.
    let matched=source.iter().enumerate().filter(|(_,line)|letters(title_part(line))==label
            && (section_number(line).is_empty() || section_number(line)==sec))
        .map(|(n,_)|n).collect::<Vec<_>>();
    let [n]=matched.as_slice() else{return None};
    let src=source[*n];
    let target=&layout.lines[*n].text;
    let src_num=section_number(src);
    if !src_num.is_empty() && section_number(target)!=src_num{return None}
    if !src_num.is_empty() && kind!="section*" && src_num!=sec{return None}
    if !section_number(&link.label).is_empty() && kind!="section*" && section_number(&link.label)!=sec{return None}
    let mut title=title_part(target);
    if src_num.is_empty() && title.len()==target.len() &&
       let Some((_,page))=src.rsplit_once(' ') && !page.is_empty() && page.chars().all(numeric)
       && let Some(rest)=title.strip_suffix(page){title=rest.trim_end()}
    if !title.chars().any(char::is_alphabetic){return None}
    let start:usize=layout.lines[..*n].iter().map(|l|l.text.chars().count()).sum();
    let end=start+title.chars().count();
    let mut rect=*span_to_line_rects(&layout.chars,start,end).first()?;
    if src_num.is_empty() && !section_number(&link.label).is_empty(){
        rect[0]=rect[0].min(link.view_rect[0]);
    }
    Some(rect)
}

fn trim_footnote_punct(label:&str)->&str{
    label.trim().trim_matches(|c:char|c.is_whitespace() || ".,;:()[]{}，。；：、（）【】".contains(c))
}

fn is_ref_keyword_before(text:&[char], prev_idx:usize)->bool{
    let mut end=prev_idx+1;
    if text[prev_idx]=='.' && prev_idx>0 {end=prev_idx;}
    let mut start=end;
    while start>0 && text[start-1].is_ascii_alphabetic(){start-=1;}
    if start==end {return false}
    let word:String=text[start..end].iter().map(|c|c.to_ascii_lowercase()).collect();
    matches!(word.as_str(),
        "table"|"tab"|"tables"|"tabs"|
        "figure"|"fig"|"figures"|"figs"|
        "section"|"sec"|"sections"|"secs"|"subsection"|"subsubsection"|
        "chapter"|"ch"|"chapters"|
        "appendix"|"app"|"appendices"|
        "equation"|"eq"|"equations"|"eqs"|
        "step"|"part"|"level"|"stage"|"phase"|"version"|"v"|"no"|"num"|"top"
    )
}

pub(crate) fn footnote_digits(label:&str,text:&[char])->Option<[usize;2]>{
    let code:Vec<_>=trim_footnote_punct(label).chars().collect();
    if code.is_empty() || code.len()>3 || !code.iter().all(|c|numeric(*c)) || code.len()>text.len(){return None}
    let mut tight=vec![];
    for (start,candidate) in text.windows(code.len()).enumerate(){
        if candidate!=code {continue}
        let end=start+code.len();
        let left=start.checked_sub(1).and_then(|i|text.get(i)).copied();
        let right=text.get(end).copied();
        if left.is_none_or(|c|c.is_ascii_alphanumeric() || c.is_whitespace() || "[【(（".contains(c))
            || right.is_some_and(|c|c.is_ascii_alphanumeric() || "%％]】".contains(c)){continue}
        if left==Some('.') && start>=2 && text[start-2].is_ascii_digit(){continue}
        tight.push([start,end]);
    }
    if !tight.is_empty(){
        return if let [hit]=tight.as_slice(){Some(*hit)}else{None};
    }
    // 译文在词尾与脚注编号之间保留空格（如“神经语言模型 1，”“超越 GPT-4 2。”），
    // 仅在紧贴句末/子句标点或段尾且左侧非编号/数学前缀时唯一定位。
    let mut spaced=vec![];
    for (start,candidate) in text.windows(code.len()).enumerate(){
        if candidate!=code {continue}
        let end=start+code.len();
        let left=start.checked_sub(1).and_then(|i|text.get(i)).copied();
        if !left.is_some_and(char::is_whitespace){continue}
        let right=text.get(end).copied();
        if right.is_some_and(|c|!"，。；：、,.;:）)”’」』!?！？".contains(c)){continue}
        let Some(prev_idx)=text[..start].iter().rposition(|c|!c.is_whitespace()) else {continue};
        if "图表式第章节卷册篇项条步页行号#=<>+-×÷/([【（,:;，：；、".contains(text[prev_idx]){continue}
        if is_ref_keyword_before(text,prev_idx){continue}
        spaced.push([start,end]);
    }
    if let [hit]=spaced.as_slice(){Some(*hit)}else{None}
}

pub(crate) fn footnote_ranges(tr:&Trace,ids:&[usize],size:f64,dst:&str)->Vec<[usize;2]>{
    if !tr.links.iter().any(|l|l.destination.contains("Hfootnote.")){return vec![]}
    let id_set:std::collections::HashSet<usize>=ids.iter().copied().collect();
    let mut body_ys=Vec::new();
    for s in &tr.shows{
        if crate::extract::em(s)>=size*0.86 {
            for g in &s.glyphs{
                if id_set.contains(&g.id){body_ys.push(g.origin[1]);}
            }
        }
    }
    let chars=dst.chars().collect::<Vec<_>>();
    let mut out=Vec::new();
    for link in tr.links.iter().filter(|l|l.destination.contains("Hfootnote.")){
        let rect=pdf_rect_to_view_rot(tr.crop_box,tr.rotation,link.rect);
        let mut digits=String::new();
        let mut valid=true;
        for s in &tr.shows{
            let font_size=crate::extract::em(s);
            for g in &s.glyphs {
                if !id_set.contains(&g.id){continue}
                if !contains(g,rect){continue}
                let text=g.unicode.as_deref().unwrap_or("");
                let is_raised=font_size<size*0.86 && body_ys.iter().any(|&y|{
                    y-g.origin[1]>size*0.12 && y-g.origin[1]<size*0.9
                });
                if is_raised && !text.is_empty() && text.chars().all(numeric){
                    digits.push_str(text);
                } else if text.chars().all(|c|c.is_whitespace() || ".,;:()[]{}，。；：、（）【】".contains(c)){
                    // 源 PDF 的 Hfootnote 链接框常紧贴句末句点/逗号（如 "2."），忽略相邻标点
                } else {
                    valid=false;
                }
            }
        }
        if valid && !digits.is_empty() && let Some(span)=footnote_digits(&digits,&chars){out.push(span)}
    }
    out
}

pub(super) fn footnote(label:&str,layout:&LayoutResult)->Option<Rect>{
    let clean=trim_footnote_punct(label);
    if clean.is_empty() || !clean.chars().all(numeric){return None}
    let mut start=0;
    let mut matches=vec![];
    for line in &layout.lines {
        let c:Vec<_>=line.text.chars().collect();
        for &[a,b] in &line.sup_ranges {
            if c.get(a..b)?.iter().collect::<String>()==clean{
                let rects=span_to_line_rects(&layout.chars,start+a,start+b);
                if let [r]=rects.as_slice(){
                    matches.push((start+a,start+b,*r));
                }
            }
        }
        start+=c.len();
    }
    if let [(_,_,r)]=matches.as_slice(){return Some(*r)}
    if matches.len()>1 {
        let all_chars:Vec<char>=layout.chars.iter().map(|p|p.ch).collect();
        if let Some([fa,fb])=footnote_digits(clean,&all_chars){
            let exact:Vec<_>=matches.iter().filter(|&&(a,b,_)|a==fa && b==fb).collect();
            if let [(_,_,r)]=exact.as_slice(){return Some(*r)}
        }
    }
    None
}

#[cfg(test)]
mod tests{
    use super::*;

    fn paragraph(src:&str,dst:&str)->(Paragraph,Vec<PlacedChar>){
        let mut p=Paragraph{src:Index::default(),dst:Index::default()};
        for (i,c) in src.chars().enumerate(){p.src.push(c,i)}
        let mut placed=vec![];
        for (i,ch) in dst.chars().enumerate(){
            p.dst.push(ch,i);
            placed.push(PlacedChar{ch,bbox:[i as f64,0.,(i+1)as f64,10.]});
        }
        (p,placed)
    }

    #[test]
    fn two_occurrences_are_not_one_link(){
        let src="Lee et al. [2022] and [Lee et al., 2022]";
        let (p,c)=paragraph(src,"Lee et al. [2022] 和 [Lee et al., 2022]");
        let len="leeetal2022".len();
        let a=p.year_hit(0,len,&c,"Lee").unwrap();
        let b=p.year_hit(len+3,2*len+3,&c,"Lee").unwrap();
        assert!(a.1<b.0);
        let (p,c)=paragraph(src,"只留 Lee et al. [2022]");
        assert!(p.year_hit(0,len,&c,"Lee").is_none());
    }

    #[test]
    fn wrapped_surname_and_year_suffix(){
        let (p,c)=paragraph("Alta-\nmir et al. [2021b,a]","据 Altamir et al. [2021b,a] 可知");
        let n=p.src.key.len();
        let (x,y)=p.year_hit(0,n-1,&c,"Alta-").unwrap();
        assert_eq!(c[x..y].iter().map(|q|q.ch).collect::<String>(),"Altamir et al. [2021b");
        let (x,y)=p.year_hit(n-1,n,&c,"a").unwrap();
        assert_eq!(c[x..y].iter().map(|q|q.ch).collect::<String>(),"a");
        let (p,c)=paragraph("2021] Authors","2021] 作者");
        assert_eq!(p.year_hit(0,4,&c,"2021]"),Some((0,4)));
        let (p,c)=paragraph("[2023]","结果为 2023 或 2023a");
        assert!(p.year_hit(0,4,&c,"2023]").is_none());
        let (p,c)=paragraph("a","a 与 b");
        assert!(p.year_hit(0,1,&c,"a").is_none());
    }

    #[test]
    fn footnotes_are_unique_and_not_metrics_or_citations(){
        let find=|l:&str,s:&str|footnote_digits(l,&s.chars().collect::<Vec<_>>());
        assert_eq!(find("2","有说明2；见 [2]。"),Some([3,4]));
        assert_eq!(find("2","模型2。正文2。"),None);
        assert_eq!(find("2","GPT2，1.2，2%，[2]"),None);
        // 译文带空格及源标签带句点的脚注
        assert_eq!(find("1","基于 Transformer 的神经语言模型 1，例如 PaLM [31]。"),Some([23,24]));
        assert_eq!(find("2.","表现可超越 GPT-4 2。"),Some([12,13]));
        assert_eq!(find("3.","提升模型对齐度并避免非预期行为 3。本小节回顾"),Some([16,17]));
        // 负样本：绝不误匹配章节/图表/列表/英文编号
        assert_eq!(find("2","详见第 2 节。"),None);
        assert_eq!(find("2","结果见表 2。"),None);
        assert_eq!(find("2","详见 Table 2."),None);
        assert_eq!(find("2","包括 1, 2。"),None);
        assert_eq!(find("2","共有 2 个模型。"),None);
        assert_eq!(find("2","模型 2。正文 2。"),None);
    }

    #[test]
    fn separated_annotations_do_not_merge_across_columns(){
        assert!(neighbors([12.,0.,80.,10.],[84.,0.,114.,10.]));
        assert!(!neighbors([12.,0.,80.,10.],[207.,0.,253.,10.]));
        assert!(!neighbors([12.,0.,80.,10.],[10.,70.,94.,80.]));
        assert_eq!(title_part("3.2 原理 . . . . . . 18"),"3.2 原理");
    }
}

//! Keep page-number positions and leader spacing independent of translated
//! heading length. Use only explicit table-of-contents rows, never justified prose.
use super::*;
use crate::trace::Trace;
use std::collections::BTreeMap;

fn page_number(line:&str)->Option<&str>{
    let (title,last)=line.trim_end().rsplit_once(char::is_whitespace)?;
    (!title.is_empty() && !last.is_empty() && last.len()<=5 &&
     last.bytes().all(|b|b.is_ascii_digit())).then_some(last)
}

fn dots_start(line:&str,end:usize)->usize{
    let chars= line.chars().take(end).collect::<Vec<_>>();
    let mut start=end;
    let mut dots=0;
    while start>0 {
        let c=chars[start-1];
        if matches!(c,'.'|'·'|'…'){dots+=1}
        else if !c.is_whitespace(){break}
        start-=1;
    }
    if dots>=3 {start} else {end}
}

// X stops address actual characters and are shared with the drawing code. The
// literal text, including every period and page number, stays searchable.
fn arrange(chars:&mut [PlacedChar],start:usize,end:usize,right:f64,em:f64)
    -> Option<BTreeMap<usize,f64>> {
    if start==0 || end>=chars.len(){return None}
    let mut stops=BTreeMap::new();
    let page_width=chars.last()?.bbox[2]-chars[end].bbox[0];
    let page_x=right-page_width;
    let title_end=chars[start-1].bbox[2];
    let leaders=chars[start..end].iter().filter(|p|!p.ch.is_whitespace()).count();
    if page_x-title_end < em*(0.6+0.50*leaders as f64) {return None}
    if leaders>0{
        let pitch=(page_x-title_end)/(leaders+1) as f64;
        let mut n=0;
        for (idx,c) in chars[start..end].iter().enumerate(){
            if !c.ch.is_whitespace(){
                n+=1;
                stops.insert(start+idx,title_end+pitch*n as f64);
            }
        }
    }
    stops.insert(end,page_x);
    let mut dx=0.;
    for (idx,c) in chars.iter_mut().enumerate(){
        if let Some(x)=stops.get(&idx){dx=*x-c.bbox[0]}
        c.bbox[0]+=dx;
        c.bbox[2]+=dx;
    }
    Some(stops)
}

pub(super) fn fit(tr:&Trace,t:&LocatedTarget,body:&FontChain,heading:Option<&FontChain>)
    -> Result<Option<LayoutResult>>{
    if !t.sup_ranges.is_empty() || !t.sub_ranges.is_empty() ||
        !tr.links.iter().any(|l|l.destination.contains("section.") || l.destination.contains("section*.")) {
        return Ok(None)
    }
    let old:Vec<_>=t.src.lines().collect();
    let new:Vec<_>=t.dst.lines().collect();
    if old.len()!=new.len() || old.is_empty() || !old.iter().any(|line|{
        page_number(line).is_some() && line.chars().filter(|ch|*ch=='.').count()>=4
    }) {return Ok(None)}
    let mut rows:Vec<(f64,f64,f64)>=vec![];
    for g in tr.shows.iter().flat_map(|s|&s.glyphs).filter(|g|t.glyph_ids.binary_search(&g.id).is_ok()){
        if let Some(prev)=rows.last_mut() && (prev.1-g.origin[1]).abs()<t.source_size*0.35{
            prev.2=prev.2.max(g.bbox[2]);
        }else{rows.push((g.origin[0],g.origin[1],g.bbox[2]));}
    }
    if rows.len()!=new.len(){return Ok(None)}
    let size=t.explicit_size.unwrap_or(t.source_size);
    let mut lines=vec![];
    let mut chars=vec![];
    let mut offset=0usize;
    for (i,&text) in new.iter().enumerate(){
        let (x,y,right)=rows[i];
        let len=text.chars().count();
        let bold=t.bold_prefix_chars.saturating_sub(offset).min(len);
        let mut row=layout_line_chars(text,bold,&[],0.,&[],0.,x,y,size,body,heading)?;
        let mut stops=BTreeMap::new();
        if let Some(original_page)=page_number(old[i]) {
            if page_number(text)!=Some(original_page){return Ok(None)}
            let end=len-original_page.len();
            let start=dots_start(text,end);
            let Some(tab)=arrange(&mut row,start,end,right,size) else {return Ok(None)};
            stops=tab;
        }
        let width=row.last().map_or(0.,|c|c.bbox[2]-x);
        if width>right-x+0.6 {return Ok(None)}
        lines.push(PlacedLine{text:text.to_owned(),x,baseline_y:y,width,bold_chars:bold,
            sup_ranges:vec![],sup_rise:0.,sub_ranges:vec![],sub_drop:0.,stops});
        chars.extend(row);
        offset+=len+1;
    }
    Ok(Some(LayoutResult{font_size:size,source_size:t.source_size,shrink_ratio:size/t.source_size,
                         lineheight:t.lineheight,lines,chars}))
}

#[cfg(test)]
mod tests{
    use super::*;
    #[test]
    fn translated_title_keeps_the_page_number_at_the_right_edge(){
        let text="2.1 模型 . . . . 17";
        let mut chars:Vec<_>=text.chars().enumerate().map(|(i,ch)|PlacedChar{ch,
            bbox:[5.*i as f64,0.,5.*(i+1) as f64,9.]}).collect();
        let end=chars.len()-2;
        let start=dots_start(text,end);
        assert_eq!(start,6);
        assert!(arrange(&mut chars,start,end,160.,10.).is_some());
        assert_eq!(chars.last().unwrap().bbox[2],160.);
        assert_eq!(chars[0].bbox[0],0.);
        assert!(arrange(&mut chars,start,end,38.,10.).is_none());
    }
}

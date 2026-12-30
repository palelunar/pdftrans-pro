use super::*;
use crate::extract::{atoms,row,bounds,Atom};
use crate::render;
use lopdf::Document;

pub(super) fn range(r:&PlanRow,len:usize)->Result<[usize;2]>{
    let [a,b]=r.glyphs.context("native row missing glyph range")?;
    ensure!(a<b && b<=len,"glyphs outside page");
    Ok([a,b])
}

fn spans(data:&[Atom<'_>],a:usize,b:usize,cells:bool)->Vec<[usize;2]>{
    let mut result=Vec::new();
    let mut start=a;
    for i in a+1..=b {
        let split=i==b || {
            let (l,r)=(data[i-1],data[i]);
            let em=extract::em(l.show);
            let gap=r.g.origin[0]-l.g.origin[0]-l.g.advance[0];
            let dy=(r.g.origin[1]-l.g.origin[1]).abs();
            gap>em*0.8 || gap< -em || dy>em*0.5 || (!cells &&
                (l.show.state.font!=r.show.state.font || l.show.state.fill_color!=r.show.state.fill_color ||
                l.show.state.size!=r.show.state.size || dy>em*0.2 || gap>em*0.13))
        };
        if split{result.push([start,i]);start=i;}
    }
    result
}

pub(super) fn parts(doc:&Document,r:&PlanRow,spec:&[(usize,usize,String)])->Result<Vec<PlanRow>>{
    ensure!(!spec.is_empty() && r.kind=="PARA","parts requires a PARA and one or more spans");
    let tr=trace::page(doc,r.p)?;
    let data=atoms(&tr);
    let [a,b]=range(r,data.len())?;
    let segments=spans(&data,a,b,false);
    let mut result=vec![];
    let mut at=a;
    for (lo,hi,text) in spec{
        ensure!(lo<=hi && *hi<segments.len() && !text.trim().is_empty(),"invalid part");
        let from=segments[*lo][0];let to=segments[*hi][1];
        ensure!(from>=at && !data[from..to].iter().any(|e|extract::unsafe_glyph(e.show,e.g)),"unsafe or overlapping part");
        if from>at {let mut saved=row(r.p,r.b.unwrap_or(0),&data,at,from,"retained");saved.status=Some("skip".into());result.push(saved);}
        let mut piece=row(r.p,r.b.unwrap_or(0),&data,from,to,"cell");
        piece.dst=text.clone();
        result.push(piece);at=to;
    }
    if at<b {let mut saved=row(r.p,r.b.unwrap_or(0),&data,at,b,"retained");saved.status=Some("skip".into());result.push(saved);}
    Ok(result)
}

pub(super) fn modify(a:&Args,plan:&mut Plan,doc:&Document)->Result<()>{
    let p=a.params[0].parse()?;
    let tr=trace::page(doc,p)?;
    let data=atoms(&tr);
    let spec=&a.params[1];
    let (start,end)=spec.split_once('-').unwrap_or((spec,spec));
    let (lo,hi)=(start.parse::<usize>()?,end.parse::<usize>()?);
    let selected:Vec<_>=plan.rows.iter().enumerate().filter(|(_,(_,r))|r.p==p && r.b.is_some_and(|b|b>=lo && b<=hi)).map(|(i,_)|i).collect();
    let first=*selected.first().context("no matching block")?;
    let last=*selected.last().unwrap();
    ensure!(selected.len()==last-first+1 && selected.len()==hi-lo+1,"ambiguous or missing blocks");
    let item=&plan.rows[first].1;
    let [left,_]=range(item,data.len())?;
    let [_,right]=range(&plan.rows[last].1,data.len())?;
    if a.op=="merge"{
        ensure!(last>first,"merge requires two or more contiguous blocks");
        let st=state(item);
        ensure!(matches!(st,"pending"|"filled") && selected.iter().all(|i|state(&plan.rows[*i].1)==st),
                "refusing partially translated merge");
        ensure!(selected.windows(2).all(|w|plan.rows[w[0]].1.glyphs.map(|g|g[1])==plan.rows[w[1]].1.glyphs.map(|g|g[0])),
                "non-contiguous merge");
        ensure!(data[left..right].iter().all(|c|c.show.path==data[left].show.path && !extract::unsafe_glyph(c.show,c.g)),
                "merge across protected content or form");
        let mut merged=row(p,lo,&data,left,right,"body");
        merged.kind="RECT".into();merged.rect=Some(bounds(&data[left..right]));
        merged.extra.insert("blocks".into(),json!((lo..=hi).collect::<Vec<_>>()));
        if st=="filled"{merged.dst=selected.iter().map(|i|plan.rows[*i].1.dst.as_str()).collect::<Vec<_>>().join("\n");}
        plan.rows.splice(first..=last,[(0,merged)]);
    }else{
        ensure!(lo==hi,"expected one block");
        let pieces=spans(&data,left,right,a.op=="cells");
        if a.op=="show"{
            for (i,[x,y]) in pieces.into_iter().enumerate(){println!("s{i} | {}",extract::text(&data[x..y]));}
        }else{
            ensure!(state(item)=="pending" && pieces.len()>1,"only an unfilled, separable entry can be split");
            plan.rows.splice(first..=last,pieces.into_iter().map(|[x,y]|(0,row(p,lo,&data,x,y,"cell"))));
        }
    }
    Ok(())
}

pub(super) fn preview_pages(a:&Args,src:&[u8],pages:&BTreeSet<usize>)->Result<()>{
    let dir=suffix(a.out.as_ref().unwrap_or(&a.src),".preview");
    for &p in pages {
        let target=dir.join(format!("p{p:03}.png"));
        files::check_preview(a,&target)?;
        render::write_png(&target,&render::render_page(src,p as u32,120.)?)?;
        println!("{}",target.display());
    }
    Ok(())
}

pub(super) fn checked_output(output:&Path,digest:&str,raw:&[u8])->Result<Vec<u8>>{
    let data=fs::read(output)?;
    let report:Value=serde_json::from_slice(&fs::read(suffix(output,".report.json"))?)?;
    ensure!(report["source_sha256"]==digest && report["plan_sha256"]==sha(raw)
        && report["output_sha256"]==sha(&data),"stale preview, rebuild");
    Ok(data)
}

pub(super) fn preview(a:&Args,plan:&Plan,doc:&Document,src:&[u8],raw:&[u8])->Result<()>{
    let dir=suffix(a.out.as_ref().unwrap_or(&a.src),".preview");
    let dst=if let Some(output)=&a.out {
        let data=checked_output(output,&plan.meta.source_sha256,raw)?;
        Some(data)
    }else{None};
    for i in select(a.entries.as_deref(),plan.rows.len())?{
        let r=&plan.rows[i-1].1;
        let tr=trace::page(doc,r.p)?;
        let data=atoms(&tr);
        let [lo,hi]=range(r,data.len())?;
        let mut rect=bounds(&data[lo..hi]);
        if let Some(other)=r.rect {rect=crate::geometry::rect_union(rect,other);}
        let [x,y,u,v]=rect;
        for (key,file) in [("source",Some(src)),("output",dst.as_deref())]{
            if let Some(bytes)=file{
                let path=dir.join(format!("entry-{i}-{key}.png"));
                let img=render::render_clip(bytes,r.p,[(x-8.).max(0.),(y-8.).max(0.),u+8.,v+8.],216.)?;
                files::check_preview(a,&path)?;
                render::write_png(&path,&img)?;
                println!("{}",path.display());
            }
        }
    }
    Ok(())
}

// Old block/span numbers do not identify this engine's glyphs. Import only
// independently verifiable matches. Always write a new plan, never the old file.
pub(super) fn import(a:&Args,doc:&Document,digest:&str)->Result<()>{
    let old=locate::load_plan(&fs::read_to_string(&a.action_file)?,digest)?;
    ensure!(!a.plan.exists(),"import requires a fresh --plan-file");
    let mut native=extract::plan(doc,digest)?;
    let mut issues=Vec::new();
    let mut mapped=0;
    for p in doc.get_pages().keys(){
        let tr=trace::page(doc,*p)?;
        let mut probe=old.clone();
        probe.rows.retain(|(_,r)|r.p==*p && state(r)!="pending");
        for (id,r) in &mut probe.rows{
            if r.src.trim().is_empty() || r.kind=="SPAN" {
                issues.push((*id,"requires original span/text context".to_string())); r.dst.clear();continue
            }
            r.dst="probe".into();r.status=None;
        }
        let found=locate::locate_plan(&tr,&probe,None)?;
        issues.extend(found.unmatched);
        for t in found.targets {
            let id=t.entry;
            let oldrow=&old.rows[id-1].1;
            let range=[t.glyph_ids[0],t.glyph_ids.last().unwrap()+1];
            let hit=native.rows.iter_mut().find(|(_,r)| r.p==*p && r.glyphs==Some(range));
            if !t.method.starts_with("exact_") || hit.is_none() || t.glyph_ids.len()!=range[1]-range[0] {
                issues.push((id,"different segmentation or non-exact match".to_string()));continue
            }
            let (_,dst)=hit.unwrap();
            dst.dst=oldrow.dst.clone();dst.status=oldrow.status.clone();dst.reason=oldrow.reason.clone();
            dst.style=oldrow.style.clone();dst.size=oldrow.size;dst.align=oldrow.align.clone();
            dst.lineheight=oldrow.lineheight;mapped+=1;
        }
    }
    for (id,r) in &old.rows{if r.p==0 || r.p as usize>doc.get_pages().len(){issues.push((*id,"invalid page".to_string()));}}
    save(&a.plan,&native,None)?;
    println!("{}",json!({"mapped":mapped,"conflicts":issues}));
    ensure!(issues.is_empty(),"partial import: keep the original plan, resolve conflicts on the new copy");
    Ok(())
}

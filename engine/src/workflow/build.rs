use super::*;
use crate::{embed::{self,FontChain,FontSource}, geometry::{pdf_rect_to_view_rot,rect_contains_point}, rewrite};
use lopdf::Document;
use std::collections::HashSet;

fn fonts()->Result<(FontChain,Option<FontChain>)>{
    let body=embed::default_system_font(false);
    let heading=embed::default_system_font(true);
    let fallback=embed::default_fallback_fonts();
    let body_font=FontSource::for_text(&body,false,None)?;
    let bold=if heading.is_file()
        && (heading!=body
            || std::env::var_os("PDFTRANS_SIMHEI_INDEX").is_some()
            || embed::is_font_collection(&heading))
    {
        let hf=FontSource::for_text(&heading,true,None)?;
        if hf.path==body_font.path && hf.face_index==body_font.face_index {
            None
        } else {
            Some(FontChain::with_fallbacks(hf,fallback.clone()))
        }
    }else{None};
    let regular=FontChain::with_fallbacks(body_font,fallback);
    Ok((regular,bold))
}
fn rows_for(plan:&Plan,page:u32)->impl Iterator<Item=&(usize,PlanRow)>{
    plan.rows.iter().filter(move|(_,r)|r.p==page)
}
fn compact(s:&str)->String {s.split_whitespace().collect()}

fn source_check(tr:&trace::Trace,plan:&Plan,complete:bool)->Result<()>{
    let chars=extract::atoms(tr);
    let mut taken=vec![false;chars.len()];
    for (id,row) in rows_for(plan,tr.page){
        let [a,b]=edit::range(row,chars.len())?;
        ensure!(!taken[a..b].iter().any(|x|*x),"#{id} 字形与其他条目重叠");
        taken[a..b].fill(true);
        ensure!(row.src==extract::text(&chars[a..b]),"#{id} 原文与定位不一致");
        if state(row)=="filled" {
            ensure!(!chars[a..b].iter().any(|v|extract::unsafe_glyph(v.show,v.g)),
                 "#{id} 含 ActualText、受保护的绘制状态、未映射字形或旋转文字，请局部处理或说明回退原因");
            if let Some(rect)=row.rect{
                let orig=extract::bounds(&chars[a..b]);
                ensure!(orig.iter().zip(rect).all(|(x,y)|(x-y).abs()<0.01),"#{id} 文本框已更改，请重新定位");
            }
        }
    }
    ensure!(!complete || taken.iter().all(|x|*x),"第 {} 页计划未覆盖全部字形",tr.page);
    Ok(())
}

fn inspect_page(before:&trace::Trace,after:&trace::Trace,plan:&Plan,original_max:u32,
                report:&Value,complete:bool)->Result<()> {
    source_check(before,plan,complete)?;
    ensure!(before.crop_box==after.crop_box && before.rotation==after.rotation,"页面边界或旋转角度改变");
    let src=extract::atoms(before);
    let dst=extract::atoms(after);
    let mut keep=vec![true;src.len()];
    let page=before.page;
    let added=|a:&extract::Atom<'_>|a.show.state.font.is_some_and(|(id,_)|id>original_max);
    let new:Vec<_>=dst.iter().filter(|c|added(c) && !c.g.unicode.as_deref().is_some_and(|s|s.chars().all(char::is_whitespace))).collect();
    let mut accounted=vec![false;new.len()];
    let mut written=std::collections::BTreeMap::new();
    if let Some(pages)=report["pages"].as_array(){
        for part in pages.iter().filter(|r|r["page"]==page){
            if let Some(items)=part["written"].as_array(){
                for w in items{
                    let index=w["entry"].as_u64().context("missing written id")? as usize;
                    ensure!(written.insert(index,w).is_none(),"duplicate output entry #{index}");
                }
            }
        }
    }
    for (id,row) in rows_for(plan,page){
        if state(row)!="filled"{continue}
        let w=written.remove(id).with_context(||format!("未写入 #{id}"))?;
        ensure!(w["dst"]==row.dst,"#{id} 报告译文不符");
        let [a,b]=edit::range(row,keep.len())?;
        let paint=&src[a].show.state;
        keep[a..b].fill(false);
        let mut found=String::new();
        for line in w["lines"].as_array().context("missing layout")? {
            let x=line["x"].as_f64().context("line x")?;
            let y=line["baseline_y"].as_f64().context("line baseline")?;
            let width=line["width"].as_f64().context("line width")?;
            let sup_rise=line.get("sup_rise").and_then(|v|v.as_f64()).unwrap_or(0.0);
            let sub_drop=line.get("sub_drop").and_then(|v|v.as_f64()).unwrap_or(0.0);
            let expected=compact(line["text"].as_str().context("line text")?);
            if expected.is_empty(){continue}
            let mut matches:Vec<_>=new.iter().enumerate().filter(|(k,c)|{
                let [px,py]=c.g.origin;
                let on_base=(py-y).abs()<0.15
                    || (sup_rise>0.0 && (py-(y-sup_rise)).abs()<0.15)
                    || (sub_drop>0.0 && (py-(y+sub_drop)).abs()<0.15);
                !accounted[*k] && on_base && px>=x-0.12 && px<x+width+0.12
            }).collect();
            if sup_rise>0.0 || sub_drop>0.0 {
                matches.sort_by(|(_,a),(_,b)| a.g.origin[0].total_cmp(&b.g.origin[0]));
            }
            let actual:String=matches.iter().filter_map(|(_,c)|c.g.unicode.as_deref()).collect();
            ensure!(expected==actual,"#{id} 指定位置译文缺失或重叠");
            for (k,item) in matches{
                let s=&item.show.state;
                ensure!(!item.show.protected_paint() && s.render==paint.render &&
                    (s.fill_alpha-paint.fill_alpha).abs()<1e-5 &&
                    (s.stroke_alpha-paint.stroke_alpha).abs()<1e-5, "#{id} 绘制模式、透明度或复制层异常");
                if paint.render!=0 {
                    ensure!(s.stroke_color.to_pdf_ops()==paint.stroke_color.to_pdf_ops(),"#{id} 描边颜色变化");
                }
                if paint.render!=1 {
                    ensure!(src[a..b].iter().any(|v|v.show.state.fill_color.to_pdf_ops()==s.fill_color.to_pdf_ops()),
                        "#{id} 填充色变化");
                }
                accounted[k]=true;
            }
            found.push_str(&actual);
        }
        ensure!(found==compact(&row.dst),"#{id} 复制文本不完整");
    }
    ensure!(written.is_empty() && accounted.iter().all(|x|*x),"有未归属的译文字形");
    let retained=dst.iter().filter(|c|!added(c)).collect::<Vec<_>>();
    ensure!(retained.len()==keep.iter().filter(|b|**b).count(),"原文字形误删或残留");
    for (a,b) in src.iter().filter(|a|keep[a.g.id]).zip(retained){
        ensure!(a.g.code==b.g.code && a.show.state.font==b.show.state.font &&
            a.g.unicode==b.g.unicode && a.g.origin.iter().zip(b.g.origin).all(|(x,y)|(x-y).abs()<0.002),
            "未选字形 {} 的字体、编码或位置变化",a.g.id);
    }
    let original:HashSet<_>=before.links.iter().map(|l|&l.destination).collect();
    let output:HashSet<_>=after.links.iter().map(|l|&l.destination).collect();
    ensure!(original==output,"链接目标改变");
    check_numbered_links(before,after)?;
    check_uri_links(before,after,plan)?;
    for link in &after.links {
        if before.links.iter().any(|l|l.rect==link.rect && l.destination==link.destination){continue}
        let area=pdf_rect_to_view_rot(after.crop_box,after.rotation,link.rect);
        ensure!(new.iter().any(|a|{
            let [x,y,u,v]=a.g.bbox;
            rect_contains_point(area,[(x+u)*0.5,(y+v)*0.5])
        }),"重定位链接没有覆盖译文");
    }
    Ok(())
}

// A non-empty hit area alone can cover only “表” and miss the number.
// Match exact number tokens separately for each destination and occurrence.
fn check_numbered_links(before:&trace::Trace,after:&trace::Trace)->Result<()> {
    use std::collections::BTreeMap;
    let mut required=BTreeMap::<(&str,String),usize>::new();
    for link in &before.links {
        let key=link.destination.as_str();
        if !["cite.","figure.","table.","equation.","Hfootnote."].iter().any(|kind|key.contains(kind)){continue}
        let text=crate::links::text_inside_rect(before,pdf_rect_to_view_rot(before.crop_box,before.rotation,link.rect));
        let token=text.trim_matches(|c:char|c.is_whitespace() || ",;.[]()，、".contains(c));
        if !token.is_empty() && token.bytes().all(|c|c.is_ascii_digit()) {
            *required.entry((key,token.to_owned())).or_default()+=1;
        }
    }
    if required.is_empty(){return Ok(())}
    for link in &after.links {
        let rect=pdf_rect_to_view_rot(after.crop_box,after.rotation,link.rect);
        let text=crate::links::text_inside_rect(after,rect);
        for n in text.split(|c:char|!c.is_ascii_digit()).filter(|s|!s.is_empty()) {
            if let Some(count)=required.get_mut(&(link.destination.as_str(),n.to_owned())){
                *count=count.saturating_sub(1);
            }
        }
    }
    for ((dest,num),missing) in required{
        ensure!(missing==0,"链接未覆盖编号 {num}，缺 {missing} 处，目标 {dest}");
    }
    Ok(())
}

// A relocated URI link whose visible source anchor was a non-URL label (e.g. "GitHub")
// must still land on that visible label, never silently hijacking a plain-text URL.
fn check_uri_links(before:&trace::Trace,after:&trace::Trace,plan:&Plan)->Result<()> {
    if !before.links.iter().chain(&after.links).any(|l|l.uri.is_some()){return Ok(())}
    let mut occupied=std::collections::BTreeMap::new();
    for link in &after.links {
        let Some(uri)=link.uri.as_deref() else {continue};
        if let Some(other)=occupied.insert(link.rect.map(f64::to_bits),uri) {
            ensure!(other==uri || [other,uri].iter().all(|u|before.links.iter()
                .any(|l|l.rect==link.rect && l.uri.as_deref()==Some(*u))),
                "不同 URI 被绑定到同一点击区域");
        }
    }
    let observed=crate::links::uri_labels(after,None);
    for (key,count) in crate::links::uri_labels(before,Some(plan)) {
        ensure!(observed.get(&key).copied().unwrap_or_default()>=count,
            "URI 链接未覆盖原可见标签 {:?}，目标 {}",key.1,key.0);
    }
    Ok(())
}

fn check_output(before:&Document,after:&Document,plan:&Plan,report:&Value,
                pages:&BTreeSet<usize>,complete:bool)->Result<(Vec<Value>,Vec<usize>)>{
    ensure!(before.get_pages().len()==after.get_pages().len(),"页数不一致");
    let mut failed=vec![];
    let mut textless=vec![];
    for &p in pages{
        let src=trace::page(before,p as u32)?;
        let dst=trace::page(after,p as u32)?;
        if src.shows.iter().all(|s|s.glyphs.is_empty()) {textless.push(p);}
        if let Err(err)=inspect_page(&src,&dst,plan,before.max_id,report,complete) {
            failed.push(json!({"p":p,"message":format!("{err:#}")}));
        }
    }
    for (&id,obj) in &before.objects {
        if let Ok(stream)=obj.as_stream() && matches!(stream.dict.get(b"Subtype").and_then(lopdf::Object::as_name),Ok(b"Image")) {
            let out=after.get_object(id)?.as_stream()?;
            ensure!(stream.content==out.content,"图片内容改变 {id:?}");
        }
    }
    Ok((failed,textless))
}

pub(super) fn build(a:&Args,mut doc:Document,plan:&Plan,raw:&[u8])->Result<()>{
    ensure!(!a.overlay,"Pro 仅支持真实替换，不支持 overlay");
    let dst=a.out.as_ref().unwrap();
    let report_file=suffix(dst,".report.json");
    ensure!(!same_path(&report_file,&a.plan)? && !same_path(&report_file,&a.src)?,"report path conflicts with inputs");
    let (body,heading)=fonts()?;
    let mut pages=Vec::new();
    let mut issues=Vec::new();
    let mut warnings=Vec::new();
    let mut written=0;
    let mut fallback=Vec::new();
    for (id,r) in &plan.rows {
        if state(r)=="fallback"{fallback.push(json!({"entry":id,"p":r.p,"message":r.reason}));}
    }
    let scope=(1..=doc.get_pages().len()).collect();
    let notes=review::collect(&doc,plan,&scope,None)?;
    for p in doc.get_pages().into_keys(){
        if !rows_for(plan,p).any(|(_,r)|state(r)=="filled"){continue}
        rewrite::isolate_page(&mut doc,p)?;
        let tr=trace::page(&doc,p)?;
        source_check(&tr,plan,false)?;
        let loc=locate::locate_plan(&tr,plan,None)?;
        for (id,msg) in loc.unmatched {issues.push(json!({"p":p,"entry":id,"message":msg}));}
        if loc.targets.is_empty(){continue}
        let page=rewrite::edit_page(&mut doc,&tr,&loc.targets,&body,heading.as_ref())
            .with_context(||format!("第 {p} 页构建失败"))?;
        for (id,msg) in &page.skipped_fit_failure {issues.push(json!({"p":p,"entry":id,"message":msg}));}
        for item in &page.links.items{
            if item.status.starts_with("unresolved"){issues.push(json!({"p":p,"entry":item.entry,
                "message":format!("链接无法唯一定位，请保留引用标记 {:?}",item.original_label)}));}
        }
        for entry in &page.written{
            if entry.shrink_ratio<0.90 {
                warnings.push(json!({"p":p,"entry":entry.entry,"ratio":entry.shrink_ratio,"message":"字号缩小超过 10%"}));
            }
        }
        written+=page.entries_written;
        pages.push(page);
    }
    // Verification reparses both documents. Release the work tree, fonts and
    // input bytes first; the verification pass must not reuse mutated objects.
    drop((body,heading));
    let mut out=vec![];
    doc.save_to(&mut out)?;
    drop(doc);
    let source=fs::read(&a.src)?;
    ensure!(sha(&source)==plan.meta.source_sha256 && fs::read(&a.plan)?==raw,"构建期间原文或计划已变化");
    let mut report=json!({"mode":"replace","source_sha256":plan.meta.source_sha256,"plan_sha256":sha(raw),
        "output_sha256":sha(&out),"coverage":coverage(plan,&scope),"written":written,"retained":plan.rows.len()-written,
        "warnings":warnings,"pages":pages,"fallback":fallback,"issues":issues,"review":notes});
    drop(pages);
    if issues.is_empty(){
        let pw=a.effective_password();
        let mut original=load_with_password(&source,pw.as_deref())?;
        trace::join_split_contents(&mut original,None)?;
        drop(source);
        let (findings,no_text)=check_output(&original,&load(&out)?,plan,&report,&scope,false)?;
        issues.extend(findings);
        report["textless_pages"]=json!(no_text);
        print_textless(&no_text);
        report["issues"]=json!(issues);
    }
    if !issues.is_empty(){
        atomic(&suffix(dst,".failed.json"),&serde_json::to_vec_pretty(&report)?)?;
        bail!("未替换成品，共 {} 个问题。请按编号修复后重建 {}",issues.len(),json!(issues.iter().take(8).collect::<Vec<_>>()));
    }
    files::commit_pair(dst,&out,&report_file,&serde_json::to_vec_pretty(&report)?)?;
    review::print(&notes);
    println!("写入 {written} 项，字号缩小超过 10% 的编号 {:?}，覆盖 {}",
        warnings.iter().filter_map(|w|w["entry"].as_u64()).collect::<Vec<_>>(),report["coverage"]);
    Ok(())
}

pub(super) fn verify(a:&Args,doc:&Document,digest:&str,pages:&BTreeSet<usize>)->Result<()>{
    let dst=a.out.as_ref().unwrap();
    let report_path=suffix(dst,".report.json");
    ensure!(!same_path(&report_path,&a.plan)? && !same_path(&report_path,&a.src)?,"report path conflicts with input");
    let _lock=files::OutputLock::acquire(dst)?;
    let data=fs::read(dst)?;
    let out=load(&data)?;
    let mut report:Value=if report_path.exists(){serde_json::from_slice(&fs::read(&report_path)?)?}else{json!({})};
    let mut counts=json!({});
    let mut no_text=Vec::new();
    let mut notes=vec![];
    let mut issues=Vec::new();
    let status=(||->Result<&'static str>{
        ensure!(doc.get_pages().len()==out.get_pages().len(),"页数变化");
        if !a.plan.exists(){
            ensure!(!a.complete,"完整检查需要匹配计划");
            for &p in pages{
                let x=trace::page(doc,p as u32)?;
                let y=trace::page(&out,p as u32)?;
                if x.shows.iter().all(|s|s.glyphs.is_empty()){no_text.push(p);}
                ensure!(x.crop_box==y.crop_box,"页面边界变化");
            }
            return Ok("STRUCTURE_ONLY")
        }
        let raw=fs::read(&a.plan)?;
        let plan=checked_plan(&raw,digest,doc.get_pages().len())?;
        counts=coverage(&plan,pages);
        ensure!(report["source_sha256"]==digest && report["plan_sha256"]==sha(&raw)
            && report["output_sha256"]==sha(&data),"过期的原文、计划或输出，请重建");
        ensure!(report["issues"]==json!([]),"构建报告包含问题");
        notes=review::collect(doc,&plan,pages,None)?;
        let (findings,textless)=check_output(doc,&out,&plan,&report,pages,a.complete)?;
        issues.extend(findings);
        no_text=textless;
        for (id,r) in &plan.rows{
            if pages.contains(&(r.p as usize)) && state(r)=="fallback" {
                issues.push(json!({"p":r.p,"entry":id,"message":r.reason}));
            }
        }
        if counts["pending"]!=0 {
            ensure!(!a.complete,"存在未处理条目");
            return Ok("PARTIAL");
        }
        if pages.len()!=doc.get_pages().len(){return Ok("PARTIAL")}
        Ok("CHECKED")
    })();
    let mut label=match status {Ok(s)=>s,Err(e)=>{issues.push(json!({"message":format!("{e:#}")}));"ISSUES"}};
    if !issues.is_empty(){label="ISSUES";}
    let key=if a.pages.is_some(){"partial_verification"}else{"verification"};
    print_textless(&no_text);
    report[key]=json!({"textless_pages":no_text,"status":label,"pages":pages,"coverage":counts,"complete_required":a.complete,"issues":issues,"review":notes});
    atomic(&report_path,&serde_json::to_vec_pretty(&report)?)?;
    review::print(&notes);
    println!("{label} {} 页 {}，问题 {}。语义和版面仍需抽查。",pages.len(),counts,json!(issues));
    ensure!(issues.is_empty(),"verification failed");
    Ok(())
}

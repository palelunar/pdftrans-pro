use super::*;
use serde::{Deserialize, Deserializer, de::{MapAccess,Visitor, Error}};
use std::collections::BTreeMap;

fn can_shorten(r:&PlanRow)->bool {
    (matches!(r.role.as_deref(),Some("values"|"figure"|"formula"|"protected"|"rotated")) ||
        (r.role.as_deref()==Some("reference") && extract::citation_evidence(&r.src))) &&
        r.src.chars().count()>68
}

// Preserve each id and a recognizable citation anchor. Use the short form
// only for numbered references with an actual publication year. Ordinary
// text, table cells, and --entries requests are always returned verbatim.
fn excerpt(r:&PlanRow)->String {
    let s=r.src.trim();
    if r.role.as_deref()==Some("reference") && let Some((num,tail))=s.strip_prefix('[').and_then(|s|s.split_once(']')) {
        let year=tail.split(|c:char| !c.is_ascii_digit())
            .find(|s|s.len()==4 && s.parse::<u16>().is_ok_and(|y|(1800..=2199).contains(&y)));
        if !num.is_empty() && num.bytes().all(|b|b.is_ascii_digit()) && let Some(year)=year {
            let start=tail.trim_start();
            let mut author=start.split_whitespace().take(2).collect::<Vec<_>>().join(" ");
            author=author.chars().take(20).collect();
            return format!("[{num}] {author}…{year}…");
        }
    }
    let head:String=s.chars().take(46).collect();
    let tail:String=s.chars().rev().take(14).collect::<Vec<_>>().into_iter().rev().collect();
    format!("{head}…{tail}")
}

fn credential(plan:&Plan,data:&[u8],ids:&BTreeSet<usize>,excerpt:bool)->String{
    let mut ranges=Vec::new();
    let mut it=ids.iter().copied().peekable();
    while let Some(start)=it.next(){
        let mut last=start;
        while it.peek()==Some(&(last+1)) {it.next();last+=1;}
        ranges.push(if start==last {start.to_string()} else {format!("{start}-{last}")});
    }
    let spec=ranges.join(",");
    let mut key=data.to_vec();
    key.extend(format!("{}:{spec}",plan.meta.source_sha256).as_bytes());
    let prefix=if excerpt{key.extend(b":brief");"~"}else{""};
    format!("{prefix}{}:{spec}",&sha(&key)[..20])
}

// Only a long, uninterrupted tail consisting of references and page numbers
// qualifies. An appendix, figure, heading or undecided body paragraph ends it.
fn reference_tail(plan:&Plan)->Option<usize>{
    let mut count=0;
    let mut first=None;
    for (id,row) in plan.rows.iter().rev(){
        match row.role.as_deref(){
            Some("reference") if extract::citation_evidence(&row.src)=>count+=1,
            Some("number") if !row.src.is_empty() && row.src.len()<=4 &&
                row.src.bytes().all(|b|b.is_ascii_digit())=>{},
            _ if extract::is_references_heading(&row.src)=>return first.filter(|_|count>=32),
            _=>return None,
        }
        first=Some(*id);
    }
    None
}

fn reference_excerpt(text:&str)->String{
    let head:String=text.chars().take(17).collect();
    if let Some(year)=text.split(|c:char| !c.is_ascii_digit())
        .find(|s|s.len()==4 && s.parse::<u16>().is_ok_and(|y|(1800..=2199).contains(&y))){
        if !head.contains(year){return format!("{head}…{year}…")}
    }
    format!("{head}…")
}

const LONG_BRIEF_CHAR_LIMIT: usize = 8_500;
const LONG_BRIEF_JSON_BYTE_LIMIT: usize = 9_200;

fn budget(a:&Args, page_count:usize)->(usize,bool){
    let long=a.brief && a.entries.is_none() && page_count>20;
    let limit=if a.limit>0 {a.limit} else if long {LONG_BRIEF_CHAR_LIMIT} else {6_000};
    (limit,long)
}

fn decimal_digits(mut n:usize)->usize{
    let mut d=1;
    while n>=10 {n/=10;d+=1;}
    d
}

fn entry_json_bytes(id:usize, display:&str, role:&str, dst:&str)->usize{
    let id_len=decimal_digits(id);
    // "id":"..." + comma + UTF-8/escape margin (newlines/quotes)
    let mut bytes=id_len+6+display.len()+display.bytes().filter(|&b|matches!(b,b'\n'|b'\r'|b'"'|b'\\')).count();
    if !role.is_empty(){bytes+=id_len+1;}
    if !dst.is_empty(){bytes+=id_len+6+dst.len();}
    bytes
}

pub(super) fn read(a:&Args,plan:&Plan,data:&[u8],pages:&BTreeSet<usize>)->Result<()>{
    let (limit,long)=budget(a,pages.len());
    let byte_cap=(a.limit==0 && long).then_some(LONG_BRIEF_JSON_BYTE_LIMIT);
    let tail=if long {reference_tail(plan)} else {None};
    let entries=select(a.entries.as_deref(),plan.rows.len())?;
    let mut ids=BTreeSet::new();
    let mut src=BTreeMap::new();
    let mut dst=BTreeMap::new();
    let mut hints:BTreeMap<&str,Vec<usize>>=BTreeMap::new();
    let mut loc=BTreeMap::new();
    let mut used=0;
    let mut used_bytes=420usize; // 预留 batch/brief/before/after/hints 键名开销
    let mut clipped=false;
    for (i,r) in &plan.rows{
        if !entries.contains(i) || !pages.contains(&(r.p as usize)) {continue}
        if a.op=="list" {
            if !a.pending || state(r)=="pending" {
                println!("#{i} p{} b{} {} {} | {}",r.p,r.b.unwrap_or_default(),r.kind,state(r),
                         r.src.chars().take(58).collect::<String>().replace('\n'," "));
            }
            continue
        }
        if a.entries.is_none() && state(r)!="pending"{continue}
        let mut role=if a.brief { review::header_hint(r) } else { None }
            .or(r.role.as_deref()).unwrap_or("");
        if role=="reference" && !extract::citation_evidence(&r.src){role="";}
        let short=a.brief && a.entries.is_none() && can_shorten(r);
        let in_tail=tail.is_some_and(|start|*i>=start);
        // Do not tempt a model to keep the last paragraphs along with citations.
        if let (Some(start), Some(&first))=(tail,ids.first()) && in_tail && first<start {break}
        let display=if in_tail && role=="reference" && short {reference_excerpt(&r.src)}
            else if short {excerpt(r)} else {r.src.clone()};
        let cost=display.chars().count()+8;
        let bytes=entry_json_bytes(*i,&display,role,&r.dst);
        if !ids.is_empty() && (used+cost>limit || byte_cap.is_some_and(|cap|used_bytes+bytes>cap)) {break}
        clipped |= short;
        ids.insert(*i);src.insert(*i,display);used+=cost;used_bytes+=bytes;
        if !role.is_empty() {hints.entry(role).or_default().push(*i);}
        if a.entries.is_some(){loc.insert(*i,(r.p,r.b));}
        if !r.dst.is_empty(){dst.insert(*i,&r.dst);}
    }
    if a.op=="list"{return Ok(())}
    let token=credential(plan,data,&ids,clipped);
    let mut result=json!({"batch":token});
    if let (Some(start), Some(&first))=(tail,ids.first()) && first>=start {
        // A suggestion only. No state is changed until the matching explicit apply.
        result["keep_suggestion"]=json!(token.split_once(':').unwrap().1);
    }
    if clipped {
        result["brief"]=json!("…为节选，翻译该项前用 --entries 取全文");
    }
    if !loc.is_empty(){result["location"]=json!(loc);}
    if !dst.is_empty(){result["dst"]=json!(dst);}
    if !hints.is_empty(){result["hints"]=json!(hints);}
    if let Some(&first)=ids.first() && first>1 && tail.is_none_or(|start|first<start) {
        let before=plan.rows[first-2].1.src.trim_end();
        if !before.ends_with(['.','!','?','。']) {
            result["before"]=json!(before.chars().rev().take(120).collect::<Vec<_>>().into_iter().rev().collect::<String>());
        }
    }
    if let Some(&last)=ids.last() && last<plan.rows.len() && tail.is_none_or(|start|last+1<start) && !plan.rows[last-1].1.src.trim_end().ends_with(['.','!','?','。']){
        result["after"]=json!(plan.rows[last].1.src.chars().take(120).collect::<String>());
    }
    // Preserve numeric order (JSON object keys sorted lexicographically would put 10 before 2).
    let mut raw=serde_json::to_string(&result)?;
    raw.pop();
    println!("{raw},\"src\":{}}}",serde_json::to_string(&src)?);
    Ok(())
}

struct Unique<T>(BTreeMap<usize,T>);
impl<T> Default for Unique<T>{ fn default()->Self{Self(BTreeMap::new())} }
impl<'de,T:Deserialize<'de>> Deserialize<'de> for Unique<T>{
    fn deserialize<D:Deserializer<'de>>(d:D)->std::result::Result<Self,D::Error>{
        struct Fields<T>(std::marker::PhantomData<T>);
        impl<'de,T:Deserialize<'de>> Visitor<'de> for Fields<T>{
            type Value=Unique<T>;
            fn expecting(&self,f:&mut std::fmt::Formatter)->std::fmt::Result{f.write_str("object indexed by a unique entry id")}
            fn visit_map<M:MapAccess<'de>>(self,mut map:M)->std::result::Result<Self::Value,M::Error>{
                let mut out=BTreeMap::new();
                while let Some((id,v))=map.next_entry::<usize,T>()?{
                    if out.insert(id,v).is_some(){return Err(M::Error::custom(format!("duplicate key {id}")))}
                }
                Ok(Unique(out))
            }
        }
        d.deserialize_map(Fields(std::marker::PhantomData))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Change{
    batch:String,
    #[serde(default)] dst:Unique<String>,
    #[serde(default)] replace:Unique<(String,String)>,
    #[serde(default)] keep:Option<Value>,
    #[serde(default)] fallback:Unique<String>,
    #[serde(default)] parts:Unique<Vec<(usize,usize,String)>>,
}

// A replacement always refers to the current target text. Match literally,
// including whitespace. find/rfind detect overlapping repeats such as "aaa"/"aa".
fn replace_once(text:&str, old:&str, new:&str, id:usize)->Result<String>{
    ensure!(!old.trim().is_empty() && old!=new,"#{id} 旧短语为空或修改无效");
    let at=text.find(old).with_context(||format!("#{id} 译文中找不到旧短语，请重新取该项"))?;
    ensure!(Some(at)==text.rfind(old),"#{id} 旧短语不唯一，请包含更多上下文");
    let mut result=text.to_owned();
    result.replace_range(at..at+old.len(),new);
    ensure!(!result.trim().is_empty() && result.trim()!=text,"#{id} 替换后为空或未改变");
    Ok(result.trim().to_owned())
}

pub(super) fn apply(a:&Args,plan:&mut Plan,data:&[u8],doc:&mut lopdf::Document)->Result<BTreeSet<usize>>{
    let raw=if a.action_file==Path::new("-") {std::io::read_to_string(std::io::stdin())?}else{fs::read_to_string(&a.action_file)?};
    let c:Change=serde_json::from_str(raw.trim_start_matches('\u{feff}'))?;
    let (_,spec)=c.batch.split_once(':').context("missing batch range")?;
    let allowed=select(Some(spec),plan.rows.len())?;
    let clipped=c.batch.starts_with('~');
    ensure!(c.batch==credential(plan,data,&allowed,clipped),"batch is stale, fetch again");
    if clipped {
        for &id in c.dst.0.keys().chain(c.parts.0.keys()).chain(c.replace.0.keys()) {
            ensure!(!allowed.contains(&id)|| !can_shorten(&plan.rows[id-1].1),
                "#{id} 只取了节选。请先用 --batch --entries {id} 读取全文，按新凭据提交。原计划未改");
        }
    }
    // Never decode unrelated pages for each apply. Only parts and
    // leading-marker checks need original glyphs while editing the plan.
    let pages:BTreeSet<_>=allowed.iter().filter_map(|&id|{
        let row=&plan.rows[id-1].1;
        ((c.dst.0.contains_key(&id) || c.replace.0.contains_key(&id))
            && row.src.starts_with(|ch:char|ch.is_ascii_digit() || matches!(ch,'*'|'†'|'‡'))).then_some(row.p)
    }).collect();
    if !c.parts.0.is_empty(){trace::join_split_contents(doc,None)?;}
    else if !pages.is_empty(){trace::join_split_contents(doc,Some(&pages))?;}
    let mut touched=BTreeSet::new();
    let mut actions=BTreeMap::new();
    let mut claim=|id,action:&'static str|->Result<()>{
        if let Some(old)=actions.insert(id,action){
            bail!("conflicting actions on #{id}: {old} and {action}. Remove one and retry this batch");
        }
        ensure!(allowed.contains(&id),"#{id} outside batch");
        touched.insert(id);
        Ok(())
    };
    if let Some(keep)=c.keep {
        let ids:Vec<usize>=if let Some(s)=keep.as_str(){select(Some(s),plan.rows.len())?.into_iter().collect()}else{serde_json::from_value(keep)?};
        for id in ids{
            claim(id,"keep")?;
            let r=&mut plan.rows[id-1].1;
            r.dst.clear();r.status=Some("skip".into());r.reason=None;
        }
    }
    for (id,reason) in c.fallback.0{
        claim(id,"fallback")?;
        ensure!(!reason.trim().is_empty(),"empty fallback reason");
        let r=&mut plan.rows[id-1].1;
        r.dst.clear();r.status=Some("fallback".into());r.reason=Some(reason);
    }
    for (id,dst) in c.dst.0{
        claim(id,"dst")?;
        let r=&mut plan.rows[id-1].1;
        ensure!(!matches!(r.role.as_deref(),Some("protected"|"rotated"|"space")),"#{id} protected, use keep or fallback");
        ensure!(!dst.trim().is_empty(),"empty translation #{id}");
        r.dst=dst.trim().into();r.status=None;r.reason=None;
    }
    for (id,(old,new)) in c.replace.0 {
        claim(id,"replace")?;
        let r=&mut plan.rows[id-1].1;
        ensure!(state(r)=="filled" && !matches!(r.role.as_deref(),Some("protected"|"rotated"|"space")),
                "#{id} replace 只接受已有译文的可编辑条目");
        r.dst=replace_once(&r.dst,&old,&new,id)?;
    }
    let mut replacements=Vec::new();
    for (id,spans) in c.parts.0{
        claim(id,"parts")?;
        replacements.push((id,edit::parts(doc,&plan.rows[id-1].1,&spans)?));
    }
    ensure!(!touched.is_empty(),"empty change");
    let renumbered=!replacements.is_empty();
    for (id,rows) in replacements.into_iter().rev(){
        plan.rows.splice(id-1..id,rows.into_iter().map(|r|(0,r)));
    }
    if renumbered {
        touched.clear();
        for (n,(id,_)) in plan.rows.iter_mut().enumerate(){*id=n+1;}
    }
    Ok(touched)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_edits_are_unique_and_nonempty(){
        assert_eq!(replace_once("先测图 1，后测图 2。","后测图 2","再看图 3",1).unwrap(),"先测图 1，再看图 3。");
        for (text,old,new) in [("aaaa","aa","x"),("半半","半","个"),("甲","乙","丙"),
                ("甲","甲",""),("甲"," ","丙"),("甲","甲","甲")] {
            assert!(replace_once(text,old,new,1).is_err());
        }
    }

    #[test]
    fn excerpt_requires_evidence_and_never_clips_headers(){
        let mut row=PlanRow{role:Some("reference".into()),src:format!("[9] A. Doe, {} 2021.","study ".repeat(18)),..Default::default()};
        assert!(can_shorten(&row));
        assert!(excerpt(&row).starts_with("[9] A. Doe,"));
        assert!(excerpt(&row).contains("2021"));
        row.role=Some("cell".into());
        assert!(!can_shorten(&row));
        row.role=None;
        assert!(!can_shorten(&row));
        row.role=Some("reference".into());
        row.src="No clear numerical citation anchor. ".repeat(4);
        assert!(!can_shorten(&row));
    }

    #[test]
    fn manual_budget_and_scope_take_priority(){
        let mut a=Args::default();
        assert_eq!(budget(&a,50),(6000,false));
        a.brief=true;
        assert_eq!(budget(&a,5),(6000,false));
        assert_eq!(budget(&a,21),(LONG_BRIEF_CHAR_LIMIT,true));
        a.limit=800;
        assert_eq!(budget(&a,21),(800,true));
        a.limit=0;
        a.entries=Some("2,7".into());
        assert_eq!(budget(&a,40),(6000,false));
        assert!(entry_json_bytes(1600, "[1] Smith et al.…2023…", "reference", "") > 35);
    }

    #[test]
    fn only_a_contiguous_reference_tail_may_be_suggested(){
        let mut plan=Plan{meta:Default::default(),rows:vec![]};
        let push=|p:&mut Plan,role:&str|{
            let src=match role {"body"=>"References","number"=>"42",_=>"[1] J. Smith, A study. 2023."};
            p.rows.push((p.rows.len()+1, PlanRow{role:Some(role.to_owned()),src:src.into(),..Default::default()}))
        };
        push(&mut plan,"body");
        for _ in 0..32 {push(&mut plan,"reference");}
        push(&mut plan,"number");
        assert_eq!(reference_tail(&plan),Some(2));
        plan.rows[0].1.src="For further references".into();
        assert_eq!(reference_tail(&plan),None);
        plan.rows[0].1.src="References".into();
        plan.rows[3].1.src="ordinary body text".into();
        assert_eq!(reference_tail(&plan),None);
        plan.rows[3].1.src="[3] J. Doe, Research, 2022.".into();
        push(&mut plan,"body");
        assert_eq!(reference_tail(&plan),None);
        assert!(plan.rows.iter().all(|(_,r)| state(r)=="pending"));
        assert!(reference_excerpt("Smith et al. A test on ranked data, 2021. More words.").contains("2021"));
    }
}

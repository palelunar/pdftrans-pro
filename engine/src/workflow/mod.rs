//! PDFTrans Pro single-plan CLI. Keep the low-level page tools available.
use crate::{extract,load,load_with_password,locate::{self,Plan,PlanRow},sha,trace};
use anyhow::{Result,bail,ensure,Context};
use serde_json::{json,Value};
use std::{collections::BTreeSet,fs,io::Write,path::{Path,PathBuf}};
use std::ffi::OsString;
mod batch;
mod build;
mod edit;
mod files;
pub(crate) use files::atomic;
mod review;

#[derive(Default)]
struct Args {
    src: PathBuf, out: Option<PathBuf>, plan: PathBuf,
    op:String, pages:Option<String>,entries:Option<String>,limit:usize, params:Vec<String>,
    password: Option<String>,
    action_file:PathBuf,
    complete:bool, brief:bool, pending:bool, overlay:bool,
}

fn suffix(path:&Path, tail:&str)->PathBuf {
    let mut name=path.as_os_str().to_owned(); name.push(tail);name.into()
}
impl Args {
    fn parse(input:&[OsString])->Result<Self>{
        let mut opts=Self::default();
        let mut it=input.iter();
        if input[0]=="verify" {opts.op="verify".into();it.next();}
        opts.src=it.next().context("expected source.pdf")?.into();
        opts.plan=suffix(&opts.src,".pdftrans").join("plan.jsonl");
        while let Some(raw)=it.next(){
            let s=raw.to_str().unwrap_or("");
            let mut take=||it.next().with_context(||format!("{s}: missing value"));
            let text=|v:&OsString|v.to_str().map(str::to_owned)
                .with_context(||format!("{s}: text argument is not UTF-8"));
            match s{
                "--plan-file"=>opts.plan=take()?.into(),
                "--password"=>opts.password=Some(text(take()?)?),
                "--limit"=>{opts.limit=text(take()?)?.parse()?;ensure!(opts.limit>0,"limit must be positive");},
                "--pages"=>opts.pages=Some(text(take()?)?),
                "--entries"=>opts.entries=Some(text(take()?)?),
                "--brief"=>opts.brief=true,
                "--complete"=>opts.complete=true,
                "--pending"=>opts.pending=true,
                "--overlay"=>opts.overlay=true,
                "--plan"|"--batch"|"--apply"|"--cells"|"--merge"|"--show"|"--list"|"--preview"|"--import"=>{
                    ensure!(opts.op.is_empty(),"conflicting operations");
                    opts.op=s[2..].into();
                    match s {
                        "--cells"|"--merge"|"--show"=>for _ in 0..2{opts.params.push(text(take()?)?);},
                        "--apply"|"--import"=>opts.action_file=take()?.into(),
                        "--preview" if it.clone().next().and_then(|v|v.to_str()).is_some_and(|v|!v.starts_with('-'))=>{
                            opts.pages=Some(text(it.next().unwrap())?);
                        }
                        _=>{}
                    }
                }
                flag if flag.starts_with('-')=>bail!("unknown flag {flag}"),
                _=>ensure!(opts.out.replace(raw.into()).is_none(),"unexpected argument {s}"),
            }
        }
        if opts.op.is_empty() {opts.op="build".into()}
        ensure!(!opts.complete || opts.op=="verify","--complete requires verify");
        ensure!(!opts.overlay || opts.op=="build","--overlay requires build");
        ensure!(opts.pages.is_none() || matches!(opts.op.as_str(),"batch"|"list"|"verify"|"preview"),"--pages not supported in this mode");
        ensure!(opts.entries.is_none() || matches!(opts.op.as_str(),"batch"|"preview"|"list"),"--entries not supported in this mode");
        if matches!(opts.op.as_str(),"verify"|"build"){ensure!(opts.out.is_some(),"expected output.pdf");}
        files::check_paths(&opts)?;
        Ok(opts)
    }
    fn effective_password(&self) -> Option<String> {
        self.password
            .clone()
            .or_else(|| std::env::var("PDFTRANS_PASSWORD").ok().filter(|s| !s.is_empty()))
    }
}

fn lexical_clean(path: PathBuf) -> PathBuf {
    use std::path::Component;
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    out.push(comp);
                }
            }
            other => out.push(other),
        }
    }
    out
}

fn same_path(a:&Path,b:&Path)->Result<bool>{
    if a.is_file() && b.is_file() && files::same_file(a,b)? {return Ok(true)}
    let normalize=|p:&Path|->Result<PathBuf>{
        if p.exists(){Ok(p.canonicalize()?)}
        else if let Some(parent)=p.parent().filter(|p|p.is_dir()){
            Ok(parent.canonicalize()?.join(p.file_name().context("file name missing")?))
        }else{Ok(lexical_clean(std::path::absolute(p)?))}
    };
    #[cfg(target_os = "windows")]
    {
        let key=|p:&Path|->Result<String>{
            Ok(normalize(p)?.to_string_lossy().trim_start_matches(r"\\?\").to_lowercase())
        };
        Ok(key(a)?==key(b)?)
    }
    #[cfg(not(target_os = "windows"))]
    {
        Ok(normalize(a)?==normalize(b)?)
    }
}

fn select(spec:Option<&str>,max:usize)->Result<BTreeSet<usize>>{
    let Some(spec)=spec else {return Ok((1..=max).collect())};
    let mut ids=BTreeSet::new();
    for part in spec.split(','){
        let (a,b)=part.trim().split_once('-').unwrap_or((part,part));
        let (a,b):(usize,usize)=(a.trim().parse()?,b.trim().parse()?);
        ensure!(a>0 && a<=b && b<=max,"invalid range {part}, expected 1..{max}");
        for id in a..=b {ensure!(ids.insert(id),"duplicate entry #{id}");}
    }
    Ok(ids)
}

fn state(r:&PlanRow)->&str{
    if !r.dst.trim().is_empty() {"filled"} else {r.status.as_deref().unwrap_or("pending")}
}

fn coverage(plan:&Plan,pages:&BTreeSet<usize>)->Value{
    let mut v=json!({"filled":0,"pending":0,"skip":0,"fallback":0});
    for (_,r) in &plan.rows{
        if pages.contains(&(r.p as usize)){
            let k=state(r);
            v[k]=json!(v[k].as_u64().unwrap_or(0)+1);
        }
    }
    v
}

fn checked_plan(data:&[u8],source:&str,n:usize)->Result<Plan>{
    let plan=locate::load_plan(std::str::from_utf8(data)?,source)?;
    ensure!(plan.meta.engine.as_deref()==Some(extract::ENGINE),
            "legacy plan: use --import OLD.jsonl with a fresh --plan-file; originals are read-only");
    for (id,r) in &plan.rows{
        ensure!((1..=n).contains(&(r.p as usize)), "页码无效 #{id}");
        ensure!(matches!(r.status.as_deref(),None|Some("skip"|"fallback")) &&
          (r.status.is_none() || r.dst.trim().is_empty()),"conflicting status #{id}");
        ensure!(state(r)!="fallback" || r.reason.as_ref().is_some_and(|s|!s.trim().is_empty()),"empty fallback reason #{id}");
        ensure!(matches!(r.kind.as_str(),"PARA"|"RECT"|"SPAN"),"unknown type #{id}");
        ensure!(r.size.is_none_or(|v|v>0.0 && v<2000.) && r.lineheight.is_none_or(|v|(1.0..=2.0).contains(&v)) &&
                matches!(r.align.as_deref(),None|Some("left"|"center"|"right")),"invalid style #{id}");
    }
    Ok(plan)
}

fn encode(plan:&Plan)->Result<Vec<u8>>{
    let mut data=serde_json::to_vec(&plan.meta)?;
    data.push(b'\n');
    for (_,row) in &plan.rows{serde_json::to_writer(&mut data,row)?; data.push(b'\n');}
    Ok(data)
}

fn save(path:&Path,plan:&Plan,previous:Option<&[u8]>)->Result<()> {
    if let Some(dir)=path.parent(){fs::create_dir_all(dir)?;}
    let lock=suffix(path,".lock");
    let locked=files::create_private(&lock).context("plan locked, check for concurrent writes")?;
    let result=(||->Result<()>{
        if let Some(prev)=previous{
            ensure!(fs::read(path)?==prev,"plan changed, fetch a new batch");
            files::private_backup(&suffix(path,".bak"),prev)?;
        }else{ensure!(!path.exists(),"existing plan will not be overwritten");}
        atomic(path,&encode(plan)?)
    })();
    drop(locked);
    fs::remove_file(lock)?;
    result
}

fn print_textless(pages:&[usize]) {
    if !pages.is_empty() {
        let list=pages.iter().map(usize::to_string).collect::<Vec<_>>().join(",");
        println!("第 {list} 页没有可提取的文字，按原页保留。图片内的文字未做 OCR 或翻译。");
    }
}

pub fn run(input:&[OsString])->Result<()> {
    if matches!(input[0].to_str(),Some("--help"|"-h")){
        println!("pdftrans-pro SOURCE.pdf --plan | --batch [--brief] | --apply - | OUTPUT.pdf\npdftrans-pro verify SOURCE.pdf OUTPUT.pdf --complete\nOther: --plan-file FILE --password PW --pages 1-3 --entries 1,4 --limit CHARS (6000, or 8500 in --brief for >20 selected pages) --show P B --merge P A-B --cells P B --preview --entries ID --import LEGACY");
        return Ok(());
    }
    let a=Args::parse(input)?;
    let src=fs::read(&a.src).with_context(||format!("cannot read source {:?}",a.src))?;
    let digest=sha(&src);
    let pw = a.effective_password();
    let mut doc=load_with_password(&src, pw.as_deref())?;
    if !matches!(a.op.as_str(),"batch"|"list"|"apply") {
        trace::join_split_contents(&mut doc,None)?;
    }
    if pw.is_some() && matches!(a.op.as_str(),"plan" | "build" | "preview" | "import") {
        eprintln!("输出的计划、预览和译本不保留原 PDF 的密码保护，请妥善保存。");
    }
    let count=doc.get_pages().len();
    let pages=select(a.pages.as_deref(),count)?;
    if a.op=="verify" {return build::verify(&a,&doc,&digest,&pages)}
    if a.op=="preview" && a.entries.is_none(){
        if let Some(output)=&a.out {
            let raw=fs::read(&a.plan)?;
            checked_plan(&raw,&digest,count)?;
            let data=edit::checked_output(output,&digest,&raw)?;
            return edit::preview_pages(&a,&data,&pages);
        }
        let rsrc = if pw.is_some() {
            let mut b = Vec::new();
            doc.clone().save_to(&mut b)?;
            b
        } else {
            src
        };
        return edit::preview_pages(&a,&rsrc,&pages);
    }
    if a.op=="import" {return edit::import(&a,&doc,&digest)}
    if a.op=="plan" && !a.plan.exists(){
        let generated=extract::plan(&doc,&digest)?;
        save(&a.plan,&generated,None)?;
        println!("新建 {} 页 {} 项",count,generated.rows.len());
        let present:BTreeSet<_>=generated.rows.iter().map(|(_,r)|r.p as usize).collect();
        print_textless(&pages.difference(&present).copied().collect::<Vec<_>>());
        return Ok(())
    }
    let bytes=fs::read(&a.plan).with_context(||format!("missing {}, use --plan",a.plan.display()))?;
    let mut plan=checked_plan(&bytes,&digest,count)?;
    match a.op.as_str(){
        "plan"=>println!("保留已有计划 {} 项",plan.rows.len()),
        "batch"|"list"=>batch::read(&a,&plan,&bytes,&pages)?,
        "apply"=>{
            let ids=batch::apply(&a,&mut plan,&bytes,&mut doc)?;
            let notes=review::collect(&doc,&plan,&pages,Some(&ids))?;
            save(&a.plan,&plan,Some(&bytes))?;
            let mut summary=coverage(&plan,&pages);
            if !notes.is_empty(){summary["review"]=json!(notes);}
            println!("{}",summary);
        }
        "cells"|"merge"|"show"=>{edit::modify(&a,&mut plan,&doc)?;
            if a.op!="show"{save(&a.plan,&plan,Some(&bytes))?;println!("{} 项，请重新取批次",plan.rows.len());}}
        "preview"=>{
            let rsrc = if pw.is_some() {
                let mut b = Vec::new();
                doc.clone().save_to(&mut b)?;
                b
            } else {
                src
            };
            edit::preview(&a,&plan,&doc,&rsrc,&bytes)?;
        }
        "build"=>{drop(src);build::build(&a,doc,&plan,&bytes)?;}
        _=>bail!("unknown command"),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn path_arguments_are_not_lossy() {
        #[cfg(windows)]
        let raw={
            use std::os::windows::ffi::OsStringExt;
            OsString::from_wide(&[0x61,0xd800])
        };
        #[cfg(unix)]
        let raw={
            use std::os::unix::ffi::OsStringExt;
            OsString::from_vec(vec![b'a',0xff])
        };
        let src=suffix(Path::new(&raw),".pdf");
        let out=suffix(Path::new(&raw),"-out.pdf");
        let plan=suffix(Path::new(&raw),".jsonl");
        let action=suffix(Path::new(&raw),".json");
        let args=Args::parse(&[src.clone().into(),out.clone().into(),"--plan-file".into(),plan.clone().into()]).unwrap();
        assert_eq!((args.src,args.out,args.plan),(src.clone(),Some(out),plan));
        let args=Args::parse(&[src.into(),"--apply".into(),action.clone().into()]).unwrap();
        assert_eq!(args.action_file,action);
    }

    #[test]
    fn same_path_respects_platform_case_sensitivity() {
        let base = std::env::temp_dir().join(format!("pdftrace_path_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();
        let lower = base.join("paper.pdf");
        let upper = base.join("Paper.pdf");
        let dotted = base.join(".").join("paper.pdf");
        assert!(same_path(&lower, &dotted).unwrap());
        #[cfg(target_os = "windows")]
        assert!(same_path(&lower, &upper).unwrap());
        #[cfg(not(target_os = "windows"))]
        assert!(!same_path(&lower, &upper).unwrap());
        let _ = fs::remove_dir_all(&base);
    }
}

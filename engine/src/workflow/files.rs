//! All workflow writes use same-directory staging. Never truncate a caller's path.
use super::*;
use std::fs::{File, OpenOptions};
use std::io::ErrorKind;

#[cfg(unix)]
pub(super) fn same_file(a: &Path, b: &Path) -> Result<bool> {
    use std::os::unix::fs::MetadataExt;
    let (a,b)=(fs::metadata(a)?,fs::metadata(b)?);
    Ok((a.dev(),a.ino())==(b.dev(),b.ino()))
}

#[cfg(windows)]
pub(super) fn same_file(a: &Path, b: &Path) -> Result<bool> {
    use std::os::windows::io::{AsRawHandle, RawHandle};
    #[link(name="kernel32")]
    unsafe extern "system" {
        fn GetFileInformationByHandle(h: RawHandle, info: *mut [u32;13]) -> i32;
    }
    fn key(p:&Path)->Result<(u32,u32,u32)> {
        let f=File::open(p)?;
        // BY_HANDLE_FILE_INFORMATION consists of 13 DWORDs, including the
        // volume serial number and the two halves of the file index.
        let mut info=[0u32;13];
        if unsafe {GetFileInformationByHandle(f.as_raw_handle(),&mut info)}==0 {
            return Err(std::io::Error::last_os_error().into())
        }
        Ok((info[7],info[11],info[12]))
    }
    Ok(key(a)?==key(b)?)
}

fn distinct(paths:&[PathBuf])->Result<()> {
    for (i,p) in paths.iter().enumerate() {
        for other in &paths[..i] {
            ensure!(!same_path(p,other)?, "path conflict: {} and {} must differ",p.display(),other.display());
        }
    }
    Ok(())
}

fn paths(a:&Args)->Vec<PathBuf> {
    let mut v=vec![a.src.clone(),a.plan.clone(),suffix(&a.plan,".bak"),suffix(&a.plan,".lock")];
    if let Some(out)=&a.out {
        v.extend([out.clone(),suffix(out,".report.json"),suffix(out,".failed.json"),suffix(out,".lock"),suffix(out,".rollback")]);
    }
    if a.op=="import" || (a.op=="apply" && a.action_file!=Path::new("-")) {
        v.push(a.action_file.clone());
    }
    v
}

pub(super) fn check_paths(a:&Args)->Result<()> {distinct(&paths(a))}

pub(super) fn check_preview(a:&Args,target:&Path)->Result<()> {
    let mut v=paths(a);
    v.push(target.into());
    distinct(&v)
}

pub(super) fn create_private(path:&Path)->std::io::Result<File> {
    let mut opts=OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)] {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    opts.open(path)
}

struct Staged(PathBuf);
impl Drop for Staged {
    fn drop(&mut self) {let _=fs::remove_file(&self.0);}
}

fn stage(path:&Path,bytes:&[u8],private:bool)->Result<Staged> {
    if let Some(dir)=path.parent(){fs::create_dir_all(dir)?;}
    let prior=match fs::symlink_metadata(path) {
        Ok(meta)=>{
            ensure!(meta.is_file(),"refusing non-regular file or symlink {}",path.display());
            Some(meta)
        }
        Err(e) if e.kind()==ErrorKind::NotFound=>None,
        Err(e)=>return Err(e.into()),
    };
    let tmp=suffix(path,&format!(".{}.tmp",std::process::id()));
    let mut f=create_private(&tmp)?;
    let stage=Staged(tmp);
    f.write_all(bytes)?;
    #[cfg(unix)] if let Some(meta)=prior {
        use std::os::unix::fs::PermissionsExt;
        let mode=meta.permissions().mode() & if private {0o600}else{0o777};
        f.set_permissions(fs::Permissions::from_mode(mode))?;
    }
    #[cfg(not(unix))] let _=(prior,private);
    f.sync_all()?;
    Ok(stage)
}

fn install(path:&Path,bytes:&[u8],private:bool)->Result<()> {
    let tmp=stage(path,bytes,private)?;
    fs::rename(&tmp.0,path).with_context(||format!("could not replace {}",path.display()))
}
pub(crate) fn atomic(path:&Path,bytes:&[u8])->Result<()> {install(path,bytes,false)}
pub(super) fn private_backup(path:&Path,bytes:&[u8])->Result<()> {install(path,bytes,true)}

pub(super) struct OutputLock(PathBuf,Option<File>);
impl OutputLock {
    pub(super) fn acquire(dst:&Path)->Result<Self>{
        let path=suffix(dst,".lock");
        if let Some(dir)=path.parent(){fs::create_dir_all(dir)?;}
        let f=create_private(&path).context("output locked, check concurrent writes")?;
        Ok(Self(path,Some(f)))
    }
}
impl Drop for OutputLock {
    fn drop(&mut self) {drop(self.1.take());let _=fs::remove_file(&self.0);}
}

pub(super) fn commit_pair(dst:&Path,data:&[u8],report:&Path,details:&[u8])->Result<()> {
    let _lock=OutputLock::acquire(dst)?;
    let pdf=stage(dst,data,false)?;
    let json=stage(report,details,false)?;
    replace_pair(dst,&pdf.0,report,&json.0)
}

// Keep the old inode until the second rename commits. If the OS refuses
// rollback too, preserve the recovery file and include its path in the error.
fn replace_pair(dst:&Path,pdf:&Path,report:&Path,json:&Path)->Result<()> {
    let old=suffix(dst,".rollback");
    ensure!(!old.try_exists()?,"previous interrupted commit, check {}",old.display());
    let had=dst.try_exists()?;
    if had {fs::hard_link(dst,&old).context("could not reserve previous output")?;}
    if let Err(e)=fs::rename(pdf,dst) {
        if had {let _=fs::remove_file(&old);}
        return Err(e.into())
    }
    if let Err(e)=fs::rename(json,report) {
        let restored=if had {fs::rename(&old,dst)} else {fs::remove_file(dst)};
        restored.with_context(||format!("report commit failed ({e}), rollback failed, check {}",old.display()))?;
        return Err(e.into())
    }
    if had {fs::remove_file(old).context("pair committed but recovery file remains")?;}
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rollback_after_first_rename()->Result<()> {
        let dir=std::env::temp_dir().join(format!("pdftrans-rollback-{}",std::process::id()));
        fs::create_dir(&dir)?;
        let dst=dir.join("output");
        let rep=dir.join("report");
        fs::write(&rep,b"old report")?;
        for had in [false,true] {
            if had {fs::write(&dst,b"old pdf")?;}
            let tmp=stage(&dst,b"new pdf",false)?;
            assert!(replace_pair(&dst,&tmp.0,&rep,&dir.join("missing")).is_err());
            assert_eq!(fs::read(&rep)?,b"old report");
            assert_eq!(dst.exists(),had);
            if had {assert_eq!(fs::read(&dst)?,b"old pdf");}
        }
        fs::remove_file(rep)?;
        fs::remove_file(dst)?;
        fs::remove_dir(dir)?;
        Ok(())
    }
}

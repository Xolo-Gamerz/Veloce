// Opt-in release updater. No background network polling, no silent execution.
use super::{State,Studio};
use slint::ComponentHandle;
use sha2::{Digest,Sha256};
use std::{cell::RefCell,rc::Rc,io::{Read,Write},path::{Path,PathBuf},sync::mpsc,time::Duration};
const REPO: &str = "https://github.com/Xolo-Gamerz/Veloce";
const API: &str = "https://api.github.com/repos/Xolo-Gamerz/Veloce/releases/latest";
const INSTALLER: &str = "VeloceSetup.exe";
const MAX_INSTALLER: u64 = 128*1024*1024;
const VERSION: &str = match option_env!("VELOCE_RELEASE_VERSION") { Some(v)=>v, None=>env!("CARGO_PKG_VERSION") };

#[derive(Clone)]
struct Release { version: String, url: String, digest: String, size: u64 }
fn version(v:&str)->Option<(u16,u16,u16)> {
    let mut p=v.split('.');
    let parsed=(p.next()?.parse().ok()?,p.next()?.parse().ok()?,p.next()?.parse().ok()?);
    p.next().is_none().then_some(parsed)
}
fn parse_release(v:&serde_json::Value,current:&str)->Result<Option<Release>,String> {
    if v["draft"].as_bool()!=Some(false) || v["prerelease"].as_bool()!=Some(false) { return Err("Not a stable release".into()); }
    let tag=v["tag_name"].as_str().ok_or("Missing release tag")?;
    let name=tag.strip_prefix('v').ok_or("Invalid tag")?;
    let remote=version(name).ok_or("Invalid release version")?;
    if remote<=version(current).ok_or("Invalid installed version")? { return Ok(None); }
    let expected=format!("{REPO}/releases/download/{tag}/{INSTALLER}");
    let a=v["assets"].as_array().and_then(|items|items.iter().find(|x|x["name"].as_str()==Some(INSTALLER))).ok_or("Release does not have a Windows installer")?;
    if a["browser_download_url"].as_str()!=Some(expected.as_str()) { return Err("Unexpected installer URL".into()); }
    let size=a["size"].as_u64().filter(|s|*s>0&&*s<=MAX_INSTALLER).ok_or("Invalid installer size")?;
    let digest=a["digest"].as_str().and_then(|d|d.strip_prefix("sha256:")).filter(|d|d.len()==64&&d.bytes().all(|c|c.is_ascii_hexdigit())).ok_or("Release has no SHA-256 digest")?;
    Ok(Some(Release{version:name.into(),url:expected,digest:digest.to_ascii_lowercase(),size}))
}
fn client(timeout:u64)->Result<reqwest::blocking::Client,String> {
    reqwest::blocking::Client::builder().user_agent("Veloce-update")
      .connect_timeout(Duration::from_secs(5)).timeout(Duration::from_secs(timeout))
      .redirect(reqwest::redirect::Policy::custom(|a|{
          if a.previous().len()>=4 || a.url().scheme()!="https" || !matches!(a.url().host_str(),Some("github.com"|"api.github.com"|"release-assets.githubusercontent.com"|"objects.githubusercontent.com")) { a.stop() } else { a.follow() }
      })).build().map_err(|e|e.to_string())
}
fn check()->Result<Option<Release>,String> {
    let response=client(12)?.get(API).send().map_err(|e|e.to_string())?;
    if response.status()==reqwest::StatusCode::NOT_FOUND { return Ok(None); }
    let response=response.error_for_status().map_err(|e|e.to_string())?;
    let mut bytes=Vec::new();
    response.take(512*1024+1).read_to_end(&mut bytes).map_err(|e|e.to_string())?;
    if bytes.len()>512*1024 { return Err("Release response too large".into()); }
    parse_release(&serde_json::from_slice(&bytes).map_err(|e|e.to_string())?,VERSION)
}
fn verify(path:&Path,r:&Release)->Result<(),String> {
    let mut f=std::fs::File::open(path).map_err(|e|e.to_string())?;
    if f.metadata().map_err(|e|e.to_string())?.len()!=r.size { return Err("Installer size mismatch".into()); }
    let mut h=Sha256::new();
    let mut buf=[0;32768];
    loop { let n=f.read(&mut buf).map_err(|e|e.to_string())?; if n==0 {break;} h.update(&buf[..n]); }
    if format!("{:x}",h.finalize())!=r.digest { return Err("Installer checksum mismatch".into()); }
    Ok(())
}
fn download(r:&Release)->Result<PathBuf,String> {
    let dir=PathBuf::from(std::env::var_os("LOCALAPPDATA").ok_or("Missing app data directory")?).join("Veloce").join("updates");
    std::fs::create_dir_all(&dir).map_err(|e|e.to_string())?;
    let path=dir.join(format!("VeloceSetup-{}.exe",r.version));
    let part=path.with_extension("part");
    let result=(||{
        let mut response=client(150)?.get(&r.url).send().map_err(|e|e.to_string())?.error_for_status().map_err(|e|e.to_string())?;
        if response.content_length().is_some_and(|size|size!=r.size) { return Err("Incorrect download length".into()); }
        let mut f=std::fs::File::create(&part).map_err(|e|e.to_string())?;
        let n=std::io::copy(&mut response.by_ref().take(r.size+1),&mut f).map_err(|e|e.to_string())?;
        if n!=r.size {return Err("Incomplete or oversized installer".into());}
        f.flush().map_err(|e|e.to_string())?;
        drop(f);
        verify(&part,r)?;
        if path.exists(){std::fs::remove_file(&path).map_err(|e|e.to_string())?;}
        std::fs::rename(&part,&path).map_err(|e|e.to_string())?;
        Ok(path)
    })();
    if result.is_err(){let _=std::fs::remove_file(&part);}
    result
}
enum Event { Checked(Result<Option<Release>,String>), Downloaded(Result<PathBuf,String>), Verified(Result<PathBuf,String>) }
#[derive(Default)]
pub(super) struct Updater { release: Option<Release>, ready: Option<PathBuf>, job: Option<mpsc::Receiver<Event>> }
impl Updater {
    fn submit(&mut self, work:impl FnOnce()->Event+Send+'static) {
        let (tx,rx)=mpsc::sync_channel(1);
        self.job=Some(rx);
        std::thread::spawn(move||{let _=tx.send(work());});
    }
    pub(super) fn poll(&mut self,ui:&Studio) {
        let event=match self.job.as_ref().map(|r|r.try_recv()){
            Some(Ok(v))=>v,
            Some(Err(mpsc::TryRecvError::Disconnected))=>{self.job=None;ui.set_update_stage(0);ui.set_update_status("Update worker stopped.".into());return;}
            _=>return
        };
        self.job=None;
        match event {
            Event::Checked(Ok(Some(r)))=>{ui.set_update_status(format!("Version {} is available. Download the verified Windows setup.",r.version).into()); self.release=Some(r);ui.set_update_stage(2);}
            Event::Checked(Ok(None))=>{ui.set_update_status("No newer stable installer found.".into());ui.set_update_stage(0);}
            Event::Downloaded(Ok(path))=>{self.ready=Some(path);ui.set_update_status("Download verified. Run the installer to update Veloce; your library stays intact.".into());ui.set_update_stage(4);}
            Event::Verified(Ok(path))=>{
                match std::process::Command::new(path).spawn() {
                    Ok(_)=>{let _=slint::quit_event_loop();}
                    Err(e)=>{ui.set_update_status(format!("Could not start setup: {e}").into());ui.set_update_stage(4);}
                }
            }
            Event::Checked(Err(e))|Event::Downloaded(Err(e))|Event::Verified(Err(e))=>{ui.set_update_status(format!("Update unavailable: {}",e.chars().take(180).collect::<String>()).into());ui.set_update_stage(0);}
        }
    }
}
pub(super) fn bind(ui:&Studio,state:&Rc<RefCell<State>>)->Rc<RefCell<Updater>>{
    let updates=Rc::new(RefCell::new(Updater::default()));
    ui.set_app_version(VERSION.into());
    { let weak=ui.as_weak();let u=updates.clone();ui.on_check_update(move||{
        if let Some(w)=weak.upgrade(){let mut u=u.borrow_mut();if u.job.is_some(){return;}u.release=None;u.ready=None;w.set_update_stage(1);w.set_update_status("Checking stable releases…".into());u.submit(||Event::Checked(check()));}
    });}
    { let weak=ui.as_weak();let u=updates.clone();ui.on_download_update(move||{
        if let Some(w)=weak.upgrade(){let mut u=u.borrow_mut();if u.job.is_some(){return;}if let Some(r)=u.release.clone(){w.set_update_stage(3);w.set_update_status("Downloading and verifying setup…".into());u.submit(move||Event::Downloaded(download(&r)));}}
    });}
    { let weak=ui.as_weak();let u=updates.clone();let s=state.clone();ui.on_launch_update(move||{
        if let Some(w)=weak.upgrade(){let mut u=u.borrow_mut();if u.job.is_some(){return;}if let (Some(r),Some(path))=(u.release.clone(),u.ready.clone()){
            let mut s=s.borrow_mut();
            if let Err(e)=s.checkpoint().and_then(|_|s.save_library()){w.set_update_status(format!("Could not save library: {e}").into());return;}
            w.set_update_stage(3);w.set_update_status("Verifying installer before launch…".into());u.submit(move||Event::Verified(verify(&path,&r).map(|_|path)));
        }}
    });}
    updates
}
pub(super) fn smoke()->crate::Result<()> {
    let mut value=serde_json::json!({"tag_name":"v1.2.3","draft":false,"prerelease":false,"assets":[{"name":INSTALLER,"browser_download_url":format!("{REPO}/releases/download/v1.2.3/{INSTALLER}"),"size":3,"digest":format!("sha256:{:x}",Sha256::digest(b"abc"))}]});
    let r=parse_release(&value,"0.1.0")?.unwrap();
    assert!(parse_release(&value,"1.2.3")?.is_none());
    value["assets"][0]["browser_download_url"]="https://example.com/setup.exe".into();
    assert!(parse_release(&value,"0.1.0").is_err());
    let path=std::env::temp_dir().join(format!("veloce-updater-test-{}",std::process::id()));
    std::fs::write(&path,b"abc")?;assert!(verify(&path,&r).is_ok());
    std::fs::write(&path,b"bad")?;assert!(verify(&path,&r).is_err());std::fs::remove_file(path)?;
    println!("sidecar_update_validation=PASS");
    Ok(())
}

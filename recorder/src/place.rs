//! Where recordings go: the volumes of the NAS, the folder of each camera, and moving old recordings after it.
use crate::{config::{Camera, Config}, store::{self, disk, Seg}, App};
use serde_json::{json, Value};
use std::{collections::HashSet, fs, io::{Read, Write}, os::unix::fs::MetadataExt, path::{Component, Path, PathBuf}, sync::Arc, time::{Duration, Instant}};

const GB: u64 = 1 << 30;

pub struct Volume { pub at: PathBuf, /// A USB partition is one shared folder by itself; elsewhere the shared folders lie inside.
    pub usb: bool }

/// Mounted local volumes. NS_VOLUMES (a:b:c) replaces them for tests.
pub fn volumes() -> Vec<Volume> {
    if let Ok(v) = std::env::var("NS_VOLUMES") { return v.split(':').filter(|p| Path::new(p).is_dir()).map(|p| Volume { at: p.into(), usb: false }).collect() }
    let mut v = mounted(&fs::read_to_string("/proc/mounts").unwrap_or_default());
    v.sort_by(|a, b| (a.usb, a.at.as_os_str().len(), &a.at).cmp(&(b.usb, b.at.as_os_str().len(), &b.at)));
    v.dedup_by(|a, b| a.at == b.at);
    v
}
fn mounted(table: &str) -> Vec<Volume> {
    table.lines().filter_map(|l| {
        let mut w = l.split(' ').skip(1);
        let (at, kind) = (w.next()?, w.next()?);
        if ["nfs", "nfs4", "cifs", "smb3"].contains(&kind) || kind.starts_with("fuse") { return None }
        let (top, rest) = at.strip_prefix("/volume")?.split_once('/').map_or((at.strip_prefix("/volume")?, None), |(a, b)| (a, Some(b)));
        let digits = |s: &str| !s.is_empty() && s.bytes().all(|c| c.is_ascii_digit());
        match rest {
            None if digits(top) => Some(Volume { at: at.into(), usb: false }),
            Some(r) if !r.contains('/') && ["USB", "SATA"].iter().any(|k| top.strip_prefix(k).is_some_and(digits)) => Some(Volume { at: at.into(), usb: true }),
            _ => None,
        }
    }).collect()
}
fn volume_of<'a>(v: &'a [Volume], p: &Path) -> Option<&'a Volume> { v.iter().filter(|v| p.starts_with(&v.at)).max_by_key(|v| v.at.as_os_str().len()) }

/// Space that stays free: what the user asked for, or a tenth of a volume too small for that.
fn keep(total: u64, min_free_gb: u64) -> u64 { let k = min_free_gb * GB; if k > total / 2 { total / 10 } else { k } }

impl App {
    /// The folder chosen for a camera.
    pub fn chosen(&self, c: &Config, cam: &Camera) -> PathBuf {
        match (cam.dir.as_str(), c.dir.as_str()) { ("", "") => self.rec.clone(), ("", d) | (d, _) => d.into() }
    }
    /// The folder to record in now: the package's own one while the chosen one is away.
    pub fn place(&self, c: &Config, cam: &Camera) -> PathBuf {
        let p = self.chosen(c, cam);
        if self.away.lock().unwrap().contains(&p) { self.rec.clone() } else { p }
    }
    /// Every folder that may hold recordings.
    pub fn roots(&self, c: &Config) -> Vec<PathBuf> {
        let mut v = vec![self.rec.clone()];
        for d in c.roots.iter().chain([&c.dir]).chain(c.cameras.iter().map(|c| &c.dir)) { if !d.is_empty() && !v.iter().any(|x| x == Path::new(d)) { v.push(d.into()) } }
        v
    }
    pub fn roots_up(&self, c: &Config) -> Vec<PathBuf> { let a = self.away.lock().unwrap(); self.roots(c).into_iter().filter(|r| !a.contains(r)).collect() }
}

/// Can we write there? A volume that is not mounted never counts, so nothing lands on the system partition.
fn writable(vols: &[Volume], p: &Path) -> std::io::Result<()> {
    if p.to_string_lossy().starts_with("/volume") { volume_of(vols, p).ok_or(std::io::ErrorKind::NotFound)?; }
    fs::create_dir_all(p)?;
    let f = p.join(".nextsurv-test");
    fs::File::create(&f)?;
    fs::remove_file(&f)
}

/// Check a folder the user typed, make it, and return its real path.
pub fn accept(raw: &str) -> Result<String, &'static str> {
    let raw = raw.trim().trim_end_matches('/');
    if raw.is_empty() { return Ok(String::new()) }
    let p = Path::new(raw);
    // the recorder reads % as the start of a placeholder; names with @ and # belong to DSM
    if raw.len() > 300 || !p.is_absolute() || raw.chars().any(|c| c.is_control() || c == '%') || raw.contains("/./") || raw.contains("//")
        || p.components().any(|c| match c { Component::RootDir => false, Component::Normal(n) => n.to_string_lossy().starts_with(['@', '#']), _ => true }) { return Err("bad_dir") }
    let vols = volumes();
    let v = volume_of(&vols, p).ok_or("bad_dir")?;
    let inner = p.strip_prefix(&v.at).unwrap();
    if !v.usb { let share = inner.components().next().ok_or("bad_dir")?; if !v.at.join(share).is_dir() { return Err("bad_dir") } }
    writable(&vols, p).map_err(|e| { println!("cannot use {}: {e}", p.display()); if e.kind() == std::io::ErrorKind::NotFound { "bad_dir" } else { "no_write" } })?;
    let real = fs::canonicalize(p).map_err(|_| "bad_dir")?;
    if !real.starts_with(&v.at) { return Err("bad_dir") }
    real.into_os_string().into_string().map_err(|_| "bad_dir")
}

/// Look which folders are there. Returns those that came back or were seen for the first time.
pub fn look(app: &App, c: &Config, known: &mut HashSet<PathBuf>) -> Vec<PathBuf> {
    let vols = volumes();
    let mut back = vec![];
    for r in app.roots(c) {
        let ok = writable(&vols, &r);
        let mut a = app.away.lock().unwrap();
        match ok {
            Ok(()) => {
                if a.remove(&r) { println!("recording folder is back: {}", r.display()); }
                if known.insert(r.clone()) { back.push(r) }
            }
            Err(e) => { if a.insert(r.clone()) { println!("recording folder is away: {}: {e}", r.display()); } known.remove(&r); }
        }
    }
    back
}

/// A volume in use and how many bytes have to go from it.
pub struct Disk { pub at: PathBuf, pub need: u64 }
pub fn disks(app: &App, c: &Config) -> Vec<Disk> {
    let vols = volumes();
    let mut v: Vec<Disk> = vec![];
    for r in app.roots_up(c) {
        let at = volume_of(&vols, &r).map_or(r, |v| v.at.clone());
        if v.iter().any(|d| d.at == at) { continue }
        let (free, total) = disk(&at);
        if total > 0 { v.push(Disk { need: keep(total, c.min_free_gb).saturating_sub(free), at }) }
    }
    v
}

fn may_write(p: &Path) -> bool {
    std::ffi::CString::new(p.as_os_str().as_encoded_bytes()).is_ok_and(|c| unsafe { libc::access(c.as_ptr(), libc::W_OK | libc::X_OK) } == 0)
}
/// Everything the storage settings show.
pub fn show(app: &App) -> Value {
    let c = app.cfg.lock().unwrap().clone();
    let vols = volumes();
    let list: Vec<Value> = vols.iter().map(|v| {
        let (free, total) = disk(&v.at);
        let mut shares: Vec<(String, bool)> = if v.usb { vec![] } else {
            fs::read_dir(&v.at).into_iter().flatten().flatten().filter(|d| d.file_type().is_ok_and(|t| t.is_dir())).filter_map(|d| Some((d.file_name().into_string().ok()?, may_write(&d.path()))))
                .filter(|(n, _)| !n.starts_with(['@', '#', '.']) && n != "lost+found" && !n.contains('%')).collect() };
        shares.sort_by_key(|(n, ok)| (!ok, n.to_lowercase()));
        json!({"at": v.at, "usb": v.usb, "ok": !v.usb || may_write(&v.at), "free": free, "total": total, "keep": keep(total, c.min_free_gb), "shares": shares.iter().map(|(n, ok)| json!({"name": n, "ok": ok})).collect::<Vec<_>>()})
    }).collect();
    let ix = app.index.lock().unwrap();
    let t = store::now();
    let cams: Vec<Value> = c.cameras.iter().map(|cam| {
        let (at, mut on) = (app.chosen(&c, cam), serde_json::Map::new());
        let (mut used, mut size, mut secs, mut week, mut first, mut left) = (0u64, 0u64, 0u64, 0u64, t, 0u64);
        for s in ix.0.get(&cam.id).into_iter().flat_map(|m| m.values()) {
            used += s.size; first = first.min(s.s);
            if let Some(v) = volume_of(&vols, &s.path) { let e = on.entry(v.at.to_string_lossy()).or_insert(json!(0)); *e = json!(e.as_u64().unwrap() + s.size); }
            if s.e + 7 * 86400 > t { week += s.size; if s.e - s.s >= 5 { size += s.size; secs += s.e - s.s; } }
            if cam.bring && !s.path.starts_with(at.join(&cam.folder)) { left += s.size }
        }
        let span = (t - first).min(7 * 86400);
        // bps: bytes per second while recording; day: bytes really kept per day, once half a day has been seen
        json!({"id": cam.id, "name": cam.name, "folder": cam.folder, "dir": cam.dir, "at": at, "away": app.away.lock().unwrap().contains(&at), "used": used, "on": on, "first": first, "left": left,
            "max_gb": cam.max_gb, "days": cam.days, "bps": if secs >= 60 { size / secs } else { 0 }, "day": if span >= 43200 { week as u128 * 86400 / span as u128 } else { 0 }})
    }).collect();
    json!({"home": app.rec, "dir": c.dir, "max_gb": c.max_gb, "min_free_gb": c.min_free_gb, "used": ix.total(), "volumes": list, "cams": cams, "full": app.halted.load(std::sync::atomic::Ordering::Relaxed)})
}

// ---------- folders with the names of the cameras
/// MediaMTX can only write into folders named like its streams. It gets a link of that name, which leads to the
/// folder with the name of the camera; when that changes, the next file goes to the new one without any pause.
pub fn link_dir(app: &App, root: &Path) -> PathBuf { app.var.join("links").join(format!("{:016x}", mark(root.as_os_str().as_encoded_bytes()))) }
/// A short sign for some content (FNV-1a), the same at every start.
pub fn mark(b: &[u8]) -> u64 { b.iter().fold(0xcbf2_9ce4_8422_2325, |h, b| (h ^ *b as u64).wrapping_mul(0x100_0000_01b3)) }
pub fn links(app: &App, c: &Config) {
    let now = crate::config::local(store::now());
    for cam in c.cameras.iter().filter(|x| x.enabled && x.recording(now)) {
        let root = app.place(c, cam);
        let (to, at) = (root.join(&cam.folder), link_dir(app, &root).join(&cam.id));
        let new = at.with_extension("new");
        // the folder is made again when somebody has removed it
        let r = if to.is_dir() { Ok(()) } else { fs::create_dir_all(&to) };
        let r = r.and_then(|_| if fs::read_link(&at).is_ok_and(|p| p == to) { Ok(()) } else {
            fs::create_dir_all(at.parent().unwrap())?;
            let _ = fs::remove_file(&new);
            std::os::unix::fs::symlink(&to, &new)?;
            fs::rename(&new, &at)
        });
        if let Err(e) = r { println!("cannot use {}: {e}", to.display()) }
    }
}
/// Rename folders after their cameras. Can be interrupted at any point: the next round goes on.
pub fn tidy(app: &App) {
    let c = app.cfg.lock().unwrap().clone();
    links(app, &c); // from now on nothing new arrives in the old folders
    let roots = app.roots_up(&c);
    for cam in c.cameras.iter().filter(|c| !c.folder.is_empty()) {
        for old in c.folders.iter().filter(|(_, i)| *i == cam.id).map(|(f, _)| f).chain([&cam.id]).filter(|f| **f != cam.folder && c.owner(f) == Some(&cam.id)) {
            for r in roots.iter().filter(|r| r.join(old).is_dir()) {
                match app.index.lock().unwrap().rename(&cam.id, &r.join(old), &r.join(&cam.folder)) {
                    Ok(()) => println!("folder {old} is now {} in {}", cam.folder, r.display()),
                    Err(e) => println!("cannot move all of {old} to {} in {}: {e}", cam.folder, r.display()),
                }
            }
        }
    }
    if roots.len() < app.roots(&c).len() { return } // a volume that is away may still have old names
    let done: Vec<(String, String)> = c.folders.iter().filter(|(f, i)| !c.cameras.iter().any(|c| c.id == *i && c.folder == *f) && !roots.iter().any(|r| r.join(f).is_dir())).cloned().collect();
    if done.is_empty() { return }
    let mut g = app.cfg.lock().unwrap();
    let mut n = g.clone();
    n.folders.retain(|x| !done.contains(x) || n.cameras.iter().any(|c| c.id == x.1 && c.folder == x.0));
    if n.save(&app.var.join("config.json")).is_ok() { *g = n }
}

// ---------- moving
/// Bring old recordings to the folder of their camera, newest first, one file at a time.
pub async fn mover(app: Arc<App>) {
    let mut failed: HashSet<PathBuf> = HashSet::new();
    loop {
        let a = app.clone();
        let (f, busy) = tokio::task::spawn_blocking(move || { let b = step(&a, &mut failed); (failed, b) }).await.unwrap_or_default();
        failed = f;
        if !busy { tokio::time::sleep(Duration::from_secs(20)).await }
    }
}
fn step(app: &App, failed: &mut HashSet<PathBuf>) -> bool {
    let c = app.cfg.lock().unwrap().clone();
    let (vols, t) = (volumes(), store::now());
    let mut halted = false;
    for cam in c.cameras.iter().filter(|c| c.bring) {
        let root = app.chosen(&c, cam);
        if app.away.lock().unwrap().contains(&root) { continue }
        let to = root.join(&cam.folder);
        // files that ended lately may still be written, or judged
        let Some(seg) = app.index.lock().unwrap().0.get(&cam.id).and_then(|m| m.values().rev().find(|s| s.e + 120 < t && !s.path.starts_with(&to) && !failed.contains(&s.path)).cloned()) else { continue };
        let same = volume_of(&vols, &root).zip(volume_of(&vols, &seg.path)).is_some_and(|(a, b)| a.at == b.at);
        let (free, total) = disk(&root);
        // stop well before the clean-up would start to remove what has just arrived
        if free < seg.size + if same { (GB / 4).min(total / 50) } else { keep(total, c.min_free_gb) + (2 * GB).min(total / 50) } { halted = true; continue }
        if let Err(e) = carry(app, &cam.id, &seg, &to) { println!("cannot move {}: {e}", seg.path.display()); failed.insert(seg.path); }
        app.halted.store(halted, std::sync::atomic::Ordering::Relaxed);
        return true
    }
    app.halted.store(halted, std::sync::atomic::Ordering::Relaxed);
    false
}
fn carry(app: &App, cam: &str, seg: &Seg, to: &Path) -> std::io::Result<()> {
    let day = seg.path.parent().unwrap();
    let dir = to.join(day.file_name().unwrap());
    let (dst, name) = (dir.join(seg.path.file_name().unwrap()), seg.path.file_name().unwrap().to_string_lossy().into_owned());
    let part = dir.join(format!("{name}.part"));
    fs::create_dir_all(&dir)?;
    if dst.exists() { return Err(std::io::ErrorKind::AlreadyExists.into()) }
    let was = fs::metadata(&seg.path)?;
    let near = was.dev() == fs::metadata(&dir)?.dev();
    if !near { copy(&seg.path, &part, &was).inspect_err(|_| { let _ = fs::remove_file(&part); })?; }
    // from here on nobody else looks at the list, so a recording is never seen twice or not at all
    let mut ix = app.index.lock().unwrap();
    let mine = ix.0.get_mut(cam).and_then(|m| m.get_mut(&seg.s)).filter(|s| s.path == seg.path);
    let now = fs::metadata(&seg.path);
    let Some(s) = mine.filter(|_| now.is_ok_and(|n| n.len() == was.len() && n.mtime() == was.mtime())) else { let _ = fs::remove_file(&part); return Ok(()) }; // removed or changed meanwhile
    fs::rename(if near { &seg.path } else { &part }, &dst)?;
    s.path = dst;
    drop(ix);
    if !near { fs::remove_file(&seg.path)?; }
    let _ = fs::remove_dir(day); // both fail unless empty
    let _ = fs::remove_dir(day.parent().unwrap());
    Ok(())
}
/// Slowly, because the cameras are being recorded on the same disks.
fn copy(from: &Path, to: &Path, was: &fs::Metadata) -> std::io::Result<()> {
    let (mut r, mut w, mut buf, mut n, start) = (fs::File::open(from)?, fs::File::create(to)?, vec![0u8; 1 << 20], 0u64, Instant::now());
    loop {
        let k = r.read(&mut buf)?;
        if k == 0 { break }
        w.write_all(&buf[..k])?;
        n += k as u64;
        let due = Duration::from_micros(n / 60); // 60 MB/s
        if let Some(d) = due.checked_sub(start.elapsed()) { std::thread::sleep(d) }
    }
    if n != was.len() { return Err(std::io::Error::other("size changed")) }
    w.set_modified(was.modified()?)?; // the end of the recording is read from it
    w.sync_all()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn finds_volumes() {
        let v = mounted("/dev/md0 / ext4 rw 0 0\n/dev/x /volume1 btrfs rw 0 0\n/dev/x /volume1/@docker btrfs rw 0 0\n/dev/y /volume12 ext4 rw 0 0\n/dev/u /volumeUSB1/usbshare exfat rw 0 0\nnas:/a /volume3 nfs4 rw 0 0\n/dev/x /volume1/secret ecryptfs rw 0 0\n");
        assert_eq!(v.iter().map(|v| (v.at.to_str().unwrap(), v.usb)).collect::<Vec<_>>(), [("/volume1", false), ("/volume12", false), ("/volumeUSB1/usbshare", true)]);
        assert_eq!(volume_of(&v, Path::new("/volume12/a")).unwrap().at, Path::new("/volume12"));
        assert!(volume_of(&v, Path::new("/volume2/a")).is_none());
    }
    #[test]
    fn small_volumes() { assert_eq!(keep(1000 * GB, 20), 20 * GB); assert_eq!(keep(16 * GB, 20), 16 * GB / 10); assert_eq!(keep(2000 * GB, 900), 900 * GB); }
}

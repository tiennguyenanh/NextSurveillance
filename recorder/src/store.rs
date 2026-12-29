//! In-memory index of recorded segments, and removal of old ones.
//! Layout: <rec>/<camera name>/<YYYY-MM-DD>/<HH-MM-SS>_<unix time>.mp4
use crate::{config::{Camera, Config, FOREVER}, place::Disk};
use serde::Serialize;
use std::{collections::{BTreeMap, HashMap}, fs, os::unix::fs::MetadataExt, path::{Path, PathBuf}, time::{SystemTime, UNIX_EPOCH}};

#[derive(Clone, Serialize)]
pub struct Seg {
    pub s: u64,
    pub e: u64,
    pub size: u64,
    #[serde(skip)]
    pub path: PathBuf,
}
#[derive(Default)]
pub struct Index(pub HashMap<String, BTreeMap<u64, Seg>>);

pub fn now() -> u64 { SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs() }

fn is_day(n: &str) -> bool {
    n.len() == 10 && n.bytes().enumerate().all(|(i, c)| if i == 4 || i == 7 { c == b'-' } else { c.is_ascii_digit() })
}
/// Only files named exactly the way we name them are ever indexed, hence ever deleted.
fn start_of(n: &str) -> Option<u64> {
    let (t, u) = n.strip_suffix(".mp4")?.split_once('_')?;
    (t.len() == 8 && t.bytes().all(|c| c.is_ascii_digit() || c == b'-')).then_some(())?;
    u.parse().ok()
}
fn dirs(p: &Path) -> Vec<(String, PathBuf)> {
    let mut v: Vec<_> = fs::read_dir(p).into_iter().flatten().flatten()
        .filter(|d| d.file_type().is_ok_and(|t| t.is_dir()))
        .filter_map(|d| Some((d.file_name().into_string().ok()?, d.path()))).collect();
    v.sort();
    v
}

fn merge(from: &Path, to: &Path) -> std::io::Result<()> {
    if fs::rename(from, to).is_ok() { return Ok(()) } // at once when there is nothing at the other place, or only an empty folder
    fs::create_dir_all(to)?;
    for f in fs::read_dir(from)?.flatten() {
        let dst = to.join(f.file_name());
        if f.file_type()?.is_dir() && dst.is_dir() { merge(&f.path(), &dst)? } else if fs::symlink_metadata(&dst).is_err() { fs::rename(f.path(), &dst)? }
    }
    fs::remove_dir(from)
}

impl Index {
    /// `full` reads every day folder; otherwise only the two newest per camera.
    pub fn scan(&mut self, rec: &Path, full: bool, only: Option<&str>, c: &Config) {
        for (name, dir) in dirs(rec) {
            let Some(cam) = c.owner(&name).filter(|i| only.is_none_or(|o| o == *i)).map(String::from) else { continue };
            let days: Vec<_> = dirs(&dir).into_iter().filter(|(n, _)| is_day(n)).collect();
            let skip = if full { 0 } else { days.len().saturating_sub(2) };
            let map = self.0.entry(cam).or_default();
            for (_, d) in days.into_iter().skip(skip) {
                for f in fs::read_dir(d).into_iter().flatten().flatten() {
                    let name = f.file_name();
                    let Some(name) = name.to_str() else { continue };
                    if full && name.strip_suffix(".part").and_then(start_of).is_some() { let _ = fs::remove_file(f.path()); } // a move that was cut off
                    let Some(s) = start_of(name) else { continue };
                    let Ok(m) = f.metadata() else { continue };
                    if !m.is_file() { continue }
                    let e = m.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map_or(s, |d| d.as_secs());
                    let path = f.path();
                    if let Some((o, om)) = map.get(&s).filter(|o| o.path != path).and_then(|o| Some((o, fs::metadata(&o.path).ok()?))) {
                        // the same recording twice: a power cut came between copying it and removing the original
                        if om.len() == m.len() && (om.dev(), om.ino()) != (m.dev(), m.ino()) { println!("removing the second copy {} of {}", path.display(), o.path.display()); let _ = fs::remove_file(&path); }
                        continue
                    }
                    map.insert(s, Seg { s, e: e.max(s), size: m.len(), path });
                }
            }
        }
    }

    pub fn total(&self) -> u64 { self.0.values().flat_map(|m| m.values()).map(|s| s.size).sum() }

    fn remove(&mut self, cam: &str, s: u64) -> u64 {
        let Some(m) = self.0.get_mut(cam) else { return 0 };
        let Some(seg) = m.get(&s) else { return 0 };
        match fs::remove_file(&seg.path) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => { println!("cannot delete {}: {e}", seg.path.display()); return 0 }
        }
        if let Some(day) = seg.path.parent() { let _ = fs::remove_dir(day); } // fails unless empty
        let n = seg.size;
        m.remove(&s);
        n
    }

    /// The folder is away: its recordings can neither be shown nor removed.
    pub fn forget(&mut self, root: &Path) { for m in self.0.values_mut() { m.retain(|_, s| s.path.ancestors().nth(3) != Some(root)); } }

    /// Events are kept as long as the recordings; without a limit in days at least a month.
    pub fn events_limit(&self, cam: &Camera, t: u64) -> u64 {
        let age = t.saturating_sub(cam.days as u64 * 86400);
        if cam.max_gb == 0 && cam.days < FOREVER { return age }
        self.0.get(&cam.id).and_then(|m| m.keys().next()).map_or(t, |s| *s).min(t.saturating_sub(30 * 86400)).max(age)
    }

    /// A folder may get another owner: what is listed under the old one is dropped here and found again by the next scan.
    pub fn sort_out(&mut self, c: &Config) {
        for (cam, m) in &mut self.0 { m.retain(|_, s| s.path.ancestors().nth(2).and_then(|p| p.file_name()?.to_str()).and_then(|n| c.owner(n)) == Some(cam.as_str())); }
    }

    /// Recordings in the folder `from` of a camera go to its folder `to`. Nothing is overwritten; what cannot move stays.
    pub fn rename(&mut self, cam: &str, from: &Path, to: &Path) -> std::io::Result<()> {
        let r = merge(from, to);
        for s in self.0.get_mut(cam).into_iter().flat_map(|m| m.values_mut()) {
            let Ok(rest) = s.path.strip_prefix(from) else { continue };
            let new = to.join(rest);
            if !s.path.exists() && new.exists() { s.path = new }
        }
        r
    }

    pub fn remove_camera(&mut self, roots: &[PathBuf], cam: &str, c: &Config) {
        let all: Vec<u64> = self.0.get(cam).map(|m| m.keys().copied().collect()).unwrap_or_default();
        for s in all { self.remove(cam, s); }
        self.0.remove(cam);
        for r in roots { for (n, d) in dirs(r) { if c.owner(&n) == Some(cam) { let _ = fs::remove_dir(d); } } } // fails unless empty
    }

    /// Recording "only when something happens": the recorder writes short parts all the
    /// time, and parts without anything are removed here. This way the seconds before
    /// the event are kept too. A part goes only if the detector was watching all of it.
    pub fn judge(&mut self, cam: &str, w: &Watch) {
        let dull: Vec<u64> = self.0.get(cam).into_iter().flat_map(|m| m.values()).filter(|x| w.dull(x.s as f64, x.e as f64)).map(|x| x.s).collect();
        for s in dull { self.remove(cam, s); }
    }

    /// Apply the limits: per camera (age, space), then all together, then free space on each volume; oldest first.
    /// The last hour is always kept (10 minutes for the limit of one camera), even when something else filled the volume.
    /// Returns true when there is still not enough space.
    pub fn clean(&mut self, c: &Config, disks: &mut [Disk], t: u64) -> bool {
        let gb = 1u64 << 30;
        let mut old: Vec<(u64, String)> = vec![];
        for cam in &c.cameras {
            let Some(m) = self.0.get(&cam.id) else { continue };
            let limit = t.saturating_sub(cam.days as u64 * 86400);
            let mut left: u64 = m.values().map(|x| x.size).sum();
            for x in m.values() {
                if x.e >= limit && (cam.max_gb == 0 || left <= cam.max_gb * gb || x.e + 600 >= t) { continue }
                left -= x.size;
                old.push((x.s, cam.id.clone()));
            }
        }
        for (s, cam) in old { self.drop_from(&cam, s, disks); }
        let mut over = if c.max_gb > 0 { self.total().saturating_sub(c.max_gb * gb) } else { 0 };
        if over == 0 && disks.iter().all(|d| d.need == 0) { return false }
        let mut all: Vec<(u64, String, PathBuf)> = self.0.iter()
            .flat_map(|(k, m)| m.values().filter(|x| x.e + 3600 < t).map(move |x| (x.s, k.clone(), x.path.clone()))).collect();
        all.sort();
        for (s, cam, path) in all {
            if over > 0 || disks.iter().any(|d| d.need > 0 && path.starts_with(&d.at)) { over = over.saturating_sub(self.drop_from(&cam, s, disks)); }
        }
        over > 0 || disks.iter().any(|d| d.need > 0)
    }
    fn drop_from(&mut self, cam: &str, s: u64, disks: &mut [Disk]) -> u64 {
        let Some(p) = self.0.get(cam).and_then(|m| m.get(&s)).map(|x| x.path.clone()) else { return 0 };
        let n = self.remove(cam, s);
        for d in disks { if p.starts_with(&d.at) { d.need = d.need.saturating_sub(n) } }
        n
    }
}

/// What the detector reported about one camera.
#[derive(Default)]
pub struct Watch { gate: String, from: f64, to: f64, hits: std::collections::VecDeque<f64> }
impl Watch {
    pub fn seen(&mut self, gate: &str, to: f64, hit: f64) {
        // after a pause or another setting, start again: what lies before is never judged
        if gate != self.gate || to - self.to > 15. || to < self.to { *self = Watch { gate: gate.into(), from: to, to, hits: Default::default() } }
        self.to = to;
        if hit > 0. && self.hits.back() != Some(&hit) { self.hits.push_back(hit) }
        self.from = self.from.max(to - 3600.);
        while self.hits.front().is_some_and(|h| *h < self.from - 60.) { self.hits.pop_front(); }
    }
    pub fn gate(&self) -> &str { &self.gate }
    /// Watched completely, finished a while ago, and nothing within 10 seconds around it.
    fn dull(&self, s: f64, e: f64) -> bool {
        s >= self.from + 10. && e + 45. <= self.to && !self.hits.iter().any(|h| (s - 10. ..=e + 10.).contains(h))
    }
}

/// (free, total) bytes available to this user.
pub fn disk(p: &Path) -> (u64, u64) {
    let c = std::ffi::CString::new(p.as_os_str().as_encoded_bytes()).unwrap();
    let mut s: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(c.as_ptr(), &mut s) } != 0 { return (u64::MAX, 0) }
    (s.f_bavail as u64 * s.f_frsize as u64, s.f_blocks as u64 * s.f_frsize as u64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Camera;
    fn put(root: &Path, cam: &str, s: u64, e: u64, n: usize) -> PathBuf {
        let d = root.join(cam).join("2026-01-01");
        fs::create_dir_all(&d).unwrap();
        let p = d.join(format!("00-00-00_{s}.mp4"));
        fs::write(&p, vec![0; n]).unwrap();
        fs::File::options().write(true).open(&p).unwrap().set_modified(UNIX_EPOCH + std::time::Duration::from_secs(e)).unwrap();
        p
    }
    #[test]
    fn only_when_something_happens() {
        let mut w = Watch::default();
        for i in 0..100 { w.seen("object", 1000. + 3. * i as f64, if (40..50).contains(&i) { 1000. + 3. * i as f64 } else { 0. }) } // hits 1120..1147
        assert!(w.dull(1030., 1060.) && w.dull(1080., 1109.) && w.dull(1158., 1190.));
        assert!(!w.dull(1090., 1112.) && !w.dull(1130., 1140.) && !w.dull(1150., 1180.)); // before, during, after
        assert!(!w.dull(995., 1025.) && !w.dull(1240., 1270.)); // not watched from the start; too fresh
        w.seen("object", 1400., 0.); // the detector was away
        assert!(!w.dull(1158., 1190.) && !w.dull(1300., 1330.));
    }
    #[test]
    fn retention() {
        let root = std::env::temp_dir().join(format!("nextsurv-t{}", std::process::id()));
        let t = 1_800_000_000;
        let old = put(&root, "cam1", t - 3 * 86400, t - 3 * 86400 + 300, 10);
        let mid = put(&root, "cam1", t - 8000, t - 7700, 10);
        let new = put(&root, "cam1", t - 100, t, 10);
        let foreign = root.join("cam1/2026-01-01/holiday.mp4");
        fs::write(&foreign, b"x").unwrap();
        let other = put(&root, "photos", 1, 2, 5);
        let mut ix = Index::default();
        ix.scan(&root, true, None, &Config::default());
        assert_eq!(ix.total(), 30);
        let mut c = Config { min_free_gb: 0, ..Default::default() };
        c.cameras.push(Camera { id: "cam1".into(), name: "".into(), url: "".into(), sub_url: "".into(), enabled: true, record: true, days: 1, detect: true, kinds: vec![], sens: 2, zone: vec![], mode: "always".into(), hours: [0; 2], wdays: [true; 7], dir: "".into(), max_gb: 0, folder: "".into(), bring: false });
        assert!(!ix.clean(&c, &mut [], t));
        assert!(!old.exists() && mid.exists() && new.exists());
        assert!(!ix.clean(&c, &mut [Disk { at: "/elsewhere".into(), need: 0 }], t));
        assert!(ix.clean(&c, &mut [Disk { at: "/elsewhere".into(), need: 9 }], t) && mid.exists()); // another volume is full: ours stays
        assert!(ix.clean(&c, &mut [Disk { at: root.clone(), need: 1 << 30 }], t)); // volume full: everything but the last hour goes, and we report it
        assert!(!mid.exists() && new.exists() && foreign.exists() && other.exists());
        fs::remove_dir_all(&root).unwrap();
    }
    #[test]
    fn folders_follow_the_name() {
        let root = std::env::temp_dir().join(format!("nextsurv-n{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let c = Config { folders: vec![("Sân".into(), "cam1".into())], ..Default::default() };
        let (f, mut ix) = ([put(&root, "cam1", 100, 200, 5), put(&root, "cam1", 300, 400, 6), put(&root, "cam1", 500, 600, 7)], Index::default());
        ix.scan(&root, true, None, &c);
        ix.rename("cam1", &root.join("cam1"), &root.join("Sân")).unwrap();
        assert!(!root.join("cam1").exists() && ix.0["cam1"].values().all(|s| s.path.starts_with(root.join("Sân")) && s.path.exists()));
        // both folders have the same day, one file has the same name: nothing is lost
        let (g, h) = (put(&root, "cam1", 100, 200, 9), put(&root, "cam1", 700, 800, 8));
        ix.scan(&root, true, None, &c);
        assert!(ix.rename("cam1", &root.join("cam1"), &root.join("Sân")).is_err());
        assert!(g.exists() && !h.exists() && fs::metadata(root.join("Sân/2026-01-01").join(f[0].file_name().unwrap())).unwrap().len() == 5);
        assert_eq!((ix.0["cam1"].len(), ix.total()), (4, 26));
        assert!(ix.0["cam1"].values().all(|s| s.path.exists()));
        ix.forget(&root);
        assert_eq!(ix.total(), 0);
        fs::remove_dir_all(&root).unwrap();
    }
    /// Files with a size but no content on the disk.
    fn big(root: &Path, cam: &str, s: u64, gb: u64) -> PathBuf {
        let p = put(root, cam, s, s + 300, 0);
        fs::File::options().write(true).open(&p).unwrap().set_len(gb << 30).unwrap();
        fs::File::options().write(true).open(&p).unwrap().set_modified(UNIX_EPOCH + std::time::Duration::from_secs(s + 300)).unwrap();
        p
    }
    #[test]
    fn space_per_camera_and_two_folders() {
        let root = std::env::temp_dir().join(format!("nextsurv-u{}", std::process::id()));
        let (a, b, t) = (root.join("a"), root.join("b"), 1_800_000_000);
        let f: Vec<PathBuf> = (0..4).map(|i| big(if i < 2 { &a } else { &b }, "cam1", t - 20000 + i * 1000, 1)).collect();
        let g = big(&a, "cam2", t - 30000, 1);
        let mut ix = Index::default();
        for r in [&a, &b] { ix.scan(r, true, None, &Config::default()); }
        assert_eq!(ix.total(), 5 << 30);
        let mut c: Config = serde_json::from_str(r#"{"cameras":[{"id":"cam1","name":"","url":"","enabled":true,"record":true,"days":3650,"max_gb":3},{"id":"cam2","name":"","url":"","enabled":true,"record":true,"days":3650}]}"#).unwrap();
        assert!(!ix.clean(&c, &mut [], t));
        assert!(!f[0].exists() && f[1].exists() && g.exists()); // only the camera with a limit loses its oldest
        assert!(!ix.clean(&c, &mut [Disk { at: b.clone(), need: 5 }], t));
        assert!(!f[2].exists() && f[1].exists() && f[3].exists() && g.exists()); // only on the full volume
        c.max_gb = 2;
        assert!(!ix.clean(&c, &mut [], t));
        assert!(!g.exists() && f[1].exists());
        // the same recording in both folders: one copy goes, the other stays
        let p = b.join("cam1/2026-01-01").join(f[1].file_name().unwrap());
        fs::copy(&f[1], &p).unwrap();
        ix.scan(&b, true, None, &c);
        assert!(f[1].exists() && !p.exists());
        ix.forget(&b);
        assert_eq!(ix.total(), 1 << 30);
        assert_eq!(ix.events_limit(&c.cameras[0], t), t - 30 * 86400);
        fs::remove_dir_all(&root).unwrap();
    }
}

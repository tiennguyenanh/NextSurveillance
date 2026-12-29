//! Persistent settings (one JSON file, mode 0600) and camera URL handling.
use serde::{Deserialize, Serialize};
use std::{fs, io::Write, os::unix::fs::OpenOptionsExt, path::Path};

#[derive(Clone, Serialize, Deserialize)]
pub struct Camera {
    pub id: String,
    pub name: String,
    pub url: String,
    #[serde(default)]
    pub sub_url: String,
    pub enabled: bool,
    pub record: bool,
    pub days: u32,
    #[serde(default = "yes")]
    pub detect: bool,
    #[serde(default = "usual")]
    pub kinds: Vec<String>,
    /// 1 = only certain sightings, 2 = normal, 3 = report doubtful ones too
    #[serde(default = "normal")]
    pub sens: u8,
    /// Polygon (0..1); objects standing outside are ignored. Empty = whole picture.
    #[serde(default)]
    pub zone: Vec<[f32; 2]>,
    /// When `record` is on: always, motion, object or hours.
    #[serde(default = "always")]
    pub mode: String,
    /// For "hours": start and end in minutes after midnight; the end may lie on the next day.
    #[serde(default)]
    pub hours: [u16; 2],
    /// For "hours": the days it starts on, Monday first.
    #[serde(default = "week")]
    pub wdays: [bool; 7],
    /// Folder for the recordings, empty = the general one.
    #[serde(default)]
    pub dir: String,
    /// Most space for the recordings in GB, 0 = no limit. `days` of FOREVER or more means no limit either;
    /// it is not 0 because older versions would then delete everything.
    #[serde(default)]
    pub max_gb: u64,
    /// Name of the folder with its recordings, made from the name of the camera.
    #[serde(default)]
    pub folder: String,
    /// Old recordings follow when the folder changes.
    #[serde(default)]
    pub bring: bool,
}
pub const FOREVER: u32 = 3650;
pub fn always() -> String { "always".into() }
pub fn week() -> [bool; 7] { [true; 7] }

/// Day of the week (Monday = 0) and minutes after midnight, in the time zone of the NAS.
pub fn local(t: u64) -> (usize, u16) {
    let (t, mut m) = (t as i64, unsafe { std::mem::zeroed::<libc::tm>() });
    unsafe { libc::localtime_r(&t, &mut m) };
    ((m.tm_wday as usize + 6) % 7, (m.tm_hour * 60 + m.tm_min) as u16)
}
impl Camera {
    /// Should the recorder run now? For "motion" and "object" it always runs;
    /// parts where nothing happened are removed afterwards.
    pub fn recording(&self, (day, min): (usize, u16)) -> bool {
        if !self.record || self.mode != "hours" { return self.record }
        let [a, b] = self.hours;
        if a < b { return self.wdays[day] && (a..b).contains(&min) }
        self.wdays[day] && min >= a || self.wdays[(day + 6) % 7] && min < b
    }
    pub fn gated(&self) -> bool { self.record && (self.mode == "motion" || self.mode == "object") }
}
pub fn yes() -> bool { true }
pub fn normal() -> u8 { 2 }
pub fn usual() -> Vec<String> { ["person", "bike", "car"].map(String::from).to_vec() }

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub password_hash: String,
    pub cameras: Vec<Camera>,
    /// Total recording quota in GB, 0 = no quota.
    pub max_gb: u64,
    /// Oldest recordings are removed when the volume has less free space than this.
    pub min_free_gb: u64,
    /// Processor use of the detection: 1 = light, 2 = medium, 3 = no limit.
    pub load: u8,
    /// Detect with an Intel graphics unit when there is one.
    pub gpu: bool,
    /// Draw a box around what was detected, and write its kind on it.
    pub frames: bool,
    pub names: bool,
    /// General folder for recordings, empty = the shared folder of the package.
    pub dir: String,
    /// Folders used so far: they may still hold recordings.
    pub roots: Vec<String>,
    /// Names of camera folders and the camera each belongs to: present names, and earlier ones until nothing is left there.
    pub folders: Vec<(String, String)>,
}

impl Default for Config {
    fn default() -> Self {
        Config { password_hash: String::new(), cameras: vec![], max_gb: 0, min_free_gb: 20, load: 3, gpu: true, frames: true, names: true, dir: String::new(), roots: vec![], folders: vec![] }
    }
}

/// Write through a temporary file so a power cut cannot leave half a file.
pub fn write_private(path: &Path, data: &[u8]) -> std::io::Result<()> {
    let tmp = path.with_extension("tmp");
    let mut f = fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&tmp)?;
    f.write_all(data)?;
    f.sync_all()?;
    fs::rename(&tmp, path)
}

/// The name of a camera as a folder name that works on every file system and over SMB.
fn folder_name(name: &str) -> String {
    let s: String = name.chars().map(|c| if c.is_control() || "/\\:*?\"<>|%".contains(c) { '-' } else { c }).collect();
    let mut s = s.trim_start_matches(['.', '@', '#', ' ']).to_string();
    while s.len() > 120 { s.pop(); } // encrypted shared folders allow only 143 bytes
    s.trim_end_matches(['.', ' ']).to_string()
}

impl Config {
    /// Give every new or renamed camera its folder name. A new camera takes over a folder of its name that no camera uses
    /// (the package was installed again, or the camera was removed and comes back); a renamed one never does.
    pub fn name_folders(&mut self, old: &Config, there: impl Fn(&str) -> bool) {
        for n in 0..self.cameras.len() {
            let (id, was) = (self.cameras[n].id.clone(), old.cameras.iter().find(|c| c.id == self.cameras[n].id));
            if !self.cameras[n].folder.is_empty() && was.is_some_and(|w| w.name == self.cameras[n].name) { continue }
            let want = Some(folder_name(&self.cameras[n].name)).filter(|s| !s.is_empty()).unwrap_or_else(|| id.clone());
            let own = |f: &str| self.cameras[n].folder == f || self.folders.iter().any(|(x, i)| x == f && *i == id);
            let same = |a: &str, b: &str| a.to_lowercase() == b.to_lowercase();
            let free = |f: &str| !self.cameras.iter().any(|c| c.id != id && (same(&c.folder, f) || c.id == f))
                && !self.folders.iter().any(|(x, i)| same(x, f) && *i != id && self.cameras.iter().any(|c| c.id == *i))
                && (own(f) || was.is_none() || !(there(f) || self.folders.iter().any(|(x, i)| same(x, f) && *i != id)));
            let name = (1..).map(|k| if k == 1 { want.clone() } else { format!("{want} {k}") }).find(|f| free(f)).unwrap();
            self.folders.retain(|(x, _)| *x != name);
            self.folders.push((name.clone(), id));
            self.cameras[n].folder = name;
        }
    }
    /// The camera a folder belongs to. Folders of versions before 0.2.28 have the number of the camera as their name.
    pub fn owner<'a>(&'a self, folder: &'a str) -> Option<&'a str> {
        self.folders.iter().find(|(f, _)| f == folder).map(|(_, i)| i.as_str()).or(folder.starts_with("cam").then_some(folder))
    }
    pub fn load(path: &Path) -> Result<Config, String> {
        match fs::read(path) {
            Ok(b) => serde_json::from_slice(&b).map_err(|e| format!("{}: {e}", path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Config::default()),
            Err(e) => Err(format!("{}: {e}", path.display())),
        }
    }
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        write_private(path, &serde_json::to_vec_pretty(self).unwrap())
    }
}

/// Split "scheme://userinfo@rest" into its parts; userinfo is empty when absent.
fn split(url: &str) -> Option<(&str, &str, &str)> {
    let (scheme, rest) = url.split_once("://")?;
    let limit = rest.find('?').unwrap_or(rest.len());
    match rest[..limit].rfind('@') {
        Some(i) => Some((scheme, &rest[..i], &rest[i + 1..])),
        None => Some((scheme, "", rest)),
    }
}

pub fn encode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = String::new();
    for (i, &c) in b.iter().enumerate() {
        let escaped = c == b'%' && b.len() > i + 2 && b[i + 1].is_ascii_hexdigit() && b[i + 2].is_ascii_hexdigit();
        if c.is_ascii_alphanumeric() || b"-._~".contains(&c) || escaped {
            out.push(c as char)
        } else {
            out.push_str(&format!("%{c:02X}"))
        }
    }
    out
}

/// The other way round: %41 is A.
pub fn decode(s: &str) -> String {
    let (b, mut o, mut i) = (s.as_bytes(), vec![], 0);
    while i < b.len() {
        let hex = b.get(i + 1..i + 3).filter(|_| b[i] == b'%').and_then(|h| u8::from_str_radix(std::str::from_utf8(h).ok()?, 16).ok());
        o.push(hex.unwrap_or(b[i]));
        i += if hex.is_some() { 3 } else { 1 };
    }
    String::from_utf8_lossy(&o).into_owned()
}

/// What the recorder can read.
const SCHEMES: [&str; 11] = ["rtsp", "rtsps", "rtmp", "rtmps", "srt", "http", "https", "whep", "wheps", "udp", "udp+mpegts"];

/// Validate a stream address and escape special characters in the password.
pub fn clean_url(url: &str) -> Result<String, &'static str> {
    let url = url.trim();
    if url.len() > 1024 || url.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err("bad_url");
    }
    let (scheme, user, rest) = split(url).ok_or("bad_url")?;
    let scheme = scheme.to_ascii_lowercase();
    if !SCHEMES.contains(&scheme.as_str()) || rest.is_empty() || rest.starts_with(['/', ':', '?']) {
        return Err("bad_url");
    }
    // over plain web addresses only HLS can be read
    if scheme.starts_with("http") && !rest.split('?').next().unwrap().to_ascii_lowercase().ends_with(".m3u8") { return Err("bad_http") }
    let port = rest.split(['/', '?']).next().unwrap().rsplit_once(':').is_some_and(|p| p.1.parse::<u16>().is_ok_and(|p| p > 0));
    if (scheme == "srt" || scheme.starts_with("udp")) && !port { return Err("bad_url") }
    let scheme = if scheme == "udp" { "udp+mpegts".to_string() } else { scheme };
    if user.is_empty() {
        return Ok(format!("{scheme}://{rest}"));
    }
    let user = match user.split_once(':') {
        Some((u, p)) => format!("{}:{}", encode(u), encode(p)),
        None => encode(user),
    };
    Ok(format!("{scheme}://{user}@{rest}"))
}

/// The URL as shown in the browser: the password never leaves the NAS.
pub fn mask_url(url: &str) -> String {
    let Some((s, u, r)) = split(url) else { return url.to_string() };
    let r = secrets(r, |_| Some("***".into())).unwrap();
    match u.split_once(':') { Some((name, _)) => format!("{s}://{name}:***@{r}"), None if u.is_empty() => format!("{s}://{r}"), None => format!("{s}://{u}@{r}") }
}

/// Some cameras want the password after the question mark. Replaces the value of each such field.
fn secrets(rest: &str, f: impl Fn(&str) -> Option<String>) -> Option<String> {
    let Some((path, q)) = rest.split_once('?') else { return Some(rest.into()) };
    let v: Option<Vec<String>> = q.split('&').map(|p| match p.split_once('=') {
        Some((k, _)) if ["password", "passwd", "pass", "pwd", "passphrase", "token", "key", "auth", "secret"].contains(&k.to_ascii_lowercase().as_str()) => f(p).map(|v| format!("{k}={v}")),
        _ => Some(p.into()),
    }).collect();
    Some(format!("{path}?{}", v?.join("&")))
}

/// Put the stored password back when the user edits a masked URL.
/// Only when host and user are unchanged, so it cannot be sent to another host.
pub fn unmask_url(new: &str, old: &str) -> Result<String, &'static str> {
    let Some((ns, nu, nr)) = split(new.trim()) else { return Err("bad_url") };
    let hidden = |p: &str| p.ends_with("=***");
    let inner = nr.split_once('?').is_some_and(|q| q.1.split('&').any(hidden));
    if !nu.ends_with(":***") && !inner {
        return clean_url(new);
    }
    let Some((os, ou, or)) = split(old) else { return Err("need_password") };
    let host = |s: &str, r: &str| { let h = r.split(['/', '?']).next().unwrap_or(""); if s.eq_ignore_ascii_case("rtsp") { h.strip_suffix(":554").unwrap_or(h) } else { h }.to_string() };
    if host(ns, nr) != host(os, or) { return Err("need_password") }
    let user = if nu.ends_with(":***") { if nu.split(':').next() != ou.split(':').next() { return Err("need_password") } ou } else { nu };
    let nr = secrets(nr, |p| {
        let (k, v) = p.split_once('=')?;
        if v != "***" { return Some(v.into()) }
        or.split_once('?')?.1.split('&').filter_map(|o| o.split_once('=')).find(|o| o.0 == k).map(|o| o.1.to_string())
    }).ok_or("need_password")?;
    clean_url(&format!("{ns}://{user}{}{nr}", if user.is_empty() { "" } else { "@" }))
}

/// Host, user and password of a stored address.
pub fn login_of(url: &str) -> Option<(String, String, String)> {
    let (_, u, r) = split(url)?;
    let (a, b) = u.split_once(':').unwrap_or((u, ""));
    Some((r.split(['/', '?', ':']).next()?.to_string(), decode(a), decode(b)))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn folders_have_the_names_of_the_cameras() {
        let cam = |id: &str, name: &str| -> Camera { serde_json::from_value(serde_json::json!({"id": id, "name": name, "url": "", "enabled": true, "record": true, "days": 7})).unwrap() };
        let mut c = Config { cameras: vec![cam("cam01", "Cổng: trước/sau"), cam("cam02", "Sân"), cam("cam03", "sân"), cam("cam04", "../.. "), cam("cam05", "%path")], ..Default::default() };
        c.name_folders(&c.clone(), |_| false);
        let names = |c: &Config| c.cameras.iter().map(|c| c.folder.clone()).collect::<Vec<_>>();
        assert_eq!(names(&c), ["Cổng- trước-sau", "Sân", "sân 2", "-", "-path"]);
        assert_eq!((c.owner("Sân"), c.owner("cam02"), c.owner("photos")), (Some("cam02"), Some("cam02"), None));
        let edit = |c: &mut Config, there: bool, f: &dyn Fn(&mut Config)| { let o = c.clone(); f(c); c.name_folders(&o, |f| there && f == "Sân"); };
        edit(&mut c, true, &|c| c.cameras[1].days = 3); // nothing about names: nothing changes
        assert_eq!(c.cameras[1].folder, "Sân");
        edit(&mut c, false, &|c| c.cameras[1].name = "Vườn".into());
        assert_eq!((c.cameras[1].folder.as_str(), c.owner("Sân"), c.owner("Vườn")), ("Vườn", Some("cam02"), Some("cam02")));
        edit(&mut c, true, &|c| c.cameras[1].name = "Sân".into()); // back to its own old folder
        assert_eq!(c.cameras[1].folder, "Sân");
        edit(&mut c, false, &|c| { c.cameras.remove(1); });
        edit(&mut c, true, &|c| c.cameras[0].name = "Sân".into()); // a renamed camera does not mix with a removed one
        assert_eq!(c.cameras[0].folder, "Sân 3"); // "sân 2" belongs to another one
    }
    #[test]
    fn hours() {
        let mut c: Camera = serde_json::from_str(r#"{"id":"c","name":"","url":"","enabled":true,"record":true,"days":1}"#).unwrap();
        assert!(c.mode == "always" && c.recording((3, 100)));
        c.mode = "hours".into(); c.hours = [480, 1020]; c.wdays = [true, false, false, false, false, false, false];
        assert!(c.recording((0, 480)) && !c.recording((0, 1020)) && !c.recording((1, 500)));
        c.hours = [1320, 360]; // Monday 22:00 to Tuesday 06:00
        assert!(c.recording((0, 1320)) && c.recording((1, 359)) && !c.recording((1, 360)) && !c.recording((0, 100)) && !c.recording((1, 1330)));
        c.hours = [480, 480]; // around the clock from Monday 08:00
        assert!(c.recording((0, 480)) && c.recording((1, 479)) && !c.recording((1, 480)));
        c.record = false; assert!(!c.recording((0, 1320)));
    }
    #[test]
    fn urls() {
        assert_eq!(clean_url("rtsp://a:p@ss#1@10.0.0.2:554/s?x=1").unwrap(), "rtsp://a:p%40ss%231@10.0.0.2:554/s?x=1");
        assert_eq!(clean_url("rtsp://a:p%40s@h/s").unwrap(), "rtsp://a:p%40s@h/s");
        assert_eq!(clean_url("RTSP://h/s?u=a@b").unwrap(), "rtsp://h/s?u=a@b");
        for bad in ["http://h/", "rtsp://", "file:///etc/passwd", "rtsp://h/a b", "rtsp:///x"] {
            assert!(clean_url(bad).is_err(), "{bad}");
        }
        let full = "rtsp://a:p%40s@h:554/s1";
        assert_eq!(mask_url(full), "rtsp://a:***@h:554/s1");
        assert_eq!(unmask_url("rtsp://a:***@h:554/s2", full).unwrap(), "rtsp://a:p%40s@h:554/s2");
        assert!(unmask_url("rtsp://a:***@evil:554/s1", full).is_err());
        assert!(unmask_url("rtsp://b:***@h:554/s1", full).is_err());
        assert_eq!(unmask_url("rtsp://a:***@h/s2", full).unwrap(), "rtsp://a:p%40s@h/s2"); // 554 is the usual port
        for ok in ["rtmp://h/live/a", "srt://h:8890?streamid=x", "https://h/a/b.m3u8?x=1", "whep://h:8889/cam/whep"] { assert_eq!(clean_url(ok).unwrap(), ok) }
        assert_eq!(clean_url("udp://239.1.1.1:5000").unwrap(), "udp+mpegts://239.1.1.1:5000");
        for bad in ["http://h/x.mjpg", "srt://h", "udp://h", "unix+mpegts://x", "https://h/?a=.m3u8"] { assert!(clean_url(bad).is_err(), "{bad}") }
        let q = "rtmp://h/bcs/main?channel=0&user=a&password=s3";
        assert_eq!(mask_url(q), "rtmp://h/bcs/main?channel=0&user=a&password=***");
        assert_eq!(unmask_url("rtmp://h/bcs/sub?channel=0&user=a&password=***", q).unwrap(), "rtmp://h/bcs/sub?channel=0&user=a&password=s3");
        assert!(unmask_url("rtmp://evil/bcs/sub?password=***", q).is_err());
        assert!(unmask_url("rtmp://h/x?passphrase=***", q).is_err());
        assert_eq!(mask_url("rtsp://a:b@h/s?token=1&x=2"), "rtsp://a:***@h/s?token=***&x=2");
        assert_eq!((mask_url("rtsp://a@h/s"), mask_url("rtsp://h/s")), ("rtsp://a@h/s".into(), "rtsp://h/s".into()));
        assert_eq!(login_of("rtsp://a%40b:p%25%zz%4@h:554/s").unwrap(), ("h".into(), "a@b".into(), "p%%zz%4".into()));
    }
}

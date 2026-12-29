//! Runs the detection worker and keeps its events.
//! Layout: <events>/<camera id>/<YYYY-MM-DD>.jsonl and <YYYY-MM-DD>/<picture>.jpg
use crate::App;
use base64::{engine::general_purpose::STANDARD as B64, Engine};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{collections::{BTreeMap, HashMap, HashSet}, fs, io::Write, path::{Path, PathBuf}, process::Stdio, sync::{Arc, Mutex}, time::{Duration, Instant}};
use tokio::{io::{AsyncBufReadExt, AsyncWriteExt, BufReader}, process::Command};

pub const KINDS: [&str; 4] = ["person", "bike", "car", "pet"];

#[derive(Clone, Serialize, Deserialize)]
pub struct Event {
    pub id: u64, pub cam: String, pub kind: String, pub day: String, pub start: u64, pub end: u64,
    pub count: u32, pub score: f32, #[serde(rename = "box")] pub rect: [f32; 4], pub img: String,
    /// What person or animal was judged from, kept so that corrections can be learned from; see `Det::marks` in the detector.
    #[serde(default, skip_serializing_if = "Vec::is_empty")] pub marks: Vec<f32>,
}
/// What the user said about an event: a kind, "none" (nothing there) or "skip" (cannot tell). Kept longer than the event, for the
/// detector learns from it: one line each in <events>/<camera>/taught.log, a later line about the same event counts.
#[derive(Clone, Serialize, Deserialize)]
pub struct Answer { pub id: u64, pub kind: String, pub said: String, pub at: u64, #[serde(rename = "box")] pub rect: [f32; 4], #[serde(default)] pub marks: Vec<f32> }
/// Newest last; the key is unique per camera because one camera has one open event per kind.
#[derive(Default)]
pub struct Events { pub map: HashMap<String, BTreeMap<(u64, String), Event>>, said: HashMap<String, BTreeMap<(u64, String), Answer>>,
    /// The boxes written last, by camera.
    last: HashMap<String, (f64, Vec<[i32; 7]>)> }

fn box_files(dir: &Path, cam: &str) -> Vec<(PathBuf, u64)> {
    fs::read_dir(dir.join(cam)).into_iter().flatten().flatten().filter(|f| f.path().extension().is_some_and(|e| e == "boxes"))
        .filter_map(|f| Some((f.path(), f.metadata().ok()?.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?.as_secs()))).collect()
}
/// The lines from `from` to `to`, as a JSON list.
pub fn boxes(dir: &Path, cam: &str, from: f64, to: f64) -> String {
    let mut out: Vec<(f64, String)> = vec![];
    if !plain(cam) { return "[]".into() }
    for (p, written) in box_files(dir, cam) {
        if (written as f64) < from - 1. { continue }
        let Ok(f) = fs::File::open(p) else { continue };
        for l in std::io::BufRead::lines(std::io::BufReader::new(f)).map_while(Result::ok) {
            let Some(t) = l.strip_prefix('[').and_then(|l| l.split(',').next()).and_then(|t| t.parse::<f64>().ok()) else { continue };
            if t > to { break }
            if t >= from && l.ends_with("]]") { out.push((t, l)) } // a line cut by a power loss is skipped
        }
    }
    out.sort_by(|a, b| a.0.total_cmp(&b.0));
    format!("[{}]", out.into_iter().map(|x| x.1).collect::<Vec<_>>().join(","))
}

/// A name that is safe as part of a path.
pub fn plain(s: &str) -> bool { !s.is_empty() && !s.starts_with('.') && s.bytes().all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c)) }

fn append(p: &Path, line: String) -> std::io::Result<()> {
    fs::create_dir_all(p.parent().unwrap())?;
    fs::OpenOptions::new().create(true).append(true).open(p)?.write_all(line.as_bytes())
}

impl Events {
    pub fn load(&mut self, dir: &Path) {
        for cam in fs::read_dir(dir).into_iter().flatten().flatten() {
            for l in fs::read_to_string(cam.path().join(TAUGHT)).unwrap_or_default().lines() {
                if let (Ok(a), Ok(c)) = (serde_json::from_str::<Answer>(l), cam.file_name().into_string()) { self.keep(&c, a) }
            }
            for f in fs::read_dir(cam.path()).into_iter().flatten().flatten() {
                if f.path().extension().is_none_or(|e| e != "jsonl") { continue }
                // a later line about the same event replaces the earlier one; a line cut by a power loss is skipped
                for l in fs::read_to_string(f.path()).unwrap_or_default().lines() {
                    if let Ok(e) = serde_json::from_str::<Event>(l) { self.insert(e); }
                }
            }
        }
    }
    fn keep(&mut self, cam: &str, a: Answer) {
        let m = self.said.entry(cam.into()).or_default();
        if a.said.is_empty() { m.remove(&(a.id, a.kind)); } else { m.insert((a.id, a.kind.clone()), a); }
    }
    /// `said` empty takes the answer back. False when there is no such event.
    pub fn answer(&mut self, dir: &Path, cam: &str, id: u64, kind: &str, said: &str, now: u64) -> std::io::Result<bool> {
        let Some(e) = self.map.get(cam).and_then(|m| m.get(&(id, kind.to_string()))) else { return Ok(false) };
        let a = Answer { id, kind: kind.into(), said: said.into(), at: now, rect: e.rect, marks: e.marks.clone() };
        let p = dir.join(cam).join(TAUGHT);
        // a line cut by a power loss must not swallow this one
        let cut = fs::read(&p).is_ok_and(|b| b.last().is_some_and(|c| *c != b'\n'));
        append(&p, format!("{}{}\n", if cut { "\n" } else { "" }, serde_json::to_string(&a).unwrap()))?;
        self.keep(cam, a);
        Ok(true)
    }
    pub fn forget(&mut self, dir: &Path, cam: &str) -> std::io::Result<()> {
        if !plain(cam) { return Ok(()) }
        match fs::remove_file(dir.join(cam).join(TAUGHT)) { Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e), _ => {} }
        self.said.remove(cam); Ok(())
    }
    pub fn taught(&self, cam: &str) -> bool { self.said.get(cam).is_some_and(|m| m.values().any(|a| a.said != "skip")) }
    pub fn said(&self, e: &Event) -> Option<&str> { self.said.get(&e.cam)?.get(&(e.id, e.kind.clone())).map(|a| a.said.as_str()) }
    /// As what it is shown: what the user said, else what was recognised. "none" when there was nothing.
    pub fn shown<'a>(&'a self, e: &'a Event) -> &'a str { self.said(e).filter(|s| *s != "skip").unwrap_or(&e.kind) }
    /// The few events of the last two days that are most worth a question, most doubtful first.
    pub fn unsure(&self, cams: &[String], now: u64, wanted: impl Fn(&Event) -> bool) -> Vec<&Event> {
        let today = self.said.values().flat_map(|m| m.values()).filter(|a| a.at + 86_400 / 2 > now).count();
        let mut v: Vec<(f32, &Event)> = cams.iter().filter_map(|c| self.map.get(c)).flat_map(|m| m.values().rev().take_while(|e| e.start + 2 * 86_400 > now))
            .filter(|e| !e.img.is_empty() && e.end + 15 < now && self.said(e).is_none() && wanted(e)).map(|e| (doubt(e), e)).filter(|x| x.0 >= 0.4).collect();
        v.sort_by(|a, b| b.0.total_cmp(&a.0).then(b.1.id.cmp(&a.1.id)));
        let mut out: Vec<&Event> = vec![];
        for (_, e) in v {
            if out.len() >= ASK.saturating_sub(today) { break }
            // the same visitor is asked about once
            if !out.iter().any(|o| o.cam == e.cam && o.start.abs_diff(e.start) < 600) { out.push(e) }
        }
        out
    }
    fn insert(&mut self, e: Event) -> bool {
        if !(plain(&e.cam) && plain(&e.day) && (e.img.is_empty() || plain(&e.img))) { return false }
        self.map.entry(e.cam.clone()).or_default().insert((e.id, e.kind.clone()), e);
        true
    }
    fn add(&mut self, dir: &Path, e: Event) {
        if !self.insert(e.clone()) { return }
        if let Err(e) = append(&dir.join(&e.cam).join(format!("{}.jsonl", e.day)), format!("{}\n", serde_json::to_string(&e).unwrap())) { println!("cannot save event: {e}") }
    }
    pub fn picture(&self, dir: &Path, cam: &str, id: u64, kind: &str) -> Option<PathBuf> {
        let e = self.map.get(cam)?.get(&(id, kind.to_string()))?;
        (!e.img.is_empty()).then(|| dir.join(cam).join(&e.day).join(&e.img))
    }
    /// Boxes for the playback: one line per change, "[time,[[id,kind,moving,x1,y1,x2,y2],...]]", in <day>.boxes.
    fn track(&mut self, dir: &Path, cam: &str, day: &str, at: f64, boxes: &[[i32; 7]]) {
        if !plain(cam) || !plain(day) { return }
        let last = self.last.entry(cam.into()).or_insert((0., vec![]));
        let same = |a: &[i32; 7], b: &[i32; 7]| a[..3] == b[..3] && a[2] == 0 && a[3..].iter().zip(&b[3..]).all(|(a, b)| (a - b).abs() < 7);
        // resting things are written again now and then, which shows that they were still there
        if last.1.len() == boxes.len() && last.1.iter().zip(boxes).all(|(a, b)| same(a, b)) && (boxes.is_empty() || (0. ..9.).contains(&(at - last.0))) { return }
        *last = (at, boxes.to_vec());
        if let Err(e) = append(&dir.join(cam).join(format!("{day}.boxes")), format!("{}\n", json!([at, boxes]))) { println!("cannot save boxes: {e}") }
    }
    /// Forget events that started before `limit` (all of them when it is u64::MAX).
    pub fn purge(&mut self, dir: &Path, cam: &str, limit: u64) {
        for (p, written) in box_files(dir, cam) { if written < limit { let _ = fs::remove_file(p); } }
        if limit == u64::MAX { let _ = self.forget(dir, cam); self.last.remove(cam); let _ = fs::remove_dir(dir.join(cam)); }
        let Some(m) = self.map.get_mut(cam) else { return };
        let old: Vec<_> = m.iter().take_while(|(_, e)| e.start < limit).map(|(k, _)| k.clone()).collect();
        let mut days = std::collections::BTreeSet::new();
        for k in old {
            let e = m.remove(&k).unwrap();
            if !e.img.is_empty() { let _ = fs::remove_file(dir.join(cam).join(&e.day).join(&e.img)); }
            days.insert(e.day);
        }
        for d in days {
            if m.values().any(|e| e.day == d) { continue }
            let _ = fs::remove_file(dir.join(cam).join(format!("{d}.jsonl")));
            let _ = fs::remove_dir(dir.join(cam).join(&d));
        }
        if m.is_empty() { self.map.remove(cam); let _ = fs::remove_dir(dir.join(cam)); }
    }
}

const TAUGHT: &str = "taught.log";
/// So many questions in half a day at most, less what was answered already.
const ASK: usize = 6;
/// 0 = clear, 1 = could as well be something else.
fn doubt(e: &Event) -> f32 {
    let mut d = ((0.68 - e.score) / 0.2).clamp(0., 0.7);
    if let (true, [man, beast, size, _]) = (e.kind == "person" || e.kind == "pet", e.marks.as_slice()) {
        // even at a quarter; clear when six times more or less
        if *beast > 0.03 && *man > 0.03 { d = d.max(1. - (beast / (0.25 * man)).ln().abs() / 6f32.ln()) }
        if e.kind == "person" && *size > 0. && *size < 0.42 || e.kind == "pet" && *size > 0.5 { d = d.max(0.75) }
    }
    d
}

fn watched(c: &crate::config::Camera) -> bool { c.detect && !c.kinds.is_empty() || c.gated() }
/// What the worker should watch. It reads from MediaMTX, so cameras get no extra connection.
fn wanted(app: &App) -> Value {
    let c = app.cfg.lock().unwrap();
    let cams: Vec<Value> = c.cameras.iter().filter(|c| c.enabled && watched(c)).map(|c| {
        let slow = c.sub_url.is_empty(); // no light stream: decode only the key frames of the main one
        json!({"id": c.id, "url": format!("rtsp://127.0.0.1:{}/{}{}", app.base_port + 5, c.id, if slow { "" } else { "_s" }), "slow": slow,
            "kinds": if c.detect { c.kinds.as_slice() } else { &[] }, "gate": if c.gated() { c.mode.as_str() } else { "" }, "min": match c.sens { 1 => 0.65, 3 => 0.35, _ => 0.5 }, "zone": c.zone})
    }).collect();
    json!({ "cams": cams, "load": c.load })
}

pub async fn supervise(app: Arc<App>, dir: PathBuf) {
    if !dir.join("bin/nextsurv-detect").exists() { println!("detection is not installed"); return }
    loop {
        // no camera wants detection: do not even load the model
        while wanted(&app)["cams"].as_array().unwrap().is_empty() { app.changed_ai.notified().await; }
        let mut cmd = Command::new(dir.join("bin/nextsurv-detect"));
        let (gpu, lib, state) = (app.cfg.lock().unwrap().gpu, dir.join("lib/gpu"), fs::canonicalize(&app.var).unwrap_or(app.var.clone()).join("gpu"));
        if !gpu { let _ = fs::remove_file(state.join("failures")); } // switching it on again later is a new try
        if gpu && lib.exists() && fs::create_dir_all(&state).is_ok() { cmd.env("NS_GPU", &lib).env("NS_GPU_STATE", &state).env("HOME", &state); }
        cmd.env("NS_MODELS", dir.join("models")).env("NS_FFMPEG", dir.join("bin/ffmpeg")).env("NS_ORT", dir.join("lib/libonnxruntime.so"))
            .env("NS_EVENTS", &app.events_dir).env("LD_LIBRARY_PATH", format!("{}:{}", dir.join("lib").display(), lib.display()))
            .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::inherit()).kill_on_drop(true);
        crate::media::bound(&mut cmd);
        match cmd.spawn() {
            Ok(mut ch) => {
                app.worker.store(ch.id().map_or(0, |p| p as i32), std::sync::atomic::Ordering::Relaxed);
                let (mut to, mut from) = (ch.stdin.take().unwrap(), BufReader::new(ch.stdout.take().unwrap()).lines());
                let mut sent = Value::Null;
                loop {
                    if app.cfg.lock().unwrap().gpu != gpu { break }
                    let w = wanted(&app);
                    if w != sent {
                        if to.write_all(format!("{w}\n").as_bytes()).await.is_err() { break }
                        sent = w;
                        if sent["cams"].as_array().unwrap().is_empty() { break } // frees the memory
                    }
                    let tell = tokio::select! {
                        _ = app.changed_ai.notified() => continue,
                        _ = app.lessons.0.notified() => json!({"taught": std::mem::take(&mut *app.lessons.1.lock().unwrap())}),
                        _ = app.stills.ask.notified() => json!({"still": std::mem::take(&mut *app.stills.wanted.lock().unwrap())}),
                        l = from.next_line() => match l { Ok(Some(l)) => { receive(&app, &l); continue } _ => break }
                    };
                    if to.write_all(format!("{tell}\n").as_bytes()).await.is_err() { break }
                }
                drop(to); // the worker leaves when its input closes
                let r = tokio::time::timeout(Duration::from_secs(5), ch.wait()).await;
                println!("detection stopped: {r:?}");
                let _ = ch.kill().await;
                app.worker.store(0, std::sync::atomic::Ordering::Relaxed);
            }
            Err(e) => println!("cannot start detection: {e}"),
        }
        *app.ai.lock().unwrap() = json!({});
        tokio::time::sleep(Duration::from_secs(5)).await;
    }
}

/// Cameras about whose events the user has said something new.
#[derive(Default)]
pub struct Lessons(tokio::sync::Notify, Mutex<HashSet<String>>);
impl Lessons { pub fn add(&self, cam: &str) { self.1.lock().unwrap().insert(cam.into()); self.0.notify_one() } }

/// Pictures shown until the live video is there. Made only when somebody asks, by the detector, which has decoded them anyway.
#[derive(Default)]
pub struct Stills { ask: tokio::sync::Notify, wanted: Mutex<HashSet<String>>, kept: Mutex<HashMap<String, (Instant, axum::body::Bytes)>>, came: tokio::sync::Notify }
/// The picture of this moment, or nothing when the detector has none.
pub async fn still(app: &App, cam: &str) -> Option<axum::body::Bytes> {
    if !app.camera(cam).is_some_and(|c| c.enabled && watched(&c)) { return None }
    if app.worker.load(std::sync::atomic::Ordering::Relaxed) == 0 { return None }
    let s = &app.stills;
    let kept = || s.kept.lock().unwrap().get(cam).filter(|k| k.0.elapsed() < Duration::from_millis(1000)).map(|k| k.1.clone());
    let wait = async {
        if let Some(b) = kept() { return b }
        s.wanted.lock().unwrap().insert(cam.into()); s.ask.notify_one();
        loop {
            let came = s.came.notified(); tokio::pin!(came); came.as_mut().enable(); // before looking, or an answer in between is missed
            if let Some(b) = kept() { return b }
            came.await;
        }
    };
    tokio::time::timeout(Duration::from_secs(2), wait).await.ok().filter(|b| !b.is_empty())
}

fn receive(app: &App, line: &str) {
    let Ok(v) = serde_json::from_str::<Value>(line) else { println!("detection: {line}"); return };
    match v["t"].as_str() {
        // the camera may have been deleted meanwhile
        Some("event") => if let Ok(e) = serde_json::from_value::<Event>(v) {
            if app.camera(&e.cam).is_some() { app.events.lock().unwrap().add(&app.events_dir, e) }
        },
        Some("seen") => if let (Some(c), Some(g), Some(to), Some(hit)) = (v["cam"].as_str(), v["gate"].as_str(), v["to"].as_f64(), v["hit"].as_f64()) {
            app.watch.lock().unwrap().entry(c.into()).or_default().seen(g, to, hit);
        },
        Some("track") => if let (Some(c), Some(d), Some(at), Ok(b)) = (v["cam"].as_str(), v["day"].as_str(), v["at"].as_f64(), serde_json::from_value::<Vec<[i32; 7]>>(v["boxes"].clone())) {
            if app.camera(c).is_some_and(|x| x.record) { app.events.lock().unwrap().track(&app.events_dir, c, d, at, &b) }
        },
        Some("now") => {
            *app.now.lock().unwrap() = (Instant::now(), json!({"at": v["at"], "cams": v["cams"]}));
            app.said.send_modify(|n| *n += 1);
        }
        Some("still") => if let (Some(c), Some(Ok(b))) = (v["cam"].as_str(), v["jpg"].as_str().map(|j| B64.decode(j))) {
            app.stills.kept.lock().unwrap().insert(c.into(), (Instant::now(), b.into()));
            app.stills.came.notify_waiters();
        },
        Some("ready") => { println!("detection ready: {line}"); *app.ai.lock().unwrap() = json!({"model": v["model"], "ms": v["ms"], "on": v["on"], "gpu": v["gpu"]}); }
        Some("stat") => { let mut a = app.ai.lock().unwrap(); a["ms"] = v["ms"].clone(); a["cams"] = v["cams"].clone(); }
        Some("lost") => { println!("detection: {line}"); if let Some(c) = v["cam"].as_str() { app.ai.lock().unwrap()["lost"][c] = json!(crate::store::now()); } }
        _ => println!("detection: {line}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn box_rows() {
        let dir = std::env::temp_dir().join(format!("nextsurv-b{}", std::process::id()));
        let (mut e, car, man) = (Events::default(), [1, 2, 0, 10, 10, 50, 50], |x| [2, 0, 1, x, 10, x + 20, 60]);
        for i in 0..20 { e.track(&dir, "c1", "2026-12-25", 100. + i as f64, &[car]) } // resting: 100, 109, 118
        for i in 0..3 { e.track(&dir, "c1", "2026-12-25", 120. + i as f64, &[car, man(i * 30)]) }
        for i in 0..5 { e.track(&dir, "c1", "2026-12-26", 123. + i as f64, &[]) } // gone: said once
        fs::OpenOptions::new().append(true).open(dir.join("c1/2026-12-26.boxes")).unwrap().write_all(b"[140.5,[[1,2").unwrap(); // power cut
        let r: Value = serde_json::from_str(&boxes(&dir, "c1", 0., 1e12)).unwrap();
        assert_eq!(r.as_array().unwrap().iter().map(|r| r[0].as_f64().unwrap() as i32).collect::<Vec<_>>(), [100, 109, 118, 120, 121, 122, 123]);
        assert_eq!(boxes(&dir, "c1", 121., 122.).matches("[2,0,1").count(), 2);
        assert_eq!(boxes(&dir, "../c1", 0., 1e12), "[]");
        e.purge(&dir, "c1", 1000); assert!(dir.join("c1/2026-12-25.boxes").exists());
        e.purge(&dir, "c1", u64::MAX); assert!(!dir.join("c1").exists());
        let _ = fs::remove_dir_all(dir);
    }
    #[test]
    fn events() {
        let dir = std::env::temp_dir().join(format!("nextsurv-e{}", std::process::id()));
        let ev = |id: u64, day: &str| Event { id, cam: "cam1".into(), kind: "person".into(), day: day.into(), start: id / 1000, end: id / 1000 + 5, count: 1, score: 0.9, rect: [0.; 4], marks: vec![], img: format!("{id}_person.jpg") };
        let mut e = Events::default();
        for x in [ev(1_000_000, "2026-01-01"), ev(1_000_000, "2026-01-01"), ev(9_000_000, "2026-01-02")] {
            fs::create_dir_all(dir.join("cam1").join(&x.day)).unwrap(); fs::write(dir.join("cam1").join(&x.day).join(&x.img), b"x").unwrap();
            e.add(&dir, x);
        }
        e.add(&dir, Event { cam: "../x".into(), ..ev(1, "2026-01-01") });
        let mut e = Events::default(); e.load(&dir);
        assert_eq!(e.map["cam1"].len(), 2); assert_eq!(e.map.len(), 1);
        e.purge(&dir, "cam1", 5000);
        assert!(!dir.join("cam1/2026-01-01").exists() && !dir.join("cam1/2026-01-01.jsonl").exists() && dir.join("cam1/2026-01-02/9000000_person.jpg").exists());
        e.purge(&dir, "cam1", u64::MAX);
        assert!(!dir.join("cam1").exists());
        fs::remove_dir_all(&dir).unwrap();
    }
    #[test]
    fn answers() {
        let dir = std::env::temp_dir().join(format!("nextsurv-a{}", std::process::id())); let now = 2_000_000;
        let ev = |t: u64, kind: &str, score: f32, marks: &[f32]| Event { id: t * 1000, cam: "cam1".into(), kind: kind.into(), day: "2026-01-01".into(), start: t, end: t + 5, count: 1, score, rect: [0.1, 0.1, 0.2, 0.2], marks: marks.to_vec(), img: "a.jpg".into() };
        let mut e = Events::default();
        let clear = ev(now - 9000, "person", 0.9, &[0.8, 0.01, 0.95, 2.]); let cat = ev(now - 8000, "person", 0.8, &[0.75, 0.12, 0.3, 2.]);
        for x in [clear.clone(), cat.clone(), ev(now - 7900, "pet", 0.6, &[0.3, 0.3, 0.7, 1.]), ev(now - 6000, "car", 0.5, &[]), ev(now - 5, "person", 0.5, &[]), ev(now - 300_000, "person", 0.5, &[])] { e.add(&dir, x) }
        let ids = |e: &Events| e.unsure(&["cam1".into()], now, |_| true).iter().map(|e| now - e.start).collect::<Vec<_>>();
        assert_eq!(e.unsure(&["cam1".into()], now, |e| e.kind == "car").iter().map(|e| now - e.start).collect::<Vec<_>>(), [6000]);
        assert_eq!(ids(&e), [8000, 6000]); // clear, same visit, still going on, too old: not asked
        assert!(e.answer(&dir, "cam1", cat.id, "person", "pet", now).unwrap() && !e.answer(&dir, "cam1", 5, "person", "pet", now).unwrap());
        fs::OpenOptions::new().append(true).open(dir.join("cam1/taught.log")).unwrap().write_all(b"{\"id\":1").unwrap(); // power cut
        e.answer(&dir, "cam1", clear.id, "person", "none", now).unwrap();
        let mut e = Events::default(); e.load(&dir);
        assert_eq!((e.shown(&cat), e.shown(&clear), e.taught("cam1")), ("pet", "none", true)); assert_eq!(ids(&e), [7900, 6000]);
        e.answer(&dir, "cam1", clear.id, "person", "", now).unwrap(); assert_eq!(e.said(&clear), None);
        e.purge(&dir, "cam1", now); assert!(e.taught("cam1") && dir.join("cam1/taught.log").exists(), "outlives the events");
        for i in 0..6 { e.add(&dir, ev(now - 5000 + i, "car", 0.5, &[])); e.answer(&dir, "cam1", (now - 5000 + i) * 1000, "car", "skip", now).unwrap(); }
        e.add(&dir, ev(now - 3000, "car", 0.5, &[])); assert!(ids(&e).is_empty(), "enough for today");
        e.forget(&dir, "cam1").unwrap(); assert!(!e.taught("cam1"));
        e.purge(&dir, "cam1", u64::MAX); assert!(!dir.join("cam1").exists());
        let _ = fs::remove_dir_all(dir);
    }
}

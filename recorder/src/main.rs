//! NextSurveillance: a small NVR for Synology NAS. This process is the web server and the
//! supervisor; MediaMTX receives, relays and records the streams without transcoding.
mod ai;
mod config;
mod lang;
mod media;
mod onvif;
mod place;
mod port;
mod store;

use argon2::{password_hash::{rand_core::OsRng, SaltString}, Argon2, PasswordHash, PasswordHasher, PasswordVerifier};
use axum::{body::Body, extract::{ConnectInfo, Path, Query, Request, State}, http::{header, HeaderMap, HeaderValue, Method, StatusCode},
    middleware::{self, Next}, response::{IntoResponse, Response}, routing::{delete, get, post, put}, Json, Router};
use config::{clean_url, mask_url, unmask_url, Camera, Config};
use rand::Rng;
use serde::Deserialize;
use serde_json::{json, Value};
use std::{collections::HashMap, net::{IpAddr, SocketAddr}, path::PathBuf, sync::{atomic::{AtomicBool, Ordering}, Arc, Mutex}, time::{Duration, Instant}};
use tower::ServiceExt;

pub struct App {
    pub var: PathBuf,
    pub rec: PathBuf,
    pub base_port: u16,
    /// The port cannot be changed (set from outside); the DSM icon leads to it; start again with the new one.
    fixed: bool, icon: bool, again: tokio::sync::Notify,
    pub cfg: Mutex<Config>,
    pub errors: Mutex<HashMap<String, String>>,
    /// Stream configuration MediaMTX is known to have.
    pub applied: Mutex<serde_json::Map<String, Value>>,
    pub changed: tokio::sync::Notify,
    pub changed_ai: tokio::sync::Notify,
    /// Wakes the janitor: a camera has a new name.
    pub renamed: tokio::sync::Notify,
    pub events_dir: PathBuf,
    pub events: Mutex<ai::Events>,
    pub ai: Mutex<Value>,
    /// What the detector sees at this moment, by camera.
    pub now: Mutex<(Instant, Value)>,
    /// Counts what the detector has said, so that browsers can wait for the next.
    pub said: tokio::sync::watch::Sender<u64>,
    /// Process number of the detector, 0 = not running.
    pub worker: std::sync::atomic::AtomicI32,
    pub stills: ai::Stills, pub lessons: ai::Lessons,
    /// Cameras that send a full picture when asked, by their addresses; or why not, and when that was found.
    pushes: Mutex<HashMap<String, (Instant, Pusher)>>,
    pushed: Mutex<HashMap<String, Instant>>,
    pub watch: Mutex<HashMap<String, store::Watch>>,
    /// Recording folders that cannot be used at this moment.
    pub away: Mutex<std::collections::HashSet<PathBuf>>,
    /// Moving old recordings waits because the new volume is full.
    pub halted: AtomicBool,
    index: Mutex<store::Index>,
    sessions: Mutex<HashMap<String, Instant>>,
    /// Wrong passwords lately: by who asks, and by the machine it came through (true).
    fails: Mutex<HashMap<(IpAddr, bool), (u32, Instant)>>,
    space_low: AtomicBool,
    /// Lets nobody but us ask MediaMTX for its settings; another one at every start.
    pub api_key: String,
    log: Option<PathBuf>,
    http: reqwest::Client,
}
type Pusher = Result<Arc<onvif::Push>, &'static str>;
type S = State<Arc<App>>;
type R = Result<Json<Value>, Er>;

pub struct Er(StatusCode, &'static str);
impl IntoResponse for Er {
    fn into_response(self) -> Response { (self.0, Json(json!({"error": self.1}))).into_response() }
}
const fn bad(m: &'static str) -> Er { Er(StatusCode::BAD_REQUEST, m) }
const fn gone(m: &'static str) -> Er { Er(StatusCode::NOT_FOUND, m) }
fn done() -> Json<Value> { Json(json!({})) }
fn secret(bytes: usize) -> String { (0..bytes).map(|_| format!("{:02x}", rand::rngs::OsRng.gen::<u8>())).collect() }
fn io(e: std::io::Error) -> Er { println!("io error: {e}"); Er(StatusCode::INTERNAL_SERVER_ERROR, "io") }

const SESSION: Duration = Duration::from_secs(30 * 86400);

impl App {
    pub fn camera(&self, id: &str) -> Option<Camera> { self.cfg.lock().unwrap().cameras.iter().find(|c| c.id == id).cloned() }
    /// Change the configuration: save it first, then tell MediaMTX.
    fn update<T>(&self, f: impl FnOnce(&mut Config) -> Result<T, Er>) -> Result<T, Er> {
        let mut g = self.cfg.lock().unwrap();
        let mut c = g.clone();
        let r = f(&mut c)?;
        c.roots = self.roots(&c).into_iter().filter(|r| *r != self.rec).filter_map(|r| r.into_os_string().into_string().ok()).collect();
        let there = self.roots(&c);
        c.name_folders(&g, |f| there.iter().any(|r| r.join(f).exists()));
        c.save(&self.var.join("config.json")).map_err(io)?;
        if c.folders != g.folders { self.renamed.notify_one(); }
        *g = c;
        self.changed.notify_one();
        self.changed_ai.notify_one();
        Ok(r)
    }
    fn logged_in(&self, h: &HeaderMap) -> bool {
        let mut s = self.sessions.lock().unwrap();
        s.retain(|_, t| t.elapsed() < SESSION);
        cookies(h).any(|t| s.contains_key(t))
    }
    /// Over HTTPS the browser gets a cookie of another name that it never sends unencrypted; the plain address at home keeps its own.
    fn new_session(&self, h: &HeaderMap) -> HeaderMap {
        let (t, (name, more)) = (secret(32), if port::secure(h) { ("nextsurvs", "; Secure") } else { ("nextsurv", "") });
        let c = format!("{name}={t}; Path=/; HttpOnly; SameSite=Strict; Max-Age={}{more}", SESSION.as_secs());
        self.sessions.lock().unwrap().insert(t, Instant::now());
        HeaderMap::from_iter([(header::SET_COOKIE, HeaderValue::from_str(&c).unwrap())])
    }
    /// Is this password right? Every try counts before the slow check, so parallel guesses are limited too.
    async fn proven(&self, from: SocketAddr, h: &HeaderMap, password: String, wrong: Er) -> Result<(), Er> {
        // behind a reverse proxy everybody comes from the same address: a stranger who guesses must not lock out the owner.
        // But who a proxy names can be invented by a program at home, so the machine itself has a limit too, a higher one.
        let who = [(port::whole(port::caller(from.ip(), h).unwrap_or(from.ip())), false), (from.ip().to_canonical(), true)];
        {
            let mut f = self.fails.lock().unwrap();
            f.retain(|_, v| v.1.elapsed() < Duration::from_secs(300));
            if who.iter().any(|w| f.get(w).is_some_and(|v| v.0 >= if w.1 { 100 } else { 8 })) { return Err(Er(StatusCode::TOO_MANY_REQUESTS, "wait")) }
            for w in who { let e = f.entry(w).or_insert((0, Instant::now())); *e = (e.0 + 1, Instant::now()) }
        }
        let known = self.cfg.lock().unwrap().password_hash.clone();
        if !check(known, password).await { return Err(wrong) }
        let mut f = self.fails.lock().unwrap();
        f.remove(&who[0]);
        if let Some(v) = f.get_mut(&who[1]) { v.0 = v.0.saturating_sub(1) }
        Ok(())
    }
}
fn cookies(h: &HeaderMap) -> impl Iterator<Item = &str> {
    h.get_all(header::COOKIE).iter().filter_map(|v| v.to_str().ok()).flat_map(|v| v.split(';')).filter_map(|p| p.trim().strip_prefix("nextsurv")).filter_map(|p| p.strip_prefix("s=").or(p.strip_prefix('=')))
}

async fn guard(State(app): S, req: Request, next: Next) -> Response {
    if app.logged_in(req.headers()) { next.run(req).await } else { Er(StatusCode::UNAUTHORIZED, "login").into_response() }
}
async fn headers(req: Request, next: Next) -> Response {
    let mut r = next.run(req).await;
    let h = r.headers_mut();
    for (k, v) in [("x-content-type-options", "nosniff"), ("x-frame-options", "SAMEORIGIN"), ("referrer-policy", "no-referrer"),
        ("content-security-policy", "default-src 'self'; img-src 'self' data:; media-src 'self' blob:; worker-src 'self' blob:; style-src 'self' 'unsafe-inline'; object-src 'none'; base-uri 'none'; form-action 'self'; frame-ancestors 'self'")] {
        h.insert(k, HeaderValue::from_static(v));
    }
    h.entry(header::CACHE_CONTROL).or_insert(HeaderValue::from_static("no-cache"));
    r
}

// ---------- account
#[derive(Deserialize)]
struct Pw { password: String, #[serde(default)] old: String }

/// Every check takes 19 MB of memory for a moment, on purpose: many at once would take all of it.
static CRYPT: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);
async fn hash(p: String) -> Result<String, Er> {
    if p.chars().count() < 8 || p.len() > 256 { return Err(bad("short_password")) }
    let _turn = CRYPT.acquire().await;
    tokio::task::spawn_blocking(move || Argon2::default().hash_password(p.as_bytes(), &SaltString::generate(&mut OsRng)).unwrap().to_string())
        .await.map_err(|_| bad("internal"))
}
async fn check(h: String, p: String) -> bool {
    if p.len() > 256 { return false }
    let _turn = CRYPT.acquire().await;
    tokio::task::spawn_blocking(move || PasswordHash::new(&h).is_ok_and(|h| Argon2::default().verify_password(p.as_bytes(), &h).is_ok())).await.unwrap_or(false)
}
async fn me(State(app): S, h: HeaderMap) -> Json<Value> {
    Json(json!({"setup": app.cfg.lock().unwrap().password_hash.is_empty(), "login": app.logged_in(&h)}))
}
async fn setup(State(app): S, ConnectInfo(a): ConnectInfo<SocketAddr>, head: HeaderMap, Json(p): Json<Pw>) -> Result<Response, Er> {
    // whoever finds the address on the internet first must not become its owner
    if !port::caller(a.ip(), &head).is_some_and(port::home) { return Err(Er(StatusCode::FORBIDDEN, "setup_home")) }
    const LATE: Er = Er(StatusCode::FORBIDDEN, "login");
    if !app.cfg.lock().unwrap().password_hash.is_empty() { return Err(LATE) }
    let h = hash(p.password).await?;
    app.update(|c| if c.password_hash.is_empty() { c.password_hash = h; Ok(()) } else { Err(LATE) })?;
    Ok((app.new_session(&head), Json(json!({}))).into_response())
}
async fn login(State(app): S, ConnectInfo(a): ConnectInfo<SocketAddr>, head: HeaderMap, Json(p): Json<Pw>) -> Result<Response, Er> {
    app.proven(a, &head, p.password, Er(StatusCode::UNAUTHORIZED, "wrong_password")).await?;
    Ok((app.new_session(&head), Json(json!({}))).into_response())
}
async fn logout(State(app): S, h: HeaderMap) -> Json<Value> {
    for t in cookies(&h) { app.sessions.lock().unwrap().remove(t); }
    done()
}
async fn password(State(app): S, ConnectInfo(a): ConnectInfo<SocketAddr>, head: HeaderMap, Json(p): Json<Pw>) -> Result<Response, Er> {
    app.proven(a, &head, p.old, bad("wrong_password")).await?;
    let h = hash(p.password).await?;
    app.update(|c| { c.password_hash = h; Ok(()) })?;
    app.sessions.lock().unwrap().clear(); // sign out every other device
    Ok((app.new_session(&head), Json(json!({}))).into_response())
}

// ---------- finding cameras
#[derive(Deserialize)]
struct Seek { #[serde(default)] range: String }
/// One search at a time.
static SEEKING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
async fn seek(State(app): S, Json(s): Json<Seek>) -> R {
    let Ok(_one) = SEEKING.try_lock() else { return Err(bad("seeking")) };
    let found = if s.range.trim().is_empty() { tokio::task::spawn_blocking(onvif::call).await.map_err(|_| bad("internal"))? } else { onvif::scan(onvif::range(&s.range).ok_or(bad("bad_range"))?).await };
    let have: Vec<String> = app.cfg.lock().unwrap().cameras.iter().filter_map(|c| config::login_of(&c.url)).map(|l| l.0).collect();
    Ok(Json(json!({"found": found.iter().map(|f| json!({"ip": f.at.ip, "port": f.at.port, "path": f.at.path, "name": f.name, "onvif": f.onvif, "have": have.contains(&f.at.ip.to_string())})).collect::<Vec<_>>()})))
}
#[derive(Deserialize)]
struct Ask { ip: std::net::Ipv4Addr, port: u16, path: String, user: String, password: String }
async fn streams(Json(a): Json<Ask>) -> R {
    if a.user.len() > 200 || a.password.len() > 200 { return Err(bad("cam_auth")) }
    let at = onvif::At::new(a.ip, a.port, &a.path).ok_or(bad("bad_range"))?;
    Ok(Json(onvif::Cam::new(at, &a.user, &a.password).open().await.map_err(bad)?))
}
/// The streams of a camera that was typed in by hand, with the login it already has.
async fn cam_streams(State(app): S, Path(id): Path<String>) -> R {
    let (host, user, pass) = config::login_of(&app.camera(&id).ok_or(gone("no_camera"))?.url).ok_or(bad("bad_url"))?;
    let ip = tokio::net::lookup_host((host.as_str(), 80)).await.ok().and_then(|mut a| a.find_map(|a| match a.ip() { IpAddr::V4(i) if onvif::local(i) => Some(i), _ => None })).ok_or(bad("cam_none"))?;
    let f = onvif::scan(vec![ip]).await.into_iter().find(|f| f.onvif).ok_or(bad("cam_onvif"))?;
    let mut v = onvif::Cam::new(f.at, &user, &pass).open().await.map_err(bad)?;
    v["user"] = json!(user);
    Ok(Json(v))
}

// ---------- cameras
#[derive(Deserialize)]
struct CamIn { name: String, url: String, #[serde(default)] sub_url: String, enabled: bool, record: bool, days: u32,
    #[serde(default = "config::yes")] detect: bool, #[serde(default = "config::usual")] kinds: Vec<String>, #[serde(default = "config::normal")] sens: u8, #[serde(default)] zone: Vec<[f32; 2]>,
    #[serde(default = "config::always")] mode: String, #[serde(default)] hours: [u16; 2], #[serde(default = "config::week")] wdays: [bool; 7],
    // left out = as before
    dir: Option<String>, max_gb: Option<u64>, #[serde(default)] bring: bool }

/// A new folder is tried out before it is accepted; an unchanged one may be away just now.
async fn folder(app: &App, new: Option<String>, old: String) -> Result<Option<String>, Er> {
    let Some(d) = new.filter(|d| *d != old) else { return Ok(None) };
    let d = tokio::task::spawn_blocking(move || place::accept(&d)).await.map_err(|_| bad("internal"))?.map_err(bad)?;
    app.away.lock().unwrap().remove(std::path::Path::new(&d));
    Ok(Some(d))
}
fn fill(i: CamIn, old: Option<&Camera>, id: String, quota: u64) -> Result<Camera, Er> {
    let max_gb = i.max_gb.unwrap_or(old.map_or(0, |c| c.max_gb));
    if max_gb > 1_000_000 { return Err(bad("bad_number")) }
    if quota > 0 && max_gb > quota { return Err(bad("over_quota")) }
    let name = i.name.trim().to_string();
    if name.is_empty() || name.chars().count() > 60 { return Err(bad("bad_name")) }
    if !(1..=3650).contains(&i.days) { return Err(bad("bad_days")) }
    if i.kinds.iter().any(|k| !ai::KINDS.contains(&k.as_str())) || !(1..=3).contains(&i.sens) || i.zone.len() > 40
        || i.zone.iter().flatten().any(|v| !(0.0..=1.0).contains(v)) { return Err(bad("bad_detect")) }
    let object = i.record && i.mode == "object";
    if object && i.kinds.is_empty() { return Err(bad("no_kinds")) }
    if !["always", "motion", "object", "hours"].contains(&i.mode.as_str()) || i.hours.iter().any(|h| *h > 1439) || !i.wdays.contains(&true) { return Err(bad("bad_hours")) }
    let fix = |new: &str, old: Option<&str>| match old { Some(o) => unmask_url(new, o), None if new.contains(":***@") => Err("need_password"), None => clean_url(new) }.map_err(bad);
    let url = fix(&i.url, old.map(|c| c.url.as_str()))?;
    // the sub stream normally shares the main stream's login
    let sub = i.sub_url.trim();
    let sub_url = if sub.is_empty() { String::new() } else {
        fix(sub, old.map(|c| c.sub_url.as_str()).filter(|s| !s.is_empty())).or_else(|e| unmask_url(sub, &url).map_err(|_| e))?
    };
    Ok(Camera { id, name, url, sub_url, enabled: i.enabled, record: i.record, days: i.days, detect: i.detect || object, kinds: i.kinds, sens: i.sens, zone: i.zone, mode: i.mode, hours: i.hours, wdays: i.wdays,
        folder: old.map(|c| c.folder.clone()).unwrap_or_default(), dir: i.dir.or(old.map(|c| c.dir.clone())).unwrap_or_default(), max_gb, bring: old.is_some_and(|c| c.bring) })
}
/// No picture reaches the detector: it said so lately (it tries again at least every 20 s) and counts none.
fn blind(ai: &Value, id: &str) -> bool {
    ai["lost"][id].as_u64().is_some_and(|t| store::now().saturating_sub(t) < 45) && ai["cams"][id]["fps"].as_f64().unwrap_or(0.) == 0.
}
async fn cams(State(app): S) -> Json<Value> {
    let live = media::streams(&app).await;
    let c = app.cfg.lock().unwrap().clone();
    let err = app.errors.lock().unwrap().clone();
    let ai = app.ai.lock().unwrap().clone();
    // the list may be busy with a long look through the disks: then without the sizes
    let used: HashMap<String, u64> = app.index.try_lock().map(|ix| ix.0.iter().map(|(k, m)| (k.clone(), m.values().map(|s| s.size).sum())).collect()).unwrap_or_default();
    let (away, ev, pushes) = (app.away.lock().unwrap().clone(), app.events.lock().unwrap(), app.pushes.lock().unwrap());
    let list: Vec<Value> = c.cameras.iter().map(|x| {
        let stream = |name: &str| live["items"].as_array().and_then(|a| a.iter().find(|p| p["name"] == name));
        let (main, sub) = (stream(&x.id), stream(&format!("{}_s", x.id)));
        let mut v = json!(x); // its settings, but never a password
        let more = json!({"url": mask_url(&x.url), "sub_url": mask_url(&x.sub_url), "online": main.is_some_and(|p| p["ready"] == true), "tracks": main.map(|p| &p["tracks"]), "sub_tracks": sub.map(|p| &p["tracks"]),
            "used": used.get(&x.id), "away": away.contains(&app.chosen(&c, x)), "ai": ai["cams"][&x.id], "error": err.get(&x.id), "push": pushes.get(&push_key(x)).map(|p| p.1.is_ok()), "blind": blind(&ai, &x.id), "taught": ev.taught(&x.id)});
        if let (Value::Object(v), Value::Object(more)) = (&mut v, more) { v.extend(more) }
        v
    }).collect();
    Json(json!({"cameras": list, "engine": !live.is_null(), "ai": {"model": ai["model"], "ms": ai["ms"], "on": ai["on"], "gpu": ai["gpu"]}}))
}
async fn cam_add(State(app): S, Json(mut i): Json<CamIn>) -> R {
    i.dir = folder(&app, i.dir.take(), String::new()).await?;
    let id = format!("cam{}", secret(4));
    app.update(|c| { if c.cameras.len() >= 64 { return Err(bad("too_many")) } let q = c.max_gb; c.cameras.push(fill(i, None, id.clone(), q)?); Ok(()) })?;
    let (a, cam) = (app.clone(), id.clone());
    tokio::task::spawn_blocking(move || { // it may have found a folder of its name with recordings
        let c = a.cfg.lock().unwrap().clone();
        let roots = a.roots_up(&c);
        let mut ix = a.index.lock().unwrap();
        ix.sort_out(&c);
        for r in roots { ix.scan(&r, true, Some(&cam), &c); }
    });
    Ok(Json(json!({"id": id})))
}
async fn cam_put(State(app): S, Path(id): Path<String>, Json(mut i): Json<CamIn>) -> R {
    let was = app.camera(&id).ok_or(gone("no_camera"))?.dir;
    i.dir = folder(&app, i.dir.take(), was).await?;
    let bring = i.bring;
    app.update(|c| {
        let (g, quota) = (c.clone(), c.max_gb);
        let o = c.cameras.iter_mut().find(|c| c.id == id).ok_or(gone("no_camera"))?;
        let n = fill(i, Some(o), id.clone(), quota)?;
        let moved = app.chosen(&g, &n) != app.chosen(&g, o);
        *o = n;
        if moved { o.bring = bring }
        Ok(())
    })?;
    app.errors.lock().unwrap().remove(&id);
    Ok(done())
}
#[derive(Deserialize)]
struct DelQ { #[serde(default)] recordings: bool }
async fn cam_del(State(app): S, Path(id): Path<String>, Query(q): Query<DelQ>) -> R {
    app.update(|c| {
        let n = c.cameras.len();
        c.cameras.retain(|c| c.id != id);
        if n == c.cameras.len() { Err(gone("no_camera")) } else { Ok(()) }
    })?;
    app.events.lock().unwrap().purge(&app.events_dir, &id, u64::MAX);
    if q.recordings {
        tokio::time::sleep(Duration::from_secs(2)).await; // let the recorder close its last file
        tokio::task::spawn_blocking(move || {
            let c = app.cfg.lock().unwrap().clone();
            let roots = app.roots_up(&c);
            let mut ix = app.index.lock().unwrap();
            for r in &roots { ix.scan(r, true, Some(&id), &c); }
            ix.remove_camera(&roots, &id, &c);
        }).await.ok();
    }
    Ok(done())
}

// ---------- settings and status
#[derive(Deserialize)]
struct SetIn { max_gb: Option<u64>, min_free_gb: Option<u64>, load: Option<u8>, gpu: Option<bool>, frames: Option<bool>, names: Option<bool>,
    /// New general folder: every camera goes there, with its old recordings when `bring` is set.
    dir: Option<String>, #[serde(default)] bring: bool,
    /// Lower the limits of single cameras too when they exceed the new general one.
    #[serde(default)] lower: bool }
async fn storage(State(app): S) -> R { tokio::task::spawn_blocking(move || Json(place::show(&app))).await.map_err(|_| bad("internal")) }
async fn set_get(State(app): S) -> Json<Value> {
    let (free, total) = store::disk(&app.rec);
    let c = app.cfg.lock().unwrap();
    Json(json!({"version": env!("CARGO_PKG_VERSION"), "max_gb": c.max_gb, "min_free_gb": c.min_free_gb, "load": c.load, "gpu": c.gpu, "frames": c.frames, "names": c.names, "free": free, "total": total,
        "used": app.index.lock().unwrap().total(), "space_low": app.space_low.load(Ordering::Relaxed), "udp": app.base_port + 4, "port": app.base_port, "fixed": app.fixed, "icon": app.icon}))
}
#[derive(Deserialize)]
struct PortIn { port: u16 }
/// Checks the new port, keeps it and starts again; the recordings stop for some seconds.
async fn port_put(State(app): S, Json(i): Json<PortIn>) -> R {
    if app.fixed { return Err(bad("port_fixed")) }
    if i.port == app.base_port { return Ok(done()) }
    port::allowed(i.port, app.base_port, &port::packages()).map_err(|e| bad(match e { port::No::Number => "bad_port", port::No::Taken => "port_taken" }))?;
    port::save(&app.var, i.port).map_err(io)?;
    tokio::spawn(async move { tokio::time::sleep(Duration::from_millis(500)).await; app.again.notify_one() }); // after the answer
    Ok(done())
}
async fn lang_list(State(app): S) -> Json<Value> { Json(lang::list(&app.var)) }
async fn lang_get(State(app): S, Path(f): Path<String>) -> R {
    f.strip_suffix(".json").and_then(|c| lang::texts(&app.var, c)).map(|t| Json(Value::Object(t))).ok_or(gone("bad_code"))
}
async fn lang_put(State(app): S, Json(t): Json<serde_json::Map<String, Value>>) -> R {
    lang::load(&app.var, t).map(Json).map_err(|e| if e == "io" { Er(StatusCode::INTERNAL_SERVER_ERROR, "io") } else { bad(e) })
}
async fn lang_del(State(app): S, Path(c): Path<String>) -> Json<Value> { lang::drop(&app.var, &c); done() }
async fn set_put(State(app): S, Json(i): Json<SetIn>) -> R {
    if i.max_gb.is_some_and(|m| m > 1_000_000) || i.min_free_gb.is_some_and(|m| !(1..=100_000).contains(&m)) || i.load.is_some_and(|l| !(1..=3).contains(&l)) { return Err(bad("bad_number")) }
    let was = app.cfg.lock().unwrap().dir.clone();
    let own = i.dir.is_some();
    let mut dir = folder(&app, i.dir, was).await?;
    if dir.as_deref() == app.rec.to_str() { dir = Some(String::new()) } // the package's own folder, chosen by name
    app.update(|c| {
        if let Some(m) = i.max_gb {
            if m > 0 { for x in c.cameras.iter_mut().filter(|x| x.max_gb > m) { if !i.lower { return Err(bad("cam_over")) } x.max_gb = m } }
            c.max_gb = m;
        }
        if own {
            let old = c.clone();
            if let Some(d) = dir { c.dir = d }
            for n in 0..c.cameras.len() {
                let was = app.chosen(&old, &old.cameras[n]);
                c.cameras[n].dir = String::new();
                if app.chosen(c, &c.cameras[n]) != was { c.cameras[n].bring = i.bring }
            }
        }
        fn put<T>(to: &mut T, new: Option<T>) { if let Some(v) = new { *to = v } }
        put(&mut c.min_free_gb, i.min_free_gb); put(&mut c.load, i.load); put(&mut c.gpu, i.gpu); put(&mut c.frames, i.frames); put(&mut c.names, i.names);
        Ok(())
    })?;
    Ok(done())
}

// ---------- recordings
#[derive(Deserialize)]
struct RecQ { from: u64, to: u64 }
async fn rec_list(State(app): S, Path(cam): Path<String>, Query(q): Query<RecQ>) -> Json<Value> {
    let v = tokio::task::spawn_blocking(move || {
        let c = app.cfg.lock().unwrap().clone();
        let roots = app.roots_up(&c);
        let mut ix = app.index.lock().unwrap();
        for r in roots { ix.scan(&r, false, Some(&cam), &c); }
        ix.0.get(&cam).map(|m| m.values().filter(|s| s.e > q.from && s.s < q.to && s.size > 0).cloned().collect::<Vec<_>>()).unwrap_or_default()
    }).await.unwrap_or_default();
    Json(json!(v))
}
/// The exact start of a recording: the recorder notes it in the file, the name has only whole seconds.
fn exact(head: &[u8], s: u64) -> f64 {
    let at = head.windows(4).position(|w| w == b"mtxi").and_then(|i| head.get(i + 4 + 36..i + 4 + 44)).map(|b| i64::from_be_bytes(b.try_into().unwrap()) as f64 / 1e9);
    at.filter(|t| (t - s as f64).abs() < 2.).unwrap_or(s as f64)
}
fn recording(app: &App, cam: &str, s: u64) -> Result<store::Seg, Er> { app.index.lock().unwrap().0.get(cam).and_then(|m| m.get(&s)).cloned().ok_or(gone("no_recording")) }
async fn send(p: PathBuf, req: Request) -> Response { tower_http::services::ServeFile::new(p).oneshot(req).await.unwrap().map(Body::new) }
async fn rec_boxes(State(app): S, Path((cam, s)): Path<(String, u64)>) -> Result<Response, Er> {
    let store::Seg { path: p, e, .. } = recording(&app, &cam, s)?;
    let text = tokio::task::spawn_blocking(move || {
        let mut head = vec![];
        if let Ok(f) = std::fs::File::open(p) { let _ = std::io::Read::read_to_end(&mut std::io::Read::take(f, 8192), &mut head); }
        let start = exact(&head, s);
        format!("{{\"start\":{start:.3},\"rows\":{}}}", ai::boxes(&app.events_dir, &cam, start - 15., e as f64 + 15.))
    }).await.unwrap_or_default();
    Ok(([(header::CONTENT_TYPE, "application/json")], text).into_response())
}
async fn rec_file(State(app): S, Path((cam, s)): Path<(String, u64)>, req: Request) -> Result<Response, Er> {
    let p = recording(&app, &cam, s)?.path;
    let name = p.file_name().unwrap().to_string_lossy().into_owned();
    let folder = p.ancestors().nth(2).and_then(|d| d.file_name()).map(|d| config::encode(&d.to_string_lossy())).unwrap_or_default();
    let dl = req.uri().query() == Some("download");
    let mut r = send(p, req).await;
    if dl { r.headers_mut().insert(header::CONTENT_DISPOSITION, HeaderValue::from_str(&format!("attachment; filename=\"{cam}_{name}\"; filename*=UTF-8''{folder}_{name}")).unwrap()); }
    Ok(r)
}

// ---------- events
#[derive(Deserialize)]
struct EvQ { #[serde(default)] cam: String, #[serde(default)] kind: String, #[serde(default)] from: u64, #[serde(default = "far")] to: u64, #[serde(default = "many")] limit: usize, #[serde(default)] brief: u8 }
impl EvQ { fn time(&self, e: &ai::Event) -> bool { e.end > self.from && e.start < self.to } }
fn far() -> u64 { u64::MAX }
fn many() -> usize { 60 }
async fn ev_list(State(app): S, Query(q): Query<EvQ>) -> Json<Value> {
    let ev = app.events.lock().unwrap();
    let mut v: Vec<&ai::Event> = ev.map.iter().filter(|(c, _)| q.cam.is_empty() || **c == q.cam)
        .flat_map(|(_, m)| m.values().rev().filter(|e| (q.kind.is_empty() || ev.shown(e) == q.kind) && q.time(e)).take(q.limit.min(20_000))).collect();
    v.sort_by_key(|e| std::cmp::Reverse(e.id));
    v.truncate(q.limit.min(20_000));
    // a whole day for the playback page: as few bytes as possible, phones read it too
    if q.brief > 0 {
        let m = |v: f32| (v * 1000.).round() as i32;
        // the last value is the kind it was recognised as, under which its picture is found
        let k = |s: &str| ai::KINDS.iter().position(|k| *k == s);
        return Json(v.iter().filter(|e| ev.shown(e) != "none").map(|e| json!([e.id, k(ev.shown(e)), e.end.saturating_sub(e.start), e.count, (e.score * 100.).round() as i32, !e.img.is_empty() as u8, m(e.rect[0]), m(e.rect[1]), m(e.rect[2]), m(e.rect[3]), k(&e.kind)])).collect())
    }
    Json(v.iter().map(|e| { let mut o = json!(e); if let Some(s) = ev.said(e) { o["said"] = json!(s) } o }).collect())
}
#[derive(Deserialize)]
struct Said { said: String }
/// The user says what an event really was; empty takes it back.
async fn ev_said(State(app): S, Path((cam, id, kind)): Path<(String, u64, String)>, Json(b): Json<Said>) -> R {
    if !(ai::KINDS.contains(&b.said.as_str()) || ["none", "skip", ""].contains(&b.said.as_str())) { return Err(bad("bad_kind")) }
    if !app.events.lock().unwrap().answer(&app.events_dir, &cam, id, &kind, &b.said, store::now()).map_err(io)? { return Err(gone("no_event")) }
    app.lessons.add(&cam);
    Ok(done())
}
async fn ev_unsure(State(app): S, Query(q): Query<EvQ>) -> Json<Value> {
    let cams: Vec<String> = app.cfg.lock().unwrap().cameras.iter().filter(|c| c.detect && (q.cam.is_empty() || c.id == q.cam)).map(|c| c.id.clone()).collect();
    Json(json!(app.events.lock().unwrap().unsure(&cams, store::now(), |e| (q.kind.is_empty() || e.kind == q.kind) && q.time(e))))
}
async fn ev_forget(State(app): S, Path(cam): Path<String>) -> R {
    app.camera(&cam).ok_or(gone("no_camera"))?;
    app.events.lock().unwrap().forget(&app.events_dir, &cam).map_err(io)?;
    app.lessons.add(&cam);
    Ok(done())
}
#[derive(Deserialize)]
struct NowQ { after: Option<u64> }
/// With `after` the answer comes as soon as there is something newer, or after some seconds.
async fn ev_now(State(app): S, Query(q): Query<NowQ>) -> Json<Value> {
    if let Some(a) = q.after { let mut said = app.said.subscribe(); let _ = tokio::time::timeout(Duration::from_secs(4), said.wait_for(|n| *n != a)).await; }
    let seq = *app.said.borrow();
    let mut v = { let n = app.now.lock().unwrap(); if n.0.elapsed() >= Duration::from_secs(5) { json!({"cams": {}}) } else { n.1.clone() } };
    let c = app.cfg.lock().unwrap();
    v["seq"] = json!(seq); v["frames"] = json!(c.frames); v["names"] = json!(c.names); // wishes for the screen reach every open page this way
    // recording only for chosen kinds: other movement, such as leaves, is not wanted on the screen either
    for c in c.cameras.iter().filter(|c| c.record && c.mode == "object") {
        if let Some(o) = v["cams"].get_mut(&c.id) { o["motion"] = json!(false); o["moves"] = json!([]); }
    }
    Json(v)
}
async fn ev_img(State(app): S, Path((cam, id, kind)): Path<(String, u64, String)>, req: Request) -> Result<Response, Er> {
    let p = app.events.lock().unwrap().picture(&app.events_dir, &cam, id, &kind).ok_or(gone("no_picture"))?;
    Ok(send(p, req).await)
}

async fn cam_still(State(app): S, Path(cam): Path<String>) -> Response {
    match ai::still(&app, &cam).await {
        Some(b) => ([(header::CONTENT_TYPE, "image/jpeg"), (header::CACHE_CONTROL, "no-store")], b).into_response(),
        None => StatusCode::NO_CONTENT.into_response(), // nothing wrong: the video comes by itself
    }
}

// ---------- live video, relayed so that MediaMTX itself is never exposed
async fn relay(app: &App, port: u16, path: &str, req: Request) -> Response {
    let q = req.uri().query().map(|q| format!("?{q}")).unwrap_or_default();
    let mut b = app.http.request(req.method().clone(), format!("http://127.0.0.1:{}/{path}{q}", app.base_port + port));
    for k in [header::CONTENT_TYPE, header::RANGE] { if let Some(v) = req.headers().get(&k) { b = b.header(k, v) } }
    if req.method() == Method::POST {
        let Ok(body) = axum::body::to_bytes(req.into_body(), 1 << 20).await else { return bad("too_large").into_response() };
        b = b.body(body);
    }
    match b.send().await {
        Ok(r) => {
            let mut o = Response::builder().status(r.status());
            for k in [header::CONTENT_TYPE, header::CONTENT_LENGTH, header::CACHE_CONTROL] { if let Some(v) = r.headers().get(&k) { o = o.header(k, v) } }
            o.body(Body::from_stream(r.bytes_stream())).unwrap()
        }
        Err(_) => Er(StatusCode::BAD_GATEWAY, "engine").into_response(),
    }
}
fn known(app: &App, id: &str) -> bool { app.camera(id.strip_suffix("_s").unwrap_or(id)).is_some() }
async fn whep(State(app): S, Path(id): Path<String>, req: Request) -> Response {
    if !known(&app, &id) { return gone("no_camera").into_response() }
    relay(&app, 3, &format!("{id}/whep"), req).await
}
async fn hls(State(app): S, Path((id, f)): Path<(String, String)>, req: Request) -> Response {
    if !known(&app, &id) || !ai::plain(&f) { return gone("no_camera").into_response() }
    relay(&app, 2, &format!("{id}/{f}"), req).await
}

/// The same for the player built into Safari, which wants low latency only over HTTPS: without the newest bits.
async fn flat(s: S, p: Path<(String, String)>, req: Request) -> Response {
    let list = p.1.ends_with(".m3u8");
    let r = hls(s, p, req).await;
    if !list || !r.status().is_success() { return r }
    let Ok(b) = axum::body::to_bytes(r.into_body(), 1 << 20).await else { return StatusCode::BAD_GATEWAY.into_response() };
    let t: String = String::from_utf8_lossy(&b).lines().filter(|l| !["#EXT-X-PART", "#EXT-X-SERVER-CONTROL", "#EXT-X-PRELOAD-HINT", "#EXT-X-SKIP"].iter().any(|k| l.starts_with(k))).flat_map(|l| [l, "\n"]).collect();
    ([(header::CONTENT_TYPE, "application/vnd.apple.mpegurl")], t).into_response()
}
fn push_key(c: &Camera) -> String { format!("{} {}", c.url, c.sub_url) }
/// Somebody has just begun to watch: ask the camera for a full picture.
async fn full(State(app): S, Path(id): Path<String>) -> Json<Value> {
    let (cam, sub) = id.strip_suffix("_s").map_or((id.as_str(), false), |c| (c, true));
    let p = app.camera(cam).filter(|c| c.enabled).and_then(|c| app.pushes.lock().unwrap().get(&push_key(&c))?.1.clone().ok());
    let Some(p) = p else { return Json(json!({"asked": false})) };
    {   let mut l = app.pushed.lock().unwrap();
        if l.get(&id).is_some_and(|t| t.elapsed() < Duration::from_millis(400)) { return Json(json!({"asked": true})) }
        l.insert(id.clone(), Instant::now()); }
    let r = p.now(sub).await;
    if let Err(e) = r { println!("{cam}: no full picture on request: {e}") }
    Json(json!({"asked": r.is_ok()}))
}
/// Finds out in advance which cameras do what they are asked, so that nobody waits for that.
async fn seek_pushes(app: Arc<App>) {
    loop {
        let cams: Vec<Camera> = app.cfg.lock().unwrap().cameras.iter().filter(|c| c.enabled).cloned().collect();
        app.pushes.lock().unwrap().retain(|k, _| cams.iter().any(|c| push_key(c) == *k));
        for c in cams {
            let k = push_key(&c);
            // a refused login is never tried again: cameras lock the account after a few
            if app.pushes.lock().unwrap().get(&k).is_some_and(|p| match p.1 { Ok(_) | Err("cam_auth") => true, Err(_) => p.0.elapsed() < Duration::from_secs(300) }) { continue }
            let Some((host, user, pass)) = config::login_of(&c.url) else { continue };
            let Ok(ip) = host.parse::<std::net::Ipv4Addr>() else { continue }; if !onvif::local(ip) { continue }
            let r = tokio::time::timeout(Duration::from_secs(40), onvif::Push::find(ip, &user, &pass, &c.url, &c.sub_url)).await.unwrap_or(Err("cam_none"));
            println!("{}: full picture on request: {}", c.id, r.as_ref().map_or_else(|e| *e, |_| "yes"));
            app.pushes.lock().unwrap().insert(k, (Instant::now(), r.map(Arc::new)));
        }
        tokio::time::sleep(Duration::from_secs(20)).await;
    }
}

/// The parts of the page, as they are and packed by `build.rs`. The browser keeps them and only asks whether they are still
/// the same: through a phone network the player alone took most of the wait.
async fn page(req: Request) -> Response {
    macro_rules! packed { ($path:literal, $name:literal) => { (include_bytes!($path), Some(include_bytes!(concat!(env!("OUT_DIR"), "/", $name)))) } }
    let (kind, (plain, small)): (&'static str, (&'static [u8], Option<&'static [u8]>)) = match req.uri().path() {
        "/" => ("text/html; charset=utf-8", (include_bytes!("../../web/index.html"), None)),
        "/app.js" => ("text/javascript; charset=utf-8", packed!("../../web/app.js", "app.js.gz")),
        "/style.css" => ("text/css; charset=utf-8", packed!("../../web/style.css", "style.css.gz")),
        "/hls.js" => ("text/javascript; charset=utf-8", packed!("../../vendor/hls/package/dist/hls.min.js", "hls.min.js.gz")),
        "/icon.png" => ("image/png", (include_bytes!("../../spk/PACKAGE_ICON_256.PNG"), None)),
        "/manifest.json" => ("application/json", (include_bytes!("../../web/manifest.json"), None)),
        _ => return StatusCode::NOT_FOUND.into_response(),
    };
    let asks = |k: header::HeaderName, what: &str| req.headers().get(k).and_then(|v| v.to_str().ok()).is_some_and(|v| v.contains(what));
    let small = small.filter(|_| asks(header::ACCEPT_ENCODING, "gzip"));
    let body = small.unwrap_or(plain);
    let tag = format!("{:016x}", place::mark(body));
    let mut r = if asks(header::IF_NONE_MATCH, &tag) { StatusCode::NOT_MODIFIED.into_response() } else { ([(header::CONTENT_TYPE, kind)], body).into_response() };
    if small.is_some() && r.status() == StatusCode::OK { r.headers_mut().insert(header::CONTENT_ENCODING, HeaderValue::from_static("gzip")); }
    r.headers_mut().insert(header::ETAG, HeaderValue::from_str(&format!("\"{tag}\"")).unwrap());
    r.headers_mut().insert(header::VARY, HeaderValue::from_static("accept-encoding"));
    r
}

/// The log must never fill the system volume, however long the app runs: beyond this size it begins anew, the last part is kept.
fn trim_log(p: &std::path::Path) {
    if !std::fs::metadata(p).is_ok_and(|m| m.len() > 5_000_000) { return }
    // DSM's shell opened it to append, so writing goes on at the new end
    let r = std::fs::copy(p, p.with_extension("log.1")).and_then(|_| std::fs::OpenOptions::new().write(true).open(p)?.set_len(0));
    if let Err(e) = r { println!("cannot shorten the log: {e}") }
}

async fn janitor(app: Arc<App>) {
    let mut known = std::collections::HashSet::new();
    loop {
        let a = app.clone();
        known = tokio::task::spawn_blocking(move || {
            if let Some(l) = &a.log { trim_log(l) }
            place::tidy(&a);
            let c = a.cfg.lock().unwrap().clone();
            // disks may be slow to answer: ask them before anything is locked
            let before = known.clone();
            let back = place::look(&a, &c, &mut known);
            if before.iter().any(|r| !known.contains(r)) || !back.is_empty() { a.changed.notify_one(); }
            let mut ix = a.index.lock().unwrap();
            for r in before.iter().filter(|r| !known.contains(*r)) { ix.forget(r); }
            for r in a.roots_up(&c) { ix.scan(&r, back.contains(&r), None, &c); }
            {
                let w = a.watch.lock().unwrap();
                for cam in c.cameras.iter().filter(|c| c.gated()) { if let Some(w) = w.get(&cam.id).filter(|w| w.gate() == cam.mode) { ix.judge(&cam.id, w) } }
            }
            {
                let mut ev = a.events.lock().unwrap();
                let gone = !a.away.lock().unwrap().is_empty(); // the oldest recording is not known then
                for cam in c.cameras.iter().filter(|c| !gone || c.max_gb == 0 && c.days < config::FOREVER) { ev.purge(&a.events_dir, &cam.id, ix.events_limit(cam, store::now())); }
            }
            let low = ix.clean(&c, &mut place::disks(&a, &c), store::now());
            if low != a.space_low.swap(low, Ordering::Relaxed) { println!("space low: {low}"); }
            known
        }).await.unwrap_or_default();
        let _ = tokio::time::timeout(Duration::from_secs(60), app.renamed.notified()).await;
    }
}

#[tokio::main(worker_threads = 2)]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let env = |k: &str, d: &str| std::env::var(k).unwrap_or_else(|_| d.to_string());
    unsafe { libc::umask(0o027) };
    let var = PathBuf::from(env("NS_VAR", "./var"));
    let rec = PathBuf::from(env("NS_REC", "./recordings"));
    std::fs::create_dir_all(&var)?;
    std::fs::create_dir_all(&rec).map_err(|e| format!("cannot use recording folder {}: {e}", rec.display()))?;
    let rec = std::fs::canonicalize(&rec)?; // DSM gives a link; the real path tells the volume
    let fixed = std::env::var("NS_PORT").ok();
    let base_port: u16 = match &fixed { Some(p) => p.parse()?, None => port::choose(&var, &port::packages(), Duration::from_secs(12)) };
    let icon = std::env::var_os("NS_UI").is_none_or(|u| port::icon(std::path::Path::new(&u), base_port));
    let events_dir = PathBuf::from(env("NS_EVENTS", "./events"));
    let mut events = ai::Events::default();
    events.load(&events_dir);
    let cfg = Config::load(&var.join("config.json"))?;
    let app = Arc::new(App {
        var, rec, base_port, fixed: fixed.is_some(), icon, events_dir, cfg: Mutex::new(cfg), events: Mutex::new(events), api_key: secret(24), log: std::env::var_os("NS_LOG").map(PathBuf::from),
        ai: Mutex::new(json!({})), now: Mutex::new((Instant::now(), json!({"cams": {}}))), said: tokio::sync::watch::channel(0).0,
        again: Default::default(), changed: Default::default(), changed_ai: Default::default(), renamed: Default::default(), applied: Default::default(), errors: Default::default(),
        stills: Default::default(), lessons: Default::default(), pushes: Default::default(), pushed: Default::default(), watch: Default::default(), worker: Default::default(),
        index: Default::default(), away: Default::default(), halted: Default::default(), space_low: Default::default(), sessions: Default::default(), fails: Default::default(),
        http: reqwest::Client::builder().no_proxy().connect_timeout(Duration::from_secs(3)).redirect(reqwest::redirect::Policy::limited(3)).build()?,
    });
    let private = Router::new()
        .route("/api/logout", post(logout)).route("/api/password", post(password))
        .route("/api/cameras", get(cams).post(cam_add)).route("/api/cameras/{id}", put(cam_put).delete(cam_del))
        .route("/api/seek", post(seek)).route("/api/streams", post(streams)).route("/api/cameras/{id}/streams", post(cam_streams))
        .route("/api/settings", get(set_get).put(set_put))
        .route("/api/port", put(port_put)).route("/api/lang", put(lang_put)).route("/api/lang/{code}", delete(lang_del)).route("/api/storage", get(storage))
        .route("/api/rec/{cam}", get(rec_list)).route("/api/rec/{cam}/{start}", get(rec_file)).route("/api/boxes/{cam}/{start}", get(rec_boxes))
        .route("/api/events", get(ev_list)).route("/api/now", get(ev_now)).route("/api/still/{cam}", get(cam_still)).route("/api/events/{cam}/{id}/{kind}", get(ev_img).post(ev_said)).route("/api/unsure", get(ev_unsure)).route("/api/taught/{cam}", delete(ev_forget))
        .route("/live/{id}/whep", post(whep)).route("/live/{id}/{file}", get(hls)).route("/flat/{id}/{file}", get(flat)).route("/api/full/{id}", post(full))
        .layer(middleware::from_fn_with_state(app.clone(), guard));
    let router = Router::new().merge(private)
        .route("/lang", get(lang_list)).route("/lang/{file}", get(lang_get)).route("/api/me", get(me)).route("/api/setup", post(setup)).route("/api/login", post(login))
        .fallback(get(page)).layer(middleware::from_fn(headers)).with_state(app.clone());
    let l = tokio::net::TcpListener::bind(("0.0.0.0", base_port)).await?;
    println!("NextSurveillance {} listening on port {base_port}", env!("CARGO_PKG_VERSION"));
    {   // before the recorder starts
        let c = app.cfg.lock().unwrap().clone();
        place::look(&app, &c, &mut Default::default());
        if c.cameras.iter().any(|c| c.folder.is_empty()) { let _ = app.update(|_| Ok(())); }
        place::tidy(&app);
    }
    let sup = tokio::spawn(media::supervise(app.clone(), env("NS_MTX", "./mediamtx")));
    tokio::spawn(media::sync(app.clone()));
    let see = tokio::spawn(ai::supervise(app.clone(), PathBuf::from(env("NS_HOME", "."))));
    tokio::spawn(janitor(app.clone()));
    tokio::spawn(seek_pushes(app.clone()));
    tokio::spawn(place::mover(app.clone()));
    let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    let mut again = false;
    tokio::select! {
        r = axum::serve(l, router.into_make_service_with_connect_info::<SocketAddr>()) => r?,
        _ = term.recv() => {}
        _ = app.again.notified() => again = true,
        _ = tokio::signal::ctrl_c() => {}
    }
    // ask the detector first: killed outright it would look like a crash of the graphics unit
    let pid = app.worker.load(Ordering::Relaxed);
    if pid > 0 {
        unsafe { libc::kill(pid, libc::SIGTERM); }
        for _ in 0..30 { if app.worker.load(Ordering::Relaxed) != pid { break } tokio::time::sleep(Duration::from_millis(100)).await }
    }
    sup.abort();
    see.abort();
    if again {
        println!("starting again on another port");
        let _ = (sup.await, see.await); tokio::time::sleep(Duration::from_millis(500)).await; // their programs are gone by then
        while unsafe { libc::waitpid(-1, std::ptr::null_mut(), libc::WNOHANG) } > 0 {}
        // the same process goes on, so DSM sees a package that never stopped
        let e = std::os::unix::process::CommandExt::exec(std::process::Command::new(std::env::current_exe()?).args(std::env::args_os().skip(1)));
        return Err(e.into());
    }
    println!("stopped");
    Ok(())
}

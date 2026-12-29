//! Object detection worker. Reads one JSON configuration per line on stdin,
//! writes one JSON message per line on stdout. Runs apart from the recorder, at
//! low priority, so detection can never disturb recording.
mod gpu;
mod taught;
mod vision;
use ort::{environment::Environment, session::Session, value::Tensor};
use base64::{engine::general_purpose::STANDARD as B64, Engine};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{collections::HashMap, io::{BufRead, Read, Write}, os::unix::process::CommandExt, path::{Path, PathBuf}, process::{Command, Stdio},
    sync::{atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed}, Arc, Condvar, Mutex}, time::{Duration, Instant, SystemTime, UNIX_EPOCH}};
use taught::Taught;
use vision::*;

#[derive(Clone, Deserialize, PartialEq)]
struct Cam { id: String, url: String, slow: bool, kinds: Vec<String>, min: f32, zone: Vec<[f32; 2]>,
    /// What decides about keeping the recording: "", "motion" or "object".
    gate: String }
#[derive(Deserialize)]
struct Conf { cams: Vec<Cam>,
    /// How much of the time may be spent looking: 1 = light, 2 = medium, 3 = no limit.
    #[serde(default = "full")] load: u8 }
fn full() -> u8 { 3 }
/// Somebody opens the live page: the newest picture of these cameras is wanted.
#[derive(Deserialize)]
struct Ask { still: Vec<String> }
/// The user has said something about events of these cameras.
#[derive(Deserialize)]
struct Told { taught: Vec<String> }
/// Lets short bursts run at full speed and limits only what goes on for longer.
/// Quiet moments are saved up, so somebody who appears is looked at without delay.
struct Budget { credit: f64, at: Instant }
impl Budget {
    const SAVED: f64 = 3.; // seconds of work
    fn share(load: u32) -> f64 { match load { 1 => 0.3, 3 => 1., _ => 0.55 } }
    /// May the next look start?
    fn ready(&mut self, load: u32, now: Instant) -> bool {
        self.credit = (self.credit + (now - self.at).as_secs_f64() * Self::share(load)).min(Self::SAVED);
        self.at = now;
        load >= 3 || self.credit > 0.
    }
    fn spend(&mut self, work: Duration) { self.credit = (self.credit - work.as_secs_f64()).max(-Self::SAVED) }
}

struct Shot { frame: Vec<u8>, motion: Motion, t: f64 }
struct Feed { cam: Cam, stop: AtomicBool, shot: Mutex<Option<Shot>>,
    /// A recent picture and its moment, for whoever opens the live page.
    still: Mutex<(Vec<u8>, f64)>,
    /// The moment since the last look when most was moving: whoever passes quickly is gone when it is this camera's turn.
    peak: Mutex<Option<Shot>>,
    /// An event is going on, so the recording is kept anyway; and when the last such moment was looked at (ms).
    busy: AtomicBool, peaked: AtomicU64, frames: AtomicU32, runs: AtomicU32,
    /// Unix milliseconds of the last picture and of the last movement.
    seen: AtomicU64, stir: AtomicU64, spots: Mutex<Vec<Rect>>,
    /// Milliseconds between two looks: quick only while something travels through the picture.
    pace: AtomicU32,
    /// Something in the picture is not decided yet: go on looking although nothing moves.
    unsure: AtomicBool,
    /// Places not worth a hurry, from `Dull`.
    dull: Mutex<Option<Vec<bool>>> }
/// A graphics unit does the looking: there is time for more pictures and more looks.
static FAST: AtomicBool = AtomicBool::new(false);
/// The model is loaded; before that there is no use in decoding.
static LOADED: AtomicBool = AtomicBool::new(false);
impl Feed {
    /// The picture to look at: the newest, but first the best moment before it if what moved then is gone.
    fn next(&self) -> Option<Shot> {
        let mut new = self.shot.lock().unwrap(); let n = new.as_ref()?;
        if let Some(p) = self.peak.lock().unwrap().take() {
            // each of these costs the newest picture its turn: rarely while something is followed already
            let rested = p.t - self.peaked.load(Relaxed) as f64 / 1000. > if self.busy.load(Relaxed) { 3. } else { 0.4 };
            if rested && p.t < n.t && p.motion.burst >= 6 && p.motion.burst >= 2 * n.motion.burst { self.peaked.store((p.t * 1000.) as u64, Relaxed); return Some(p) }
        }
        new.take()
    }
}
type Wake = Arc<(Mutex<bool>, Condvar)>;

fn now() -> f64 { SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs_f64() }
fn say(v: Value) {
    let mut o = std::io::stdout().lock();
    if writeln!(o, "{v}").and_then(|_| o.flush()).is_err() { std::process::exit(0) } // the manager is gone
}

/// Hands over the newest picture; an old one says nothing about now, so then there is none.
fn still(f: &Feed) {
    let (frame, t) = { let s = f.still.lock().unwrap(); (s.0.clone(), s.1) };
    let mut jpg = vec![];
    if (now() - t).abs() < if f.cam.slow { 15. } else { 5. } {
        if let Err(e) = jpeg_encoder::Encoder::new(&mut jpg, 60).encode(&frame, W as u16, H as u16, jpeg_encoder::ColorType::Bgr) { eprintln!("cannot make picture: {e}"); jpg.clear() }
    }
    say(json!({"t": "still", "cam": f.cam.id, "jpg": B64.encode(jpg)}));
}

/// Decode one camera and hand over the newest picture whenever something moves.
fn read_camera(feed: Arc<Feed>, ff: PathBuf, wake: Wake) {
    let c = &feed.cam;
    let size = W * H * 3;
    while !feed.stop.load(Relaxed) && !LOADED.load(Relaxed) { std::thread::sleep(Duration::from_millis(50)) }
    while !feed.stop.load(Relaxed) {
        let fast = FAST.load(Relaxed);
        let mut cmd = Command::new(&ff);
        cmd.args(["-hide_banner", "-loglevel", "error", "-nostdin", "-threads", "1", "-fflags", "nobuffer", "-flags", "low_delay"]);
        if c.slow { cmd.args(["-skip_frame", "nokey"]); }
        // The picture is stretched to 16:9: the 704x576 sub streams common on cameras are squeezed 16:9 anyway.
        // Pictures are only ever dropped, never repeated: the "fps" filter fills gaps, and a camera
        // whose clock jumps by half an hour makes it produce thousands of pictures and eat all memory.
        let few = if c.slow { String::new() } else { format!("select='isnan(prev_selected_t)+gte(t-prev_selected_t,{})+lt(t,prev_selected_t)',", if fast { 0.075 } else { 0.19 }) };
        let vf = format!("{few}scale={W}:{H}:flags=fast_bilinear");
        cmd.args(["-rtsp_transport", "tcp", "-timeout", "15000000", "-i", &c.url, "-an", "-vf", &vf, "-fps_mode", "passthrough", "-pix_fmt", "bgr24", "-f", "rawvideo", "pipe:1"]);
        cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
        unsafe { cmd.pre_exec(|| {
            libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL);
            // whatever a camera sends, one decoder must never endanger the whole NAS
            let most = libc::rlimit { rlim_cur: 1536 << 20, rlim_max: 1536 << 20 };
            libc::setrlimit(libc::RLIMIT_AS, &most);
            Ok(())
        }); }
        let mut why = match cmd.spawn() {
            Ok(mut ch) => {
                let mut out = ch.stdout.take().unwrap();
                let mut err = ch.stderr.take().unwrap();
                let errs = std::thread::spawn(move || { // keep reading, or ffmpeg would block; remember the last line
                    let mut last = String::new();
                    for l in std::io::BufReader::new(&mut err).split(b'\n').map_while(Result::ok) { last = String::from_utf8_lossy(&l).trim_end().to_string() } // not lines(): one odd byte would end the reading
                    last
                });
                let (mut m, mut buf, mut last, mut hot, mut n) = (Motion::new(&c.zone), vec![0u8; size], 0f64, 0f64, 0u32);
                let (mut level, mut felt) = (Level::None, 0f64);
                while !feed.stop.load(Relaxed) && fast == FAST.load(Relaxed) && out.read_exact(&mut buf).is_ok() {
                    feed.frames.fetch_add(1, Relaxed);
                    n += 1;
                    if let Some(d) = feed.dull.lock().unwrap().take() { m.dull = d }
                    let t = now();
                    { let mut s = feed.still.lock().unwrap(); if c.slow || t - s.1 >= 0.5 || t < s.1 { s.0.clear(); s.0.extend_from_slice(&buf); s.1 = t } }
                    // movement is always judged about five times a second, whatever the number of pictures
                    if !fast || c.slow || t - felt >= 0.15 {
                        felt = t;
                        level = m.update(&buf, if c.slow { 0.2 } else { 0.05 });
                        if level == Level::New {
                            hot = t;
                            let mut p = feed.peak.lock().unwrap();
                            if !c.kinds.is_empty() && p.as_ref().is_none_or(|p| m.burst > p.motion.burst || t - p.t > 5.) { *p = Some(Shot { frame: buf.clone(), motion: m.snapshot(), t }) }
                        }
                        if m.stir { feed.stir.store((t * 1000.) as u64, Relaxed); if !m.spots.is_empty() { *feed.spots.lock().unwrap() = m.spots.clone() } }
                    }
                    feed.seen.store((t * 1000.) as u64, Relaxed);
                    if c.kinds.is_empty() { continue } // only movement is wanted
                    let gap = t - last;
                    // full rate while something new moves, a slow look at the usual motion, and a first look at the scene
                    if n <= 4 || (t - hot < 2. && gap * 1000. > feed.pace.load(Relaxed) as f64) || (level == Level::Usual && gap > 2.) || (level == Level::Dull && gap > 4.) || gap > 1. && feed.unsure.load(Relaxed) || gap > 10. /* parked cars come and go */ || (c.slow && level != Level::None) {
                        last = t;
                        let copy = if felt == t { m.snapshot() } else { m.glance(&buf) }; // the movement must belong to this picture
                        *feed.shot.lock().unwrap() = Some(Shot { frame: buf.clone(), motion: copy, t });
                        *wake.0.lock().unwrap() = true; wake.1.notify_one();
                    }
                }
                let _ = ch.kill(); let _ = ch.wait();
                errs.join().unwrap_or_default()
            }
            Err(e) => e.to_string(),
        };
        if feed.stop.load(Relaxed) { return }
        if fast != FAST.load(Relaxed) { continue } // another pace from now on
        why = why.replace(&c.url, "camera");
        say(json!({"t": "lost", "cam": c.id, "why": why}));
        for _ in 0..50 { if feed.stop.load(Relaxed) { return } std::thread::sleep(Duration::from_millis(100)) }
    }
}

/// Why a place gets a second look.
#[derive(PartialEq, Clone, Copy)]
enum Why { Look, Doubt, Type, Check(u32), Prove }

/// One event per camera and kind; people or cars that follow each other join it.
struct Event { start: f64, last: f64, count: usize, best: f32, score: f32, r: Rect, marks: [f32; 4], img: String }
#[derive(Default)]
struct State { tracker: Tracker, open: HashMap<usize, Event>,
    /// Places where a second look found nothing, when, and until when that counts: not for long where something moved,
    /// it may have hidden what is there.
    refused: Vec<(Rect, f64, f64)>, dull: Dull,
    /// When the picture of the last look was taken.
    looked: f64,
    /// Somebody or something wanted was seen in motion, if only for a moment: reason enough to keep the recording.
    glimpse: f64, glimpsed: f64,
    /// Where closer looks went lately, and whose turn it is.
    parts: Vec<(Rect, f64)>, odd: bool,
    /// The last picture with something fleeting in it, for the event.
    before: Option<(Vec<u8>, f64)> }
/// When a closer look last covered this place, 0 = not lately.
fn waited(parts: &[(Rect, f64)], r: &Rect) -> f64 {
    let c = r.center();
    parts.iter().rev().find(|(p, _)| c.0 >= p.x1 && c.0 <= p.x2 && c.1 >= p.y1 && c.1 <= p.y2).map_or(0., |(_, t)| *t)
}
/// Adds a sighting to the event of its kind, or begins one, and keeps the best picture.
fn sighting(open: &mut HashMap<usize, Event>, events: &Path, cam: &str, b: &Det, n: usize, frame: &[u8], t: f64) {
    let k = b.kind; let mut news = !open.contains_key(&k);
    let e = open.entry(k).or_insert(Event { start: t, last: t, count: 0, best: 0., score: 0., r: b.r, marks: b.marks, img: String::new() });
    e.last = e.last.max(t); e.count = e.count.max(n);
    if value(b) > e.best * 1.15 {
        let dir = events.join(cam).join(day(e.start));
        let img = format!("{}_{}.jpg", (e.start * 1000.) as u64, KINDS[k]);
        let r = std::fs::create_dir_all(&dir).map_err(|e| e.to_string()).and_then(|_| jpeg_encoder::Encoder::new_file(dir.join(&img), 82).map_err(|e| e.to_string()))
            .and_then(|j| j.encode(frame, W as u16, H as u16, jpeg_encoder::ColorType::Bgr).map_err(|e| e.to_string()));
        if let Err(e) = r { eprintln!("cannot save picture: {e}") } else { e.img = img }
        news = true; // the box must always match the saved picture
        e.best = value(b); e.score = b.score; e.r = b.r; e.marks = b.marks;
    }
    if news { tell(cam, k, e, false) }
}
/// An event ends after this many seconds without movement; people pause more than cars.
fn quiet(kind: usize) -> f64 { if kind == 0 { 20. } else { 8. } }
const LONGEST: f64 = 600.;

fn day(t: f64) -> String {
    let (s, mut tm) = (t as libc::time_t, unsafe { std::mem::zeroed::<libc::tm>() });
    unsafe { libc::localtime_r(&s, &mut tm) };
    format!("{:04}-{:02}-{:02}", tm.tm_year + 1900, tm.tm_mon + 1, tm.tm_mday)
}
/// A box in thousandths of the picture.
fn mil(r: &Rect) -> [i32; 4] { [r.x1 / W as f32, r.y1 / H as f32, r.x2 / W as f32, r.y2 / H as f32].map(|v| (v * 1e3).round() as i32) }
fn tell(cam: &str, k: usize, e: &Event, done: bool) {
    let n = |v: f32, m: usize| (v / m as f32 * 1e4).round() / 1e4;
    say(json!({"t": "event", "cam": cam, "id": (e.start * 1000.) as u64, "kind": KINDS[k], "day": day(e.start), "start": e.start as u64, "end": e.last as u64 + 1,
        "count": e.count, "score": (e.score * 100.).round() / 100., "box": [n(e.r.x1, W), n(e.r.y1, H), n(e.r.x2, W), n(e.r.y2, H)], "img": e.img, "done": done,
        "marks": if k % 3 == 0 { e.marks.iter().map(|v| (*v as f64 * 1000.).round() / 1000.).collect::<Vec<_>>() } else { vec![] }}));
}

enum Model { Cpu(Session, usize), Gpu(gpu::Gpu) }
type Failure = Box<dyn std::error::Error>;
fn load(env: &Environment, dir: &Path, name: &str, n: usize, threads: usize) -> Result<Model, Failure> {
    Ok(Model::Cpu(Session::builder(env)?.with_intra_threads(threads)?.with_intra_op_spinning(false)?.commit_from_file(dir.join(name))?, n))
}
const DETR: usize = 384; // the input size tells the two models apart
fn infer(m: &mut Model, frame: &[u8], min: f32) -> Result<Vec<Det>, Failure> {
    let (s, n) = match m {
        Model::Gpu(g) => { let (b, l) = g.run(&prepare_detr(frame, DETR)).inspect_err(|e| gpu::failed(e))?; return Ok(decode_detr(&b, &l, min)) }
        Model::Cpu(s, n) => (s, *n),
    };
    if n == DETR {
        let x = Tensor::from_array(([1usize, 3, n, n], prepare_detr(frame, n)))?;
        let o = s.run(ort::inputs![x])?;
        return Ok(decode_detr(o["pred_boxes"].try_extract_tensor::<f32>()?.1, o["logits"].try_extract_tensor::<f32>()?.1, min));
    }
    let x = Tensor::from_array(([1usize, 3, n, n], prepare(frame, n)))?;
    let o = s.run(ort::inputs![x])?;
    let (_, v) = o[0].try_extract_tensor::<f32>()?;
    Ok(decode(v, n, min))
}

/// The size of people from the events that are kept, and what the user said about them.
fn learned(dir: &Path) -> (Scale, Taught) {
    let said = taught::read(dir, &KINDS, (W as f32, H as f32));
    #[derive(Deserialize)] struct Old { id: u64, kind: String, score: f32, #[serde(rename = "box")] r: [f32; 4] }
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir).into_iter().flatten().flatten().map(|f| f.path()).filter(|p| p.extension().is_some_and(|e| e == "jsonl")).collect();
    files.sort();
    let mut all = std::collections::BTreeMap::new(); // the last line about an event counts
    for f in files.iter().rev().take(60).rev() { for l in std::fs::read_to_string(f).unwrap_or_default().lines() { if let Ok(o) = serde_json::from_str::<Old>(l) { if o.kind == KINDS[0] && !said.contains_key(&(o.id, 0)) { all.insert(o.id, (o.r, o.score)); } } } }
    let mut s = Scale::default();
    for (r, score) in all.values() { s.add(&Rect { x1: r[0] * W as f32, y1: r[1] * H as f32, x2: r[2] * W as f32, y2: r[3] * H as f32 }, *score) }
    // who was confirmed counts even when the model was in doubt; who was no person does not count at all
    for a in said.values().filter(|a| a.said == 0) { s.add(&a.r, 1.) }
    s.fit(); (s, Taught::new(said.values()))
}
fn main() {
    let env = |k: &str| PathBuf::from(std::env::var(k).unwrap_or_else(|_| panic!("{k} is not set")));
    let (models, ff, events) = (env("NS_MODELS"), env("NS_FFMPEG"), env("NS_EVENTS"));
    unsafe { libc::setpriority(libc::PRIO_PROCESS as _, 0, 10); libc::umask(0o027); }
    // Being told to stop, by the package or by a NAS that shuts down, is no failure of the graphics unit.
    unsafe {
        let mut set: libc::sigset_t = std::mem::zeroed(); libc::sigemptyset(&mut set); libc::sigaddset(&mut set, libc::SIGTERM);
        libc::pthread_sigmask(libc::SIG_BLOCK, &set, std::ptr::null_mut()); // before any other thread exists
        std::thread::spawn(move || { let mut n = 0; libc::sigwait(&set, &mut n); gpu::undo(); libc::_exit(0) });
    }
    let wake: Wake = Default::default();
    let feeds: Arc<Mutex<Vec<Arc<Feed>>>> = Default::default();
    let load_now = Arc::new(AtomicU32::new(3));
    let news: Arc<Mutex<Vec<String>>> = Default::default();
    {   // configuration reader: restart only the cameras that changed
        let (feeds, wake, load_now, news) = (feeds.clone(), wake.clone(), load_now.clone(), news.clone());
        std::thread::spawn(move || {
            for l in std::io::stdin().lock().lines().map_while(Result::ok) {
                if let Ok(a) = serde_json::from_str::<Ask>(&l) {
                    let list: Vec<_> = feeds.lock().unwrap().iter().filter(|f| a.still.contains(&f.cam.id)).cloned().collect();
                    for f in list { still(&f) }
                    continue
                }
                if let Ok(a) = serde_json::from_str::<Told>(&l) { news.lock().unwrap().extend(a.taught); continue }
                let Ok(c) = serde_json::from_str::<Conf>(&l) else { eprintln!("bad configuration"); continue };
                load_now.store(c.load as u32, Relaxed);
                let mut f = feeds.lock().unwrap();
                f.retain(|x| c.cams.contains(&x.cam) || { x.stop.store(true, Relaxed); false });
                for cam in c.cams {
                    if f.iter().any(|x| x.cam == cam) { continue }
                    let feed = Arc::new(Feed { cam, stop: false.into(), shot: Mutex::new(None), still: Default::default(), peak: Mutex::new(None), busy: AtomicBool::new(false), peaked: AtomicU64::new(0), frames: 0.into(), runs: 0.into(), seen: 0.into(), stir: 0.into(), spots: Default::default(), pace: 300.into(), unsure: false.into(), dull: Mutex::new(None) });
                    f.push(feed.clone());
                    let (ff, wake) = (ff.clone(), wake.clone());
                    std::thread::spawn(move || read_camera(feed, ff, wake));
                }
            }
            gpu::undo(); // stdin closed: the manager stopped
            unsafe { libc::_exit(0) }
        });
    }

    let threads = (std::thread::available_parallelism().map_or(2, |n| n.get()) / 2).clamp(1, 4);
    let ort = ort::environment::init_from(env("NS_ORT")).expect("onnxruntime").with_telemetry(false).build().expect("onnxruntime");
    let blank = vec![90u8; W * H * 3];
    // The fastest run counts: a NAS that is busy for a moment, as after an installation, is not a slow one.
    let time = |m: &mut Model| -> Result<u64, Failure> { infer(m, &blank, 0.5)?; let mut v = vec![]; for _ in 0..4 { let t = Instant::now(); infer(m, &blank, 0.5)?; v.push(t.elapsed().as_millis() as u64) } Ok(v.into_iter().min().unwrap()) };
    const SLOW: u64 = 350;
    // An Intel graphics unit, if there is one: it leaves the processor nearly free, so it may be slower.
    // `no` says why it is not used although it is there; `look` is false once there is nothing more to wait for.
    let (lib, state) = (std::env::var_os("NS_GPU").map(PathBuf::from), std::env::var_os("NS_GPU_STATE").map(PathBuf::from));
    let mut look = lib.is_some() && state.is_some(); let mut no = String::new();
    let try_gpu = |look: &mut bool, no: &mut String| -> Option<(Model, u64)> {
        if !*look { return None }
        let (lib, state) = (lib.as_ref()?, state.as_ref()?);
        match gpu::present() { Ok(true) => no.clear(), Ok(false) => { no.clear(); return None } Err(e) => { *no = e; return None } }
        *look = false; // one attempt for each start
        if let Some(why) = gpu::blocked(state) { *no = why; return None }
        let r = gpu::Gpu::load(lib, &models, state).map_err(Failure::from).and_then(|g| { let mut m = Model::Gpu(g); let t = time(&mut m)?; Ok((m, t)) });
        match r {
            Ok((m, t)) if t <= 2 * SLOW => Some((m, t)),
            Ok((_, t)) => { gpu::proven(); *no = format!("slow: {t} ms"); None }
            Err(e) => { eprintln!("graphics unit: {e}"); *no = e.to_string(); None }
        }
    };
    let ready = |m: &Model, name: &str, ms: u64, no: &str| say(json!({"t": "ready", "model": name, "ms": ms, "threads": threads, "on": if let Model::Gpu(g) = m { g.name.as_str() } else { "CPU" }, "gpu": no}));
    // Use the accurate model unless this processor is too slow for it.
    let (mut model, mut name, mut ms) = if let Some((m, t)) = try_gpu(&mut look, &mut no) { (m, "rfdetr", t) } else {
        let mut m = load(&ort, &models, "rfdetr_nano.onnx", DETR, threads).expect("model");
        let mut t = time(&mut m).expect("model");
        for _ in 0..5 { if t > SLOW { std::thread::sleep(Duration::from_secs(3)); t = t.min(time(&mut m).expect("model")) } }
        if t > SLOW { m = load(&ort, &models, "yolox_tiny.onnx", 416, threads).expect("model"); t = time(&mut m).expect("model"); (m, "tiny", t) } else { (m, "rfdetr", t) }
    };
    FAST.store(matches!(model, Model::Gpu(_)), Relaxed); LOADED.store(true, Relaxed);
    ready(&model, name, ms, &no);
    let (mut began, mut sought) = (Some(Instant::now()), Instant::now());
    let mut tried = Instant::now();

    let mut states: HashMap<String, State> = HashMap::new();
    let mut told = Instant::now();
    let (mut shown, mut said, mut before) = (Instant::now(), Instant::now(), Value::Null);
    let (mut turn, mut report, mut spent, mut count) = (0usize, Instant::now(), 0u128, 0u128);
    let mut fresh = false; // a look has just ended
    let mut budget = Budget { credit: Budget::SAVED, at: Instant::now() };
    loop {
        // the driver may come after us: when the NAS starts it is loaded some minutes later
        if look && sought.elapsed() > Duration::from_secs(20) {
            let was = no.clone();
            if let Some((m, t)) = try_gpu(&mut look, &mut no) { (model, name, ms, began) = (m, "rfdetr", t, Some(Instant::now())); FAST.store(true, Relaxed); ready(&model, name, ms, &no) } else if no != was { ready(&model, name, ms, &no) }
            sought = Instant::now();
        }
        if matches!(model, Model::Gpu(_)) && began.is_some_and(|b| b.elapsed() > Duration::from_secs(600)) { gpu::proven(); began = None }
        // the small model is for slow processors only: see now and then whether this one was just busy
        if name == "tiny" && tried.elapsed() > Duration::from_secs(600) {
            if let Ok(mut m) = load(&ort, &models, "rfdetr_nano.onnx", DETR, threads) {
                if let Ok(t) = time(&mut m) { if t <= SLOW { (model, name, ms) = (m, "rfdetr", t); ready(&model, name, ms, &no) } }
            }
            tried = Instant::now();
        }
        let ready = budget.ready(load_now.load(Relaxed), Instant::now());
        let list = feeds.lock().unwrap().clone();
        let next = (0..if ready { list.len() } else { 0 }).map(|i| (turn + i) % list.len()).find_map(|i| list[i].next().map(|s| (i, s)));
        if let Some((i, shot)) = next {
            turn = i + 1;
            let feed = &list[i]; let c = &feed.cam;
            let t0 = Instant::now();
            // Whatever is found needs `min` to be believed, but less to keep following something known.
            let low = (c.min - 0.15).max(0.3);
            let st = states.entry(c.id.clone()).or_insert_with(|| { let mut s = State::default(); (s.tracker.scale, s.tracker.taught) = learned(&events.join(&c.id)); s });
            st.tracker.strict = !c.kinds.iter().any(|k| k == "pet");
            let want = |d: &Det| c.kinds.iter().any(|k| k == KINDS[d.kind]);
            let maybe = |d: &Det| want(d) || d.vehicle() && c.kinds.iter().any(|k| k == "bike" || k == "car"); // the type may still change
            let mut closely: (Vec<Rect>, Vec<Rect>) = Default::default(); // looked at closely, and what was suspected there
            let mut checks: Vec<(u32, bool)> = vec![]; // resting people looked at again, and whether they are there
            let mut proofs: Vec<(u32, bool)> = vec![]; // the same for those who stir without going anywhere
            let here_is = |d: &Det| want(d) && d.r.stands(&c.zone);
            let mut glimpse = false;
            let look = infer(&mut model, &shot.frame, low).and_then(|mut all: Vec<Det>| {
                all.retain(maybe);
                single(&mut all);
                if all.iter().any(|d| d.score >= c.min && here_is(d) && shot.motion.within(&d.r) >= 0.1 && !st.tracker.resting(d)) { glimpse = true }
                closely.1 = all.iter().map(|d| d.r).collect();
                // Second look, enlarged, before deciding. Places worth it, most important first:
                // somebody known who is not found any more, a doubtful new sighting, and movement
                // that nothing explains. People who sit or bend down are mostly found only this way,
                // and chairs or pillars that looked like a person are dropped here.
                let known = |all: &[Det], r: &Rect| all.iter().any(|d| d.score >= c.min && d.r.covers(r));
                let followed = |d: &Det| st.tracker.tracks.iter().any(|t| t.present() && t.d.alike(d) && t.d.r.iou(&d.r) > 0.3);
                st.refused.retain(|(r, t, end)| shot.t < *end && (shot.t - t < 5. || shot.motion.within(r) <= 0.1));
                let end = |r: &Rect| shot.t + if shot.motion.within(r) > 0.1 { 5. } else { 60. };
                let mut places: Vec<(Rect, Why)> = st.tracker.tracks.iter().filter(|t| t.present() && want(&t.d) && !known(&all, &t.d.r)).map(|t| (t.d.r, Why::Look)).collect();
                places.extend(st.tracker.tracks.iter().filter(|t| t.doubted(shot.t)).map(|t| (t.d.r, Why::Check(t.id))));
                places.extend(st.tracker.tracks.iter().filter(|t| t.unproven(shot.t)).map(|t| (t.d.r, Why::Prove)));
                let (doubtful, mut all): (Vec<Det>, Vec<Det>) = all.into_iter().partition(|d| d.score < 0.75 && !followed(d));
                places.extend(doubtful.iter().filter(|d| !st.refused.iter().any(|(r, ..)| r.iou(&d.r) > 0.5)).map(|d| (d.r, Why::Doubt)));
                places.extend(all.iter().filter(|d| st.tracker.unsettled(d, shot.t)).map(|d| (d.r, Why::Type)));
                places.extend(shot.motion.hints.iter().filter(|r| !known(&all, r) && !doubtful.iter().any(|d| d.r.covers(r))).map(|r| (*r, Why::Look)));
                // Something that only a closer look finds would claim every one of them, and whoever passes
                // elsewhere would never be found: every other time, the place that waited longest is first.
                st.odd = !st.odd;
                if st.odd { places.sort_by(|a, b| waited(&st.parts, &a.0).total_cmp(&waited(&st.parts, &b.0))) }
                let (mut parts, mut typed, mut nobody): (Vec<Rect>, bool, Vec<(Rect, usize)>) = (vec![], false, vec![]);
                for (r, why) in places {
                    if matches!(why, Why::Type | Why::Check(_) | Why::Prove) || !parts.iter().any(|p| p.iou(&r) > 0. && r.x1 >= p.x1 && r.y1 >= p.y1 && r.x2 <= p.x2 && r.y2 <= p.y2) {
                        // one for finding things (two found no more and took 60% longer), and one for the kind of a vehicle, which is
                        // seldom needed; the rest has its turn with the next picture
                        if if why == Why::Type { typed } else { !parts.is_empty() } { continue }
                        let part = closer(&r, if why == Why::Type { 0.3 } else { 0.42 });
                        let mut near = infer(&mut model, &enlarge(&shot.frame, &part), 0.3)?;
                        if why == Why::Type { settle(&mut all, &near, &part, &r) }
                        if why != Why::Type { for t in st.tracker.tracks.iter().filter(|t| t.open(shot.t) && part.x1 <= t.d.r.x1 && part.y1 <= t.d.r.y1 && part.x2 >= t.d.r.x2 && part.y2 >= t.d.r.y2) {
                            proofs.push((t.id, near.iter().any(|d| d.kind == 0 && d.score >= c.min.max(0.5) && back(&d.r, &part).iou(&t.d.r) > 0.3)));
                        } }
                        if let Why::Check(id) = why {
                            let k = st.tracker.tracks.iter().find(|t| t.id == id).map_or(0, |t| t.d.kind);
                            let there = near.iter().any(|d| (d.kind == k || d.living() && k % 3 == 0) && d.score >= c.min && back(&d.r, &part).iou(&r) > 0.3);
                            if !there { nobody.push((r, k)) }
                            checks.push((id, there));
                        }
                        near.retain(|d| maybe(d) && d.score >= low);
                        merge(&mut all, near.clone(), &part);
                        closely.1.extend(near.iter().map(|d| back(&d.r, &part)));
                        closely.0.push(part);
                        if st.parts.len() >= 12 { st.parts.remove(0); }
                        st.parts.push((part, shot.t));
                        if why == Why::Type { typed = true } else { parts.push(part) }
                    }
                    if why == Why::Doubt && !all.iter().any(|d| d.score >= c.min && d.r.iou(&r) > 0.3) { st.refused.push((r, shot.t, end(&r))) }
                }
                for (r, k) in nobody {
                    let last = st.tracker.tracks.iter().any(|t| t.d.kind == k && t.d.r.iou(&r) > 0.99 && t.strikes > 0);
                    if last { all.retain(|d| d.kind != k || d.r.iou(&r) < 0.3); st.refused.push((r, shot.t, end(&r))) }
                }
                all.retain(maybe);
                single(&mut all);
                Ok(all)
            });
            let dets = match look { Ok(d) => d, Err(e) => { eprintln!("detection failed: {e}"); unsafe { libc::_exit(1) } } };
            if glimpse { st.glimpse = shot.t }
            budget.spend(t0.elapsed()); spent += t0.elapsed().as_millis(); count += 1; feed.runs.fetch_add(1, Relaxed);
            for (id, there) in proofs { st.tracker.proved(id, there, shot.t) }
            for (id, there) in checks { st.tracker.checked(id, there, shot.t) }
            let moving: Vec<Det> = st.tracker.update(&dets, |r| shot.motion.within(r), shot.t, c.slow, c.min).into_iter().filter(here_is).collect();
            let moves = || st.tracker.tracks.iter().filter(|t| t.present() && !t.still && want(&t.d));
            // where everything was in this very picture, for the playback
            let here: Vec<Value> = st.tracker.tracks.iter().filter(|b| b.present() && !b.hidden() && here_is(&b.d))
                .map(|b| { let [x1, y1, x2, y2] = mil(&b.d.r); json!([b.id, b.d.kind, b.active as u8, x1, y1, x2, y2]) }).collect();
            say(json!({"t": "track", "cam": c.id, "day": day(shot.t), "at": (shot.t * 100.).round() / 100., "boxes": here}));
            closely.1.extend(st.tracker.tracks.iter().filter(|t| t.present()).map(|t| t.d.r));
            st.dull.learn(&shot.motion, &closely.0, &closely.1, shot.t);
            *feed.dull.lock().unwrap() = Some(st.dull.mask());
            let pace = if FAST.load(Relaxed) { (450, 350, 190) } else { (900, 700, 300) };
            feed.pace.store(if moves().next().is_none() { pace.0 } else if moves().all(|t| t.calm(0.7)) { pace.1 } else { pace.2 }, Relaxed);
            st.looked = shot.t; fresh = true;
            feed.unsure.store(st.tracker.tracks.iter().any(|t| t.unsure(shot.t)), Relaxed);
            for k in 0..KINDS.len() {
                let Some(b) = moving.iter().filter(|d| d.kind == k).max_by(|a, b| value(a).total_cmp(&value(b))) else { continue };
                let n = moving.iter().filter(|d| d.kind == k).count();
                sighting(&mut st.open, &events, &c.id, b, n, &shot.frame, shot.t);
            }
            if let Some((frame, t)) = st.before.take() {
                let passed: Vec<Det> = st.tracker.passed.iter().filter(|d| here_is(d)).copied().collect();
                for b in &passed { sighting(&mut st.open, &events, &c.id, b, passed.iter().filter(|d| d.kind == b.kind).count(), &frame, t) }
            }
            feed.busy.store(!st.open.is_empty(), Relaxed);
            if st.tracker.tracks.iter().any(|t| t.fleeting()) { st.before = Some((shot.frame, shot.t)) }
        } else if !ready {
            std::thread::sleep(Duration::from_millis(50));
        } else {
            let g = wake.0.lock().unwrap();
            let mut g = wake.1.wait_timeout_while(g, Duration::from_millis(500), |w| !*w).unwrap().0;
            *g = false;
        }
        for id in std::mem::take(&mut *news.lock().unwrap()) { if let Some(st) = states.get_mut(&id) { (st.tracker.scale, st.tracker.taught) = learned(&events.join(&id)); eprintln!("{id}: learned from the answers, {}", st.tracker.taught.tell()) } }
        let t = now();
        for (id, st) in &mut states {
            st.open.retain(|k, e| { let end = t - e.last > quiet(*k) || e.last - e.start > LONGEST; if end { tell(id, *k, e, true); if *k == 0 { st.tracker.scale.add(&e.r, e.score); st.tracker.scale.fit() } } !end });
        }
        states.retain(|id, _| list.iter().any(|f| f.cam.id == *id));
        // What is going on right now, for the live view.
        if fresh || shown.elapsed() > Duration::from_millis(250) {
            (shown, fresh) = (Instant::now(), false);
            let cams: serde_json::Map<String, Value> = list.iter().filter_map(|f| {
                let (hold, rest, st) = (if f.cam.slow { 6. } else { 3. }, t - f.stir.load(Relaxed) as f64 / 1000., states.get(&f.cam.id));
                let motion = rest < hold;
                let kinds: Vec<&str> = st.map(|s| (0..KINDS.len()).filter(|k| s.open.get(k).is_some_and(|e| t - e.last < hold + 1.)).map(|k| KINDS[k]).collect()).unwrap_or_default();
                // where things were at the last look, and how fast they move: the browser knows which moment it shows
                let looked = st.map_or(0., |s| s.looked);
                let there = || st.into_iter().flat_map(|s| &s.tracker.tracks).filter(|b| b.present());
                let boxes: Vec<Value> = there().filter(|b| !b.hidden() && f.cam.kinds.iter().any(|k| k == KINDS[b.d.kind]) && b.d.r.stands(&f.cam.zone))
                    .map(|b| { let ([x1, y1, x2, y2], v) = (mil(&b.at(looked)), b.pull()); let [vx, vy, ..] = mil(&Rect { x1: v.0, y1: v.1, ..Rect::default() });
                        json!([b.id, KINDS[b.d.kind], b.active && t - b.seen < hold / 2., x1, y1, x2, y2, vx, vy]) }).collect();
                // movement that no recognised object explains
                let moves: Vec<Value> = if rest > hold / 3. { vec![] } else { f.spots.lock().unwrap().iter()
                    .filter(|r| !there().any(|b| b.d.r.covers(r))).map(|r| json!(mil(r))).collect() };
                (motion || !kinds.is_empty() || !boxes.is_empty()).then(|| (f.cam.id.clone(), json!({"at": (looked * 1000.).round() / 1000., "motion": motion, "kinds": kinds, "boxes": boxes, "moves": moves})))
            }).collect();
            let cams = Value::Object(cams);
            if cams != before || said.elapsed() > Duration::from_secs(2) {
                say(json!({"t": "now", "at": t, "cams": cams}));
                (before, said) = (cams, Instant::now());
            }
        }
        // Tell the recorder up to when each camera was watched and when it last saw something.
        if told.elapsed() > Duration::from_secs(3) {
            told = Instant::now();
            for f in list.iter().filter(|f| !f.cam.gate.is_empty() && f.seen.load(Relaxed) > 0) {
                let seen = f.seen.load(Relaxed) as f64 / 1000.;
                let hit = if f.cam.gate == "motion" { f.stir.load(Relaxed) as f64 / 1000. } else {
                    match states.get_mut(&f.cam.id) { Some(s) if !s.open.is_empty() => seen, Some(s) if s.glimpse > s.glimpsed => { s.glimpsed = s.glimpse; s.glimpse } _ => 0. }
                };
                say(json!({"t": "seen", "cam": f.cam.id, "gate": f.cam.gate, "to": seen, "hit": hit}));
            }
        }
        if report.elapsed() > Duration::from_secs(10) {
            let s = report.elapsed().as_secs_f32();
            let per = |a: &AtomicU32| (a.swap(0, Relaxed) as f32 / s * 10.).round() / 10.;
            let cams: serde_json::Map<String, Value> = list.iter().map(|f| (f.cam.id.clone(), json!({"fps": per(&f.frames), "runs": per(&f.runs)}))).collect();
            say(json!({"t": "stat", "ms": if count > 0 { (spent / count) as u64 } else { ms }, "cams": cams}));
            (report, spent, count) = (Instant::now(), 0, 0);
        }
    }
}
/// Prefer large and certain objects for the event picture.
fn value(d: &Det) -> f32 { d.score * ((d.r.x2 - d.r.x1) * (d.r.y2 - d.r.y1)).sqrt() }

#[cfg(test)]
mod tests {
    use super::*;
    /// Seconds of work done within `secs` when there is always something to look at.
    fn busy(b: &mut Budget, load: u32, t: &mut Instant, secs: f64) -> f64 {
        let (end, look, mut done) = (*t + Duration::from_secs_f64(secs), Duration::from_millis(300), 0.);
        while *t < end {
            if b.ready(load, *t) { *t += look; b.spend(look); done += 0.3 } else { *t += Duration::from_millis(50) }
        }
        done
    }
    #[test]
    fn budget_limits_long_work_but_not_bursts() {
        for (load, share) in [(1, 0.3), (2, 0.55), (3, 1.)] {
            let mut t = Instant::now(); let mut b = Budget { credit: Budget::SAVED, at: t };
            assert!(busy(&mut b, load, &mut t, 3.) > 2.9, "a burst runs at full speed");
            busy(&mut b, load, &mut t, 60.);
            let r = busy(&mut b, load, &mut t, 300.) / 300.;
            assert!((r - share).abs() < 0.02, "{load}: {r}");
            t += Duration::from_secs(30); // quiet: the savings are back
            assert!(busy(&mut b, load, &mut t, 3.) > 2.9);
        }
    }
}

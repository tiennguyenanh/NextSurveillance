//! The full model on an Intel graphics unit, through OpenVINO's C interface, loaded only when there is one.
//! A graphics driver can fail in ways a program cannot catch, so every attempt is written down before it starts:
//! after two failures in a row the processor is used until the user asks for another try.
use std::{ffi::{c_char, c_void, CStr, CString}, fs, io::Write, path::{Path, PathBuf}, ptr::{null, null_mut},
    sync::{atomic::{AtomicBool, AtomicU64, Ordering::Relaxed}, Mutex, OnceLock}, time::{Duration, Instant}};

const N: usize = 384;
const VERSION: &str = env!("CARGO_PKG_VERSION");
const TRIES: u32 = 2;
type P = *mut c_void;

/// Is there an Intel graphics driver? Err: there is, but this user may not use it.
pub fn present() -> Result<bool, String> {
    if std::env::var_os("NS_GPU_DEV").is_some() { return Ok(true) } // for tests
    let mut denied = false;
    for e in fs::read_dir("/sys/class/drm").into_iter().flatten().flatten() {
        let name = e.file_name(); let name = name.to_string_lossy();
        if !name.starts_with("renderD") || !fs::read_link(e.path().join("device/driver")).is_ok_and(|l| l.ends_with("i915")) { continue }
        match fs::OpenOptions::new().read(true).write(true).open(Path::new("/dev/dri").join(&*name)) {
            Ok(_) => return Ok(true),
            Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => denied = true,
            Err(_) => {} // the device file comes a moment after the driver
        }
    }
    if denied { Err("denied".into()) } else { Ok(false) }
}

/// The record of attempts, one line: version, failures in a row, reason.
pub struct Record { file: PathBuf, before: u32, open: AtomicBool }
static RECORD: OnceLock<Record> = OnceLock::new();
impl Record {
    fn read(file: &Path) -> (u32, String) {
        let s = fs::read_to_string(file).unwrap_or_default(); let mut p = s.trim().splitn(3, ' ');
        if p.next() != Some(VERSION) { return (0, String::new()) } // another version deserves a new try
        (p.next().and_then(|n| n.parse().ok()).unwrap_or(0), p.next().unwrap_or("").into())
    }
    fn write(&self, n: u32, why: &str) {
        let _ = fs::File::create(&self.file).and_then(|mut f| { writeln!(f, "{VERSION} {n} {}", why.replace('\n', " "))?; f.sync_all() });
        if let Some(d) = self.file.parent().and_then(|d| fs::File::open(d).ok()) { let _ = d.sync_all(); }
    }
}
/// Why the graphics unit must not be used any more, if so.
pub fn blocked(dir: &Path) -> Option<String> { let (n, why) = Record::read(&dir.join("failures")); (n >= TRIES).then_some(why) }
/// From here on, dying counts as a failure.
fn begin(dir: &Path) {
    let file = dir.join("failures"); let before = Record::read(&file).0;
    let r = RECORD.get_or_init(|| Record { file, before, open: false.into() });
    r.open.store(true, Relaxed); r.write(r.before + 1, "the detector or the NAS stopped suddenly");
}
/// An error of the graphics unit.
pub fn failed(why: &str) {
    let Some(r) = RECORD.get() else { return };
    let n = if r.open.swap(false, Relaxed) { r.before } else { 0 }; // it had worked well for a while: counts from the start
    r.write(n + 1, why);
}
/// Stopped on purpose before the outcome was known.
pub fn undo() { if let Some(r) = RECORD.get() { if r.open.swap(false, Relaxed) { if r.before == 0 { let _ = fs::remove_file(&r.file); } else { r.write(r.before, "earlier failure") } } } }
/// It has worked for long enough.
pub fn proven() { if let Some(r) = RECORD.get() { if r.open.swap(false, Relaxed) { let _ = fs::remove_file(&r.file); } } }

/// Ends the program when a call does not come back.
struct Guard;
static UNTIL: AtomicU64 = AtomicU64::new(0); // milliseconds since START, 0 = nothing running
static START: OnceLock<Instant> = OnceLock::new();
fn clock() -> u64 { START.get_or_init(Instant::now).elapsed().as_millis() as u64 }
impl Guard {
    fn new(limit: Duration) -> Guard { UNTIL.store(clock() + limit.as_millis() as u64, Relaxed); Guard }
    fn watch() {
        static ONCE: OnceLock<()> = OnceLock::new();
        ONCE.get_or_init(|| { std::thread::spawn(|| loop {
            std::thread::sleep(Duration::from_secs(1));
            let u = UNTIL.load(Relaxed);
            if u != 0 && clock() > u { failed("no answer"); eprintln!("the graphics unit does not answer"); unsafe { libc::_exit(4) } }
        }); });
    }
}
impl Drop for Guard { fn drop(&mut self) { UNTIL.store(0, Relaxed) } }
/// Seconds one look may take. A stuck unit is reset by its driver after about 10.
fn patience() -> Duration { Duration::from_secs(std::env::var("NS_GPU_WAIT").ok().and_then(|s| s.parse().ok()).unwrap_or(25)) }

#[repr(C)] struct Shape { rank: i64, dims: *mut i64 }
#[repr(C)] #[derive(Clone, Copy)] struct Dim { min: i64, max: i64 }
#[repr(C)] #[derive(Clone, Copy)] struct Partial { rank: Dim, dims: *mut Dim }
#[repr(C)] struct Prop { key: *const c_char, value: *const c_void }
const F32: i32 = 4;

macro_rules! api { ($($f:ident($($t:ty),*) -> $r:ty;)*) => {
    #[allow(non_snake_case)] struct Api { $($f: unsafe extern "C" fn($($t),*) -> $r),* }
    impl Api { unsafe fn open(lib: P) -> Result<Api, String> { Ok(Api { $($f: {
        let s = libc::dlsym(lib, concat!(stringify!($f), "\0").as_ptr() as _);
        if s.is_null() { return Err(concat!("missing ", stringify!($f)).into()) }
        std::mem::transmute::<P, unsafe extern "C" fn($($t),*) -> $r>(s) }),* }) } }
} }
api! {
    ov_get_last_err_msg() -> *const c_char;
    ov_core_create(*mut P) -> i32;
    ov_core_get_property(P, *const c_char, *const c_char, *mut *mut c_char) -> i32;
    ov_core_read_model(P, *const c_char, *const c_char, *mut P) -> i32;
    ov_partial_shape_create_static(i64, *const i64, *mut Partial) -> i32;
    ov_model_reshape_single_input(P, Partial) -> i32;
    ov_core_compile_model_props(P, P, *const c_char, usize, *const Prop, *mut P) -> i32;
    ov_model_free(P) -> ();
    ov_compiled_model_create_infer_request(P, *mut P) -> i32;
    ov_shape_create(i64, *const i64, *mut Shape) -> i32;
    ov_tensor_create(i32, Shape, *mut P) -> i32;
    ov_tensor_data(P, *mut P) -> i32;
    ov_tensor_get_byte_size(P, *mut usize) -> i32;
    ov_tensor_free(P) -> ();
    ov_infer_request_set_input_tensor(P, P) -> i32;
    ov_infer_request_infer(P) -> i32;
    ov_infer_request_get_tensor(P, *const c_char, *mut P) -> i32;
}

pub struct Gpu { api: Api, request: P, input: P, pub name: String,
    /// For tests on another machine: how long a look takes at least.
    least: Duration }
fn c(s: impl Into<Vec<u8>>) -> CString { CString::new(s).unwrap() }
impl Gpu {
    fn ok(api: &Api, r: i32, what: &str) -> Result<(), String> {
        if r == 0 { return Ok(()) }
        let m = unsafe { let p = (api.ov_get_last_err_msg)(); if p.is_null() { String::new() } else { CStr::from_ptr(p).to_string_lossy().lines().filter(|l| !l.is_empty() && !l.starts_with("Exception from") && !l.starts_with("Check '")).collect::<Vec<_>>().join(" ").chars().take(400).collect() } };
        Err(format!("{what}: {r} {m}"))
    }
    /// Loads the model and compares what it finds in a sample picture with what must be found there.
    /// The first time takes up to a minute, later the compiled programs are kept in `dir`.
    pub fn load(lib: &Path, models: &Path, dir: &Path) -> Result<Gpu, String> {
        static USED: Mutex<bool> = Mutex::new(false);
        if std::mem::replace(&mut *USED.lock().unwrap(), true) { return Err("already tried".into()) }
        let sample = fs::read(models.join("sample.bin")).map_err(|e| format!("sample.bin: {e}"))?;
        if sample.len() != 3 * N * N { return Err("sample.bin is damaged".into()) }
        let keep = dir.join(format!("cache-{VERSION}"));
        for e in fs::read_dir(dir).into_iter().flatten().flatten() { if e.file_name().to_string_lossy().starts_with("cache-") && e.path() != keep { let _ = fs::remove_dir_all(e.path()); } }
        fs::create_dir_all(&keep).map_err(|e| format!("{}: {e}", keep.display()))?;
        let icd = dir.join("intel.icd");
        fs::write(&icd, format!("{}\n", lib.join("libigdrcl_legacy1.so").display())).map_err(|e| e.to_string())?;
        std::env::set_var("OCL_ICD_VENDORS", &icd);
        begin(dir);
        let r = unsafe { Self::start(lib, models, &keep) }.and_then(|mut g| { g.check(&sample)?; Ok(g) });
        if let Err(e) = &r { failed(e) }
        unsafe { libc::malloc_trim(0); } // compiling needs much memory for a moment
        r
    }
    unsafe fn start(lib: &Path, models: &Path, keep: &Path) -> Result<Gpu, String> {
        Guard::watch(); let _g = Guard::new(Duration::from_secs(300));
        let so = libc::dlopen(c(lib.join("libopenvino_c.so.2650").to_str().unwrap()).as_ptr(), libc::RTLD_NOW);
        if so.is_null() { return Err(CStr::from_ptr(libc::dlerror()).to_string_lossy().into()) }
        let a = Api::open(so)?;
        let dev = c(std::env::var("NS_GPU_DEV").unwrap_or("GPU".into()));
        let (mut core, mut model, mut made, mut request, mut input) = (null_mut(), null_mut(), null_mut(), null_mut(), null_mut());
        Self::ok(&a, (a.ov_core_create)(&mut core), "start")?;
        let mut s: *mut c_char = null_mut();
        Self::ok(&a, (a.ov_core_get_property)(core, dev.as_ptr(), c("FULL_DEVICE_NAME").as_ptr(), &mut s), "find")?;
        let name = CStr::from_ptr(s).to_string_lossy().replace("(R)", "").replace(" (iGPU)", "");
        Self::ok(&a, (a.ov_core_read_model)(core, c(models.join("rfdetr_nano.onnx").to_str().unwrap()).as_ptr(), null(), &mut model), "read")?;
        let dims = [1i64, 3, N as i64, N as i64];
        let mut ps = Partial { rank: Dim { min: 0, max: 0 }, dims: null_mut() };
        Self::ok(&a, (a.ov_partial_shape_create_static)(4, dims.as_ptr(), &mut ps), "shape")?;
        Self::ok(&a, (a.ov_model_reshape_single_input)(model, ps), "reshape")?;
        let kv: Vec<(CString, CString)> = [("INFERENCE_PRECISION_HINT", if dev.as_bytes() == b"GPU" { "f16" } else { "f32" }), ("PERFORMANCE_HINT", "LATENCY"), ("CACHE_DIR", keep.to_str().unwrap())].iter().map(|(k, v)| (c(*k), c(*v))).collect();
        let props: Vec<Prop> = kv.iter().map(|(k, v)| Prop { key: k.as_ptr(), value: v.as_ptr() as _ }).collect();
        Self::ok(&a, (a.ov_core_compile_model_props)(core, model, dev.as_ptr(), props.len(), props.as_ptr(), &mut made), "compile")?;
        (a.ov_model_free)(model);
        Self::ok(&a, (a.ov_compiled_model_create_infer_request)(made, &mut request), "request")?;
        let mut sh = Shape { rank: 0, dims: null_mut() };
        Self::ok(&a, (a.ov_shape_create)(4, dims.as_ptr(), &mut sh), "shape")?;
        Self::ok(&a, (a.ov_tensor_create)(F32, sh, &mut input), "input")?;
        Self::ok(&a, (a.ov_infer_request_set_input_tensor)(request, input), "input")?;
        let least = std::env::var("NS_GPU_MS").ok().and_then(|s| s.parse().ok()).map_or(Duration::ZERO, Duration::from_millis);
        Ok(Gpu { api: a, request, input, name, least })
    }
    /// Boxes and scores, as the model gives them.
    pub fn run(&mut self, x: &[f32]) -> Result<(Vec<f32>, Vec<f32>), String> {
        assert_eq!(x.len(), 3 * N * N);
        let a = &self.api; let _g = Guard::new(patience()); let t0 = Instant::now();
        unsafe {
            let mut p = null_mut();
            Self::ok(a, (a.ov_tensor_data)(self.input, &mut p), "input")?;
            std::ptr::copy_nonoverlapping(x.as_ptr(), p as *mut f32, x.len());
            Self::ok(a, (a.ov_infer_request_infer)(self.request), "run")?;
            let get = |name: &str, n: usize| -> Result<Vec<f32>, String> {
                let (mut t, mut p, mut size) = (null_mut(), null_mut(), 0);
                Self::ok(a, (a.ov_infer_request_get_tensor)(self.request, c(name).as_ptr(), &mut t), name)?;
                let r = Self::ok(a, (a.ov_tensor_get_byte_size)(t, &mut size), name).and_then(|_| Self::ok(a, (a.ov_tensor_data)(t, &mut p), name))
                    .and_then(|_| if size == n * 4 { Ok(std::slice::from_raw_parts(p as *const f32, n).to_vec()) } else { Err(format!("{name}: {size} bytes")) });
                (a.ov_tensor_free)(t);
                r
            };
            let r = (get("pred_boxes", 300 * 4)?, get("logits", 300 * 91)?);
            std::thread::sleep(self.least.saturating_sub(t0.elapsed()));
            Ok(r)
        }
    }
    fn check(&mut self, sample: &[u8]) -> Result<(), String> {
        let x: Vec<f32> = sample.iter().enumerate().map(|(i, &v)| { let c = i / (N * N); (v as f32 / 255. - crate::vision::MEAN[c]) / crate::vision::STD[c] }).collect();
        for _ in 0..3 { let (b, l) = self.run(&x)?; compare(&b, &l)? }
        Ok(())
    }
}
/// What the processor finds in the sample picture: COCO number, score, centre and size.
const SAMPLE: [(usize, f32, [f32; 4]); 10] = [
    (4, 0.88, [0.342, 0.635, 0.175, 0.195]), (4, 0.88, [0.583, 0.593, 0.187, 0.179]), (4, 0.85, [0.130, 0.582, 0.116, 0.156]), (1, 0.83, [0.565, 0.545, 0.075, 0.202]), (3, 0.77, [0.524, 0.532, 0.345, 0.154]),
    (4, 0.75, [0.053, 0.543, 0.064, 0.086]), (1, 0.75, [0.328, 0.569, 0.074, 0.225]), (3, 0.74, [0.780, 0.437, 0.118, 0.042]), (1, 0.72, [0.124, 0.547, 0.057, 0.155]), (1, 0.72, [0.054, 0.524, 0.052, 0.112])];
fn compare(boxes: &[f32], logits: &[f32]) -> Result<(), String> {
    let over = |a: &[f32], b: &[f32]| { let s = |i: usize| ((a[i] + a[i + 2] / 2.).min(b[i] + b[i + 2] / 2.) - (a[i] - a[i + 2] / 2.).max(b[i] - b[i + 2] / 2.)).max(0.); let v = s(0) * s(1); v / (a[2] * a[3] + b[2] * b[3] - v) };
    let score = crate::vision::share;
    if boxes.iter().chain(logits).any(|v| !v.is_finite()) { return Err("wrong result: not a number".into()) }
    let missing = SAMPLE.iter().filter(|(k, s, r)| !boxes.chunks_exact(4).zip(logits.chunks_exact(91)).any(|(b, l)| (score(l[*k]) - s).abs() < 0.12 && over(b, r) > 0.8)).count();
    let sure = logits.chunks_exact(91).filter(|l| l.iter().any(|&v| score(v) > 0.5)).count();
    if missing > 0 || sure > 30 { return Err(format!("wrong result: {missing} of {} not found, {sure} found in all", SAMPLE.len())) }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn failures_are_counted_and_forgiven() {
        let d = std::env::temp_dir().join(format!("nextsurv-g{}", std::process::id())); fs::create_dir_all(&d).unwrap(); let f = d.join("failures");
        assert_eq!(blocked(&d), None);
        begin(&d); assert_eq!(Record::read(&f).0, 1); // the power goes off now: one failure stays
        undo(); assert!(!f.exists());
        begin(&d); proven(); assert!(!f.exists());
        failed("late"); assert_eq!(Record::read(&f), (1, "late".into()));
        fs::write(&f, format!("{VERSION} 2 no answer\n")).unwrap(); assert_eq!(blocked(&d).as_deref(), Some("no answer"));
        fs::write(&f, "0.0.1 2 no answer\n").unwrap(); assert_eq!(blocked(&d), None);
        fs::remove_dir_all(d).unwrap();
    }
    #[test]
    fn zeros_are_a_wrong_result() { assert!(compare(&[0.; 1200], &[0.; 27300]).is_err()); assert!(compare(&[f32::NAN; 1200], &[-9.; 27300]).is_err()); }
}

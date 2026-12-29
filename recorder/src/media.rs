//! Runs MediaMTX: writes its configuration, restarts it, remembers camera errors.
use crate::{config::{write_private, Config}, App};
use serde_json::{json, Map, Value};
use std::{path::Path, process::Stdio, sync::Arc, time::Duration};
use tokio::{io::{AsyncBufReadExt, BufReader}, process::Command};

const SEGMENT_SECS: u64 = 300;
const API_USER: &str = "manager";
/// A question to MediaMTX itself.
fn ask(app: &App, method: reqwest::Method, path: &str) -> reqwest::RequestBuilder {
    app.http.request(method, format!("http://127.0.0.1:{}/v3/{path}", app.base_port + 1)).basic_auth(API_USER, Some(&app.api_key)).timeout(Duration::from_secs(5))
}
/// All streams and their state, null when it does not answer.
pub async fn streams(app: &App) -> Value {
    match ask(app, reqwest::Method::GET, "paths/list?itemsPerPage=1000").send().await { Ok(r) if r.status().is_success() => r.json().await.unwrap_or(Value::Null), _ => Value::Null }
}
/// Children must not outlive the manager, even if it is killed.
pub fn bound(cmd: &mut Command) -> &mut Command {
    unsafe { cmd.pre_exec(|| { libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM); Ok(()) }) }
}

/// The streams MediaMTX should know about, by path name.
fn paths(app: &App, c: &Config) -> Map<String, Value> {
    let mut paths = Map::new();
    let now = crate::config::local(crate::store::now()); // `sync` asks every few seconds, so hours need no timer
    for cam in c.cameras.iter().filter(|c| c.enabled) {
        paths.insert(cam.id.clone(), json!({
            "source": cam.url, "rtspTransport": "tcp", "sourceOnDemand": !cam.record,
            "record": cam.recording(now), "recordFormat": "fmp4",
            "recordPath": format!("{}/%path/%Y-%m-%d/%H-%M-%S_%s", crate::place::link_dir(app, &app.place(c, cam)).display()),
            "recordPartDuration": "1s", "recordSegmentDuration": format!("{}s", if cam.gated() { 30 } else { SEGMENT_SECS }),
            "recordDeleteAfter": "0s"
        }));
        if !cam.sub_url.is_empty() {
            paths.insert(format!("{}_s", cam.id), json!({
                "source": cam.sub_url, "rtspTransport": "tcp", "sourceOnDemand": !cam.record // open like the main one, so that live pictures need not wait for the camera
            }));
        }
    }
    paths
}

/// MediaMTX reads YAML; JSON is valid YAML, so there is no quoting to get wrong.
/// The file is read at start; later changes go through `sync`.
pub fn write_mtx(app: &App, c: &Config) -> std::io::Result<()> {
    let p = app.base_port;
    let paths = paths(app, c);
    let local = |n: u16| format!("127.0.0.1:{}", p + n);
    // Optional way around lost packets; a port taken by another program must never stop the recorder.
    let tcp = if std::net::TcpListener::bind(("0.0.0.0", p + 4)).is_ok() { format!(":{}", p + 4) } else { String::new() };
    let conf: Value = json!({
        "logLevel": "info", "logDestinations": ["stdout"],
        "api": true, "apiAddress": local(1),
        // always at hand: whoever opens the live page starts with what has just been, instead of waiting for the next full picture
        "hls": true, "hlsAddress": local(2), "hlsVariant": "lowLatency", "hlsAlwaysRemux": true, "hlsSegmentCount": 7,
        "webrtc": true, "webrtcAddress": local(3), "webrtcLocalUDPAddress": format!(":{}", p + 4), "webrtcLocalTCPAddress": tcp,
        "rtsp": true, "rtspAddress": local(5), "rtspTransports": ["tcp"], "rtmp": false, "srt": false, "moq": false, "playback": false,
        // its settings hold the logins of the cameras: other programs on the NAS must not read them
        "authInternalUsers": [{"user": "any", "pass": "", "ips": ["127.0.0.1", "::1"], "permissions": [{"action": "read", "path": ""}]},
            {"user": API_USER, "pass": app.api_key, "ips": ["127.0.0.1", "::1"], "permissions": [{"action": "api"}]}],
        "paths": paths
    });
    write_private(&app.var.join("mediamtx.yml"), &serde_json::to_vec_pretty(&conf).unwrap())
}

/// Push configuration changes to the running MediaMTX, touching only the cameras
/// that changed so the others keep recording. (Its own file watching misses
/// changes that follow each other quickly.) Retries until both sides agree.
pub async fn sync(app: Arc<App>) {
    loop {
        let _ = tokio::time::timeout(Duration::from_secs(5), app.changed.notified()).await;
        let (a, c) = (app.clone(), app.cfg.lock().unwrap().clone());
        let _ = tokio::task::spawn_blocking(move || crate::place::links(&a, &c)).await;
        let want = paths(&app, &app.cfg.lock().unwrap());
        let have = app.applied.lock().unwrap().clone();
        for (n, v) in &want {
            if have.get(n) != Some(v) && ok(ask(&app, reqwest::Method::POST, &format!("config/paths/replace/{n}")).json(v)).await {
                app.applied.lock().unwrap().insert(n.clone(), v.clone());
            }
        }
        for n in have.keys().filter(|n| !want.contains_key(*n)) {
            if ok(ask(&app, reqwest::Method::DELETE, &format!("config/paths/delete/{n}"))).await { app.applied.lock().unwrap().remove(n); }
        }
    }
}
async fn ok(r: reqwest::RequestBuilder) -> bool {
    match r.send().await {
        Ok(r) if r.status().is_success() => true,
        Ok(r) => { let s = r.status(); println!("mediamtx refused a change: {s} {}", scrub(&r.text().await.unwrap_or_default())); s == 404 }
        Err(_) => false, // not running yet: try again on the next round
    }
}

/// Remove "user:password@" from a log line.
fn scrub(line: &str) -> String {
    line.split(' ').map(|w| if w.contains("://") { crate::config::mask_url(w) } else { w.into() }).collect::<Vec<_>>().join(" ")
}

/// Returns when MediaMTX has stopped answering for about a minute, though its process still runs.
/// Seen on a real NAS: cameras that dropped out never came back, and every page waited forever.
async fn stuck(app: &App) {
    let mut bad = 0;
    while bad < 4 {
        tokio::time::sleep(Duration::from_secs(10)).await;
        bad = if ask(app, reqwest::Method::GET, "paths/list?itemsPerPage=1000").send().await.is_ok() { 0 } else { bad + 1 };
    }
}

pub async fn supervise(app: Arc<App>, bin: impl AsRef<Path>) {
    loop {
        let mut cmd = Command::new(bin.as_ref());
        cmd.arg(app.var.join("mediamtx.yml")).current_dir(&app.var)
            .stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::inherit()).kill_on_drop(true);
        bound(&mut cmd);
        {   // a new process starts from the file, so that is what is applied
            let c = app.cfg.lock().unwrap();
            if let Err(e) = write_mtx(&app, &c) { println!("cannot write mediamtx.yml: {e}"); }
            *app.applied.lock().unwrap() = paths(&app, &c);
        }
        match cmd.spawn() {
            Ok(mut ch) => {
                let mut lines = BufReader::new(ch.stdout.take().unwrap()).split(b'\n'); // not lines(): a camera may answer with bytes that are not text, which must never end the reading, or MediaMTX blocks on its full pipe
                let watch = stuck(&app); tokio::pin!(watch);
                let mut asked = false;
                loop {
                    let l = tokio::select! {
                        l = lines.next_segment() => match l { Ok(Some(l)) => String::from_utf8_lossy(&l).trim_end().to_string(), _ => break },
                        _ = &mut watch, if !asked => {
                            println!("mediamtx does not answer: restarting it");
                            // SIGQUIT makes it write down where it hangs, then end
                            if let Some(p) = ch.id() { unsafe { libc::kill(p as i32, libc::SIGQUIT); } }
                            asked = true; continue
                        }
                        _ = tokio::time::sleep(Duration::from_secs(5)), if asked => { let _ = ch.start_kill(); break }
                    };
                    let l = scrub(&l);
                    if let Some((_, r)) = l.split_once("[path ") {
                        if let Some((id, msg)) = r.split_once("] ") {
                            let mut e = app.errors.lock().unwrap();
                            if l.contains(" ERR ") || l.contains(" WAR ") {
                                e.insert(id.to_string(), msg.trim_start_matches("[RTSP source] ").to_string());
                            } else if msg.contains("ready") || msg.contains("is available") {
                                e.remove(id);
                            }
                        }
                    }
                    println!("mediamtx: {l}");
                }
                let _ = tokio::time::timeout(Duration::from_secs(3), ch.wait()).await;
                let _ = ch.start_kill(); // whatever ended the reading, never wait for a process nobody reads
                println!("mediamtx exited: {:?}", ch.wait().await);
            }
            Err(e) => println!("cannot start mediamtx: {e}"),
        }
        tokio::time::sleep(Duration::from_secs(3)).await;
    }
}

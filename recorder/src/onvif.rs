//! Finding cameras and asking them for their streams (ONVIF).
//! Only addresses of private networks are ever contacted, and whatever address a device
//! names in its answers, the camera's login only goes to the device that was chosen.
use base64::{engine::general_purpose::STANDARD as B64, Engine};
use md5::{Digest, Md5};
use serde_json::{json, Value};
use sha1::Sha1;
use std::{collections::BTreeMap, net::{Ipv4Addr, UdpSocket}, sync::Arc, time::{Duration, Instant}};

const PORTS: [u16; 8] = [80, 8000, 8080, 2020, 8899, 5000, 8999, 10080];
const PATH: &str = "/onvif/device_service";
const MOST: usize = 1 << 20;

/// Where a device answers.
#[derive(Clone, Debug, PartialEq)]
pub struct At { pub ip: Ipv4Addr, pub port: u16, pub path: String }
impl At {
    pub fn new(ip: Ipv4Addr, port: u16, path: &str) -> Option<At> {
        let ok = path.starts_with('/') && path.len() < 300 && path.bytes().all(|b| b.is_ascii_graphic());
        (local(ip) && port > 0 && ok).then(|| At { ip, port, path: path.into() })
    }
    fn url(&self) -> String { format!("http://{}:{}{}", self.ip, self.port, self.path) }
    /// The port and path of an address, but always on the device itself: cameras like to name
    /// addresses of another network, and nobody else may receive the login.
    fn moved(&self, url: &str) -> At {
        let rest = url.trim().split_once("://").map_or("", |x| x.1);
        let (host, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
        let port = host.rsplit_once(':').and_then(|x| x.1.parse().ok()).unwrap_or(if rest.is_empty() { self.port } else { 80 });
        At::new(self.ip, port, if path.is_empty() { PATH } else { path }).unwrap_or_else(|| self.clone())
    }
}

pub fn local(ip: Ipv4Addr) -> bool { let o = ip.octets(); ip.is_private() || ip.is_link_local() || o[0] == 100 && o[1] & 0xc0 == 64 }

/// "192.168.1.20", "192.168.1.10-50", "192.168.1.0/24" and lists of them; at most 1024 addresses.
pub fn range(s: &str) -> Option<Vec<Ipv4Addr>> {
    let mut out = vec![];
    for p in s.split([',', ';', ' ']).filter(|p| !p.is_empty()) {
        let (a, b) = if let Some((a, n)) = p.split_once('/') {
            let (a, n): (Ipv4Addr, u32) = (a.parse().ok()?, n.parse().ok()?);
            if !(22..=32).contains(&n) { return None }
            let m = u32::MAX << (32 - n);
            let lo = u32::from(a) & m; let hi = lo | !m;
            if n < 31 { (lo + 1, hi - 1) } else { (lo, hi) }
        } else if let Some((a, b)) = p.split_once('-') {
            let a: Ipv4Addr = a.parse().ok()?;
            let b = match b.parse::<u8>() { Ok(l) => { let o = a.octets(); Ipv4Addr::new(o[0], o[1], o[2], l) } Err(_) => b.parse().ok()? };
            (a.into(), b.into())
        } else { let a: Ipv4Addr = p.parse().ok()?; (a.into(), a.into()) };
        if b < a || b - a >= 1024 { return None }
        out.extend((a..=b).map(Ipv4Addr::from));
        if out.len() > 1024 { return None }
    }
    out.sort(); out.dedup();
    (!out.is_empty() && out.iter().all(|i| local(*i))).then_some(out)
}

/// What a device said about itself in the search.
#[derive(Clone, Debug)]
pub struct Found { pub at: At, pub name: String, pub onvif: bool }

fn answer(xml: &str, from: Ipv4Addr) -> Option<Found> {
    let d = roxmltree::Document::parse(xml).ok()?;
    let text = |n: &str| d.descendants().find(|x| x.tag_name().name() == n).and_then(|x| x.text()).unwrap_or("");
    let all: Vec<&str> = text("XAddrs").split_whitespace().filter(|a| a.starts_with("http://")).collect();
    let mine = format!("://{from}");
    let a = all.iter().find(|a| a.contains(&mine)).or(all.first())?;
    let scope = |k: &str| text("Scopes").split_whitespace().find_map(|s| s.split_once(k)).map(|x| crate::config::decode(x.1).chars().filter(|c| !c.is_control()).take(60).collect::<String>()).unwrap_or_default();
    let (n, w) = (scope("onvif://www.onvif.org/name/"), scope("onvif://www.onvif.org/hardware/"));
    let name = if n.is_empty() || w.contains(&n) { w } else if w.is_empty() || n.contains(&w) { n } else { format!("{n} {w}") };
    Some(Found { at: At::new(from, 80, PATH)?.moved(a), name, onvif: true })
}

/// This machine's own addresses.
fn own() -> Vec<Ipv4Addr> {
    let mut out = vec![];
    unsafe {
        let mut l: *mut libc::ifaddrs = std::ptr::null_mut();
        if libc::getifaddrs(&mut l) != 0 { return out }
        let mut p = l;
        while let Some(i) = p.as_ref() {
            if !i.ifa_addr.is_null() && (*i.ifa_addr).sa_family as i32 == libc::AF_INET && i.ifa_flags & libc::IFF_UP as u32 != 0 {
                let a = Ipv4Addr::from(u32::from_be((*(i.ifa_addr as *const libc::sockaddr_in)).sin_addr.s_addr));
                if local(a) { out.push(a) }
            }
            p = i.ifa_next;
        }
        libc::freeifaddrs(l);
    }
    out
}

/// Ask everybody on the networks this machine is part of.
pub fn call() -> Vec<Found> {
    let socks: Vec<UdpSocket> = own().into_iter().filter_map(|a| {
        let s = UdpSocket::bind((a, 0)).ok()?; s.set_multicast_ttl_v4(1).ok()?;
        s.set_read_timeout(Some(Duration::from_millis(40))).ok()?; Some(s)
    }).take(16).collect();
    let mut found: BTreeMap<Ipv4Addr, Found> = BTreeMap::new();
    let (t0, mut sent, mut buf) = (Instant::now(), 0, vec![0u8; 65536]);
    while t0.elapsed() < Duration::from_millis(3500) && !socks.is_empty() {
        if sent < 3 && t0.elapsed() >= Duration::from_millis(700 * sent) {
            sent += 1;
            for (i, s) in socks.iter().enumerate() {
                let r: [u8; 16] = rand::random(); let id: String = r.iter().map(|b| format!("{b:02x}")).collect();
                let id = format!("{}-{}-4{}-a{}-{}", &id[..8], &id[8..12], &id[13..16], &id[17..20], &id[20..]);
                // old cameras answer only when asked for their type, some others only without
                let kind = if (sent as usize + i) % 2 == 1 { r#"<d:Types xmlns:dn="http://www.onvif.org/ver10/network/wsdl">dn:NetworkVideoTransmitter</d:Types>"# } else { "" };
                let m = format!(r#"<?xml version="1.0" encoding="UTF-8"?><e:Envelope xmlns:e="http://www.w3.org/2003/05/soap-envelope" xmlns:w="http://schemas.xmlsoap.org/ws/2004/08/addressing" xmlns:d="http://schemas.xmlsoap.org/ws/2005/04/discovery"><e:Header><w:MessageID>uuid:{id}</w:MessageID><w:To e:mustUnderstand="true">urn:schemas-xmlsoap-org:ws:2005:04:discovery</w:To><w:Action e:mustUnderstand="true">http://schemas.xmlsoap.org/ws/2005/04/discovery/Probe</w:Action></e:Header><e:Body><d:Probe>{kind}</d:Probe></e:Body></e:Envelope>"#);
                let _ = s.send_to(m.as_bytes(), ("239.255.255.250", 3702));
            }
        }
        for s in &socks {
            while let Ok((n, a)) = s.recv_from(&mut buf) {
                let std::net::IpAddr::V4(ip) = a.ip() else { continue };
                if let Some(f) = std::str::from_utf8(&buf[..n]).ok().and_then(|x| answer(x, ip)) { if found.len() < 1024 { found.entry(ip).or_insert(f); } }
                if t0.elapsed() > Duration::from_secs(4) { break }
            }
        }
    }
    found.into_values().collect()
}

pub fn client() -> reqwest::Client {
    reqwest::Client::builder().no_proxy().redirect(reqwest::redirect::Policy::none()).connect_timeout(Duration::from_millis(1500)).timeout(Duration::from_secs(8)).build().unwrap()
}

const CLOCK: &str = r#"<GetSystemDateAndTime xmlns="http://www.onvif.org/ver10/device/wsdl"/>"#;

async fn open(ip: Ipv4Addr, port: u16) -> bool { matches!(tokio::time::timeout(Duration::from_millis(1200), tokio::net::TcpStream::connect((ip, port))).await, Ok(Ok(_))) }
/// Look at given addresses one by one: other networks are out of reach of the call above.
pub async fn scan(ips: Vec<Ipv4Addr>) -> Vec<Found> {
    let (gate, http) = (Arc::new(tokio::sync::Semaphore::new(128)), client());
    let mut set = tokio::task::JoinSet::new();
    for ip in ips {
        let (gate, http) = (gate.clone(), http.clone());
        set.spawn(async move {
            let _g = gate.acquire_owned().await.ok()?;
            let mut tries = tokio::task::JoinSet::new();
            for (i, p) in PORTS.into_iter().enumerate() {
                let http = http.clone();
                tries.spawn(async move {
                    if !open(ip, p).await { return None }
                    let c = Cam { http, at: At::new(ip, p, PATH)?, user: String::new(), pass: String::new(), skew: 0 };
                    let r = tokio::time::timeout(Duration::from_secs(3), c.ask(&c.at, CLOCK, false)).await.ok()?;
                    // refusing without a login is an answer too, if it is a SOAP one
                    match r { Ok(x) if x.contains("GetSystemDateAndTimeResponse") => Some((i, c.at)), Err("cam_auth") => Some((i + 100, c.at)), _ => None }
                });
            }
            let mut best: Option<(usize, At)> = None;
            while let Some(r) = tries.join_next().await { if let Ok(Some(r)) = r { if best.as_ref().is_none_or(|b| r.0 < b.0) { best = Some(r) } } }
            let rtsp = open(ip, 554).await;
            match best {
                Some((i, at)) if i < 100 || rtsp => Some(Found { at, name: String::new(), onvif: true }),
                _ if rtsp => Some(Found { at: At::new(ip, 554, "/")?, name: String::new(), onvif: false }),
                _ => None,
            }
        });
    }
    let mut out = vec![];
    while let Some(r) = set.join_next().await { if let Ok(Some(f)) = r { out.push(f) } }
    out.sort_by_key(|f| f.at.ip);
    out
}

fn now() -> i64 { crate::store::now() as i64 }
fn esc(s: &str) -> String { s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;") }
/// Days since 1970 of a date, and back (proleptic Gregorian).
fn days(y: i64, m: i64, d: i64) -> i64 { let y = if m <= 2 { y - 1 } else { y }; let e = y.div_euclid(400); let o = y - e * 400; e * 146097 + o * 365 + o / 4 - o / 100 + (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1 - 719468 }
fn stamp(t: i64) -> String {
    let (z, s) = (t.div_euclid(86400) + 719468, t.rem_euclid(86400));
    let e = z.div_euclid(146097); let o = z - e * 146097; let y = (o - o / 1460 + o / 36524 - o / 146096) / 365;
    let n = o - (365 * y + y / 4 - y / 100); let p = (5 * n + 2) / 153; let m = if p < 10 { p + 3 } else { p - 9 };
    format!("{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z", y + e * 400 + (m <= 2) as i64, m, n - (153 * p + 2) / 5 + 1, s / 3600, s / 60 % 60, s % 60)
}
fn token(user: &str, pass: &str, nonce: &[u8], made: &str) -> String {
    let d = Sha1::new().chain_update(nonce).chain_update(made).chain_update(pass).finalize();
    format!(r#"<s:Header><Security s:mustUnderstand="1" xmlns="http://docs.oasis-open.org/wss/2004/01/oasis-200401-wss-wssecurity-secext-1.0.xsd"><UsernameToken><Username>{}</Username><Password Type="http://docs.oasis-open.org/wss/2004/01/oasis-200401-wss-username-token-profile-1.0#PasswordDigest">{}</Password><Nonce EncodingType="http://docs.oasis-open.org/wss/2004/01/oasis-200401-wss-soap-message-security-1.0#Base64Binary">{}</Nonce><Created xmlns="http://docs.oasis-open.org/wss/2004/01/oasis-200401-wss-wssecurity-utility-1.0.xsd">{made}</Created></UsernameToken></Security></s:Header>"#, esc(user), B64.encode(d), B64.encode(nonce))
}
fn hex(b: impl AsRef<[u8]>) -> String { b.as_ref().iter().map(|b| format!("{b:02x}")).collect() }
/// The answer to a "WWW-Authenticate: Digest" challenge.
fn digest(ask: &str, user: &str, pass: &str, uri: &str, cnonce: &str) -> Option<String> {
    let rest = ask.get(..7).filter(|s| s.eq_ignore_ascii_case("digest ")).map(|_| &ask[7..])?;
    let (mut f, mut part, mut quoted) = (BTreeMap::new(), String::new(), false);
    for c in rest.chars().chain([',']) {
        if c == '"' { quoted = !quoted } else if c == ',' && !quoted { if let Some((k, v)) = part.split_once('=') { f.insert(k.trim().to_ascii_lowercase(), v.trim().to_string()); } part.clear() } else { part.push(c) }
    }
    let g = |k: &str| f.get(k).map_or("", |s| s.as_str());
    if !g("algorithm").is_empty() && !g("algorithm").eq_ignore_ascii_case("md5") { return None }
    let h = |s: String| hex(Md5::digest(s));
    let (realm, nonce, auth) = (g("realm"), g("nonce"), g("qop").split(',').any(|q| q.trim() == "auth"));
    let (a, b) = (h(format!("{user}:{realm}:{pass}")), h(format!("POST:{uri}")));
    let r = if auth { h(format!("{a}:{nonce}:00000001:{cnonce}:auth:{b}")) } else { h(format!("{a}:{nonce}:{b}")) };
    let user = user.replace(['"', '\\'], "");
    let mut o = format!(r#"Digest username="{user}", realm="{realm}", nonce="{nonce}", uri="{uri}", response="{r}", algorithm=MD5"#);
    if auth { o.push_str(&format!(r#", qop=auth, nc=00000001, cnonce="{cnonce}""#)) }
    if f.contains_key("opaque") { o.push_str(&format!(r#", opaque="{}""#, g("opaque"))) }
    Some(o)
}

pub struct Cam { pub http: reqwest::Client, pub at: At, pub user: String, pub pass: String, skew: i64 }
type Re<T> = Result<T, &'static str>;
impl Cam {
    async fn send(&self, at: &At, body: &str, auth: Option<String>) -> Re<(u16, Option<String>, String)> {
        let mut r = self.http.post(at.url()).header("content-type", "application/soap+xml; charset=utf-8").body(body.to_string());
        if let Some(a) = auth { r = r.header("authorization", a) }
        let mut r = r.send().await.map_err(|_| "cam_none")?;
        let (code, ask) = (r.status().as_u16(), r.headers().get_all("www-authenticate").iter().filter_map(|v| v.to_str().ok()).find(|v| v.to_ascii_lowercase().starts_with("digest ")).map(String::from));
        let mut b = vec![];
        while let Ok(Some(c)) = r.chunk().await { b.extend_from_slice(&c); if b.len() > MOST { return Err("cam_reply") } }
        Ok((code, ask, String::from_utf8_lossy(&b).into_owned()))
    }
    async fn ask(&self, at: &At, what: &str, login: bool) -> Re<String> {
        let head = if login && !self.user.is_empty() {
            let n: [u8; 16] = rand::random();
            token(&self.user, &self.pass, &n, &stamp(now() + self.skew))
        } else { String::new() };
        let body = format!(r#"<?xml version="1.0" encoding="UTF-8"?><s:Envelope xmlns:s="http://www.w3.org/2003/05/soap-envelope">{head}<s:Body>{what}</s:Body></s:Envelope>"#);
        let (mut code, ask, mut x) = self.send(at, &body, None).await?;
        if let (401, Some(c), true) = (code, ask, login && !self.user.is_empty()) {
            let n: [u8; 8] = rand::random();
            let a = digest(&c, &self.user, &self.pass, &at.path, &hex(n)).ok_or("cam_auth")?;
            (code, _, x) = self.send(at, &body, Some(a)).await?;
        }
        if x.contains("NotAuthorized") || x.contains("FailedAuthentication") || code == 401 && (login || x.contains("Envelope")) { return Err("cam_auth") }
        if code != 200 || !x.contains("Envelope") { return Err("cam_reply") }
        Ok(x)
    }
    /// Where the streams are described. Also sets the clock.
    async fn enter(&mut self) -> Re<At> {
        // logins carry the time, and the clock of a camera is often wrong
        match self.ask(&self.at, CLOCK, false).await {
            Ok(x) => if let Some(t) = clock(&x) { self.skew = t - now() },
            Err("cam_none") => return Err("cam_none"),
            _ => {}
        }
        let x = self.ask(&self.at, r#"<GetCapabilities xmlns="http://www.onvif.org/ver10/device/wsdl"><Category>All</Category></GetCapabilities>"#, true).await;
        if let Err("cam_auth") = x { return Err("cam_auth") } // no second guess: cameras lock the account after a few
        let media = x.ok().and_then(|x| inside(&x, "Media", "XAddr")).map(|a| self.at.moved(&a)).unwrap_or_else(|| At { path: "/onvif/media_service".into(), ..self.at.clone() });
        Ok(media)
    }
    async fn profiles_at(&self, media: &At) -> Re<Vec<Profile>> {
        let mut ps = profiles(&self.ask(media, r#"<GetProfiles xmlns="http://www.onvif.org/ver10/media/wsdl"/>"#, true).await?);
        ps.truncate(64);
        let mut got = vec![];
        for mut p in ps {
            let q = format!(r#"<GetStreamUri xmlns="http://www.onvif.org/ver10/media/wsdl"><StreamSetup><Stream xmlns="http://www.onvif.org/ver10/schema">RTP-Unicast</Stream><Transport xmlns="http://www.onvif.org/ver10/schema"><Protocol>RTSP</Protocol></Transport></StreamSetup><ProfileToken>{}</ProfileToken></GetStreamUri>"#, esc(&p.token));
            let Ok(x) = self.ask(media, &q, true).await else { continue };
            if let Some(u) = stream(&first(&x, "Uri"), self.at.ip) { p.url = u; got.push(p) }
        }
        Ok(got)
    }
    /// Everything there is to know for adding the camera.
    pub async fn open(mut self) -> Re<Value> {
        let media = self.enter().await?;
        let info = self.ask(&self.at, r#"<GetDeviceInformation xmlns="http://www.onvif.org/ver10/device/wsdl"/>"#, true).await.unwrap_or_default();
        let name = { let (a, b) = (first(&info, "Manufacturer"), first(&info, "Model")); if b.to_lowercase().starts_with(&a.to_lowercase()) { b } else { format!("{a} {b}") } };
        let got = self.profiles_at(&media).await?;
        let cams = pick(got);
        if cams.is_empty() { return Err("cam_streams") }
        Ok(json!({"name": name.trim(), "cams": cams.iter().map(|(m, s)| json!({"main": m.show(), "sub": s.as_ref().map(|s| s.show())})).collect::<Vec<_>>()}))
    }
    pub fn new(at: At, user: &str, pass: &str) -> Cam { Cam { http: client(), at, user: user.into(), pass: pass.into(), skew: 0 } }
}

const SYNC: &str = r#"<SetSynchronizationPoint xmlns="http://www.onvif.org/ver10/media/wsdl"><ProfileToken>{}</ProfileToken></SetSynchronizationPoint>"#;
/// A camera that can be told to send a full picture at once, so that nobody has to wait for the next one.
pub struct Push { cam: Cam, main: Vec<String>, sub: Vec<String> }
impl Push {
    pub async fn find(ip: Ipv4Addr, user: &str, pass: &str, main: &str, sub: &str) -> Re<Push> {
        let at = scan(vec![ip]).await.into_iter().find(|f| f.onvif).ok_or("cam_none")?.at;
        let mut c = Cam::new(at, user, pass);
        c.at = c.enter().await?;
        let ps = c.profiles_at(&c.at).await?;
        let of = |u: &str| { let m: Vec<String> = ps.iter().filter(|p| same(u, &p.url)).map(|p| p.token.clone()).collect(); if m.is_empty() { ps.iter().take(6).map(|p| p.token.clone()).collect() } else { m } };
        let p = Push { main: of(main), sub: of(if sub.is_empty() { main } else { sub }), cam: c };
        p.now(!sub.is_empty()).await?; Ok(p)
    }
    pub async fn now(&self, sub: bool) -> Re<()> {
        let all = if sub { &self.sub } else { &self.main };
        let r = futures(all.iter().map(|t| { let q = SYNC.replace("{}", &esc(t)); async move { self.cam.ask(&self.cam.at, &q, true).await } })).await;
        if r.iter().any(|r| r.as_ref().is_ok_and(|x| x.contains("SetSynchronizationPointResponse"))) { return Ok(()) }
        Err(r.into_iter().find_map(|r| r.err()).unwrap_or("cam_reply"))
    }
}
async fn futures<T>(all: impl Iterator<Item = impl std::future::Future<Output = T>>) -> Vec<T> { let mut o = vec![]; for f in all { o.push(f.await) } o } // one after the other: small devices
/// Whether an address typed in by hand means this stream: cameras add parameters of their own.
fn same(mine: &str, theirs: &str) -> bool {
    let cut = |u: &str| { let r = u.split_once("://").map_or("", |x| x.1); let r = r[r.find(['/', '?']).unwrap_or(r.len())..].to_string(); let (p, q) = r.split_once('?').map_or((r.clone(), String::new()), |(p, q)| (p.into(), q.into())); (p.trim_end_matches('/').to_ascii_lowercase(), q) };
    let ((p, q), (a, b)) = (cut(mine), cut(theirs));
    p == a && q.split('&').filter(|x| !x.is_empty()).all(|x| b.split('&').any(|y| x == y))
}

fn first(x: &str, tag: &str) -> String {
    roxmltree::Document::parse(x).ok().and_then(|d| d.descendants().find(|n| n.tag_name().name() == tag).and_then(|n| n.text()).map(|t| t.trim().to_string())).unwrap_or_default()
}
fn inside(x: &str, outer: &str, tag: &str) -> Option<String> {
    let d = roxmltree::Document::parse(x).ok()?;
    let o = d.descendants().find(|n| n.tag_name().name() == outer && n.children().any(|c| c.tag_name().name() == tag))?;
    let t = o.children().find(|c| c.tag_name().name() == tag)?.text()?.trim().to_string(); Some(t)
}
fn clock(x: &str) -> Option<i64> {
    let d = roxmltree::Document::parse(x).ok()?;
    let u = d.descendants().find(|n| n.tag_name().name() == "UTCDateTime")?;
    let g = |k: &str| u.descendants().find(|n| n.tag_name().name() == k)?.text()?.trim().parse::<i64>().ok();
    let n = |k: &str, lo: i64, hi: i64| g(k).filter(|v| (lo..=hi).contains(v));
    Some(days(n("Year", 1970, 2199)?, n("Month", 1, 12)?, n("Day", 1, 31)?) * 86400 + n("Hour", 0, 23)? * 3600 + n("Minute", 0, 59)? * 60 + n("Second", 0, 60)?)
}
/// The stream address on the device itself, without a login.
fn stream(u: &str, ip: Ipv4Addr) -> Option<String> {
    let (s, rest) = u.split_once("://")?;
    if !s.eq_ignore_ascii_case("rtsp") || rest.chars().any(|c| c.is_whitespace() || c.is_control()) { return None }
    let (host, path) = rest.split_at(rest.find(['/', '?']).unwrap_or(rest.len()));
    let port: u16 = host.rsplit('@').next()?.rsplit_once(':').and_then(|x| x.1.parse().ok()).unwrap_or(554);
    Some(format!("rtsp://{ip}:{port}{path}"))
}

#[derive(Clone, Debug, Default)]
pub struct Profile { token: String, source: String, codec: String, w: u32, h: u32, fps: u32, kbps: u32, url: String }
impl Profile {
    fn show(&self) -> Value { json!({"url": self.url, "codec": self.codec, "w": self.w, "h": self.h, "fps": self.fps, "kbps": self.kbps}) }
    fn area(&self) -> u32 { self.w.saturating_mul(self.h) }
}
fn profiles(x: &str) -> Vec<Profile> {
    let Ok(d) = roxmltree::Document::parse(x) else { return vec![] };
    d.descendants().filter(|n| n.tag_name().name() == "Profiles").filter_map(|p| {
        let sub = |k: &str| p.children().find(|c| c.tag_name().name() == k);
        let get = |n: roxmltree::Node, k: &str| n.descendants().find(|c| c.tag_name().name() == k).and_then(|c| c.text()).unwrap_or("").trim().to_string();
        let e = sub("VideoEncoderConfiguration")?;
        let codec = get(e, "Encoding").to_uppercase();
        if codec == "JPEG" || codec == "MPEG4" { return None } // neither recorded nor recognised
        Some(Profile { token: p.attribute("token")?.into(), source: sub("VideoSourceConfiguration").map(|s| get(s, "SourceToken")).unwrap_or_default(), codec,
            w: get(e, "Width").parse().unwrap_or(0), h: get(e, "Height").parse().unwrap_or(0), fps: get(e, "FrameRateLimit").parse::<f32>().unwrap_or(0.) as u32, kbps: get(e, "BitrateLimit").parse().unwrap_or(0), url: String::new() })
    }).collect()
}
/// One pair of streams for every lens: the largest picture, and one that is light but good enough to recognise things.
fn pick(ps: Vec<Profile>) -> Vec<(Profile, Option<Profile>)> {
    let mut by: Vec<(String, Vec<Profile>)> = vec![];
    for p in ps { match by.iter_mut().find(|b| b.0 == p.source) { Some(b) => b.1.push(p), None => by.push((p.source.clone(), vec![p])) } }
    by.into_iter().filter_map(|(_, v)| {
        let m = v.iter().rev().max_by_key(|p| p.area())?.clone();
        let far = |p: &Profile| ((p.area().max(1) as f32) / (704. * 480.)).ln().abs();
        let s = v.into_iter().filter(|p| p.url != m.url && (p.area() < m.area() || p.area() == 0))
            .min_by(|a, b| ((a.codec != "H264") as u8).cmp(&((b.codec != "H264") as u8)).then(far(a).total_cmp(&far(b))));
        Some((m, s))
    }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ranges() {
        assert_eq!(range("192.168.1.20").unwrap().len(), 1);
        assert_eq!(range("192.168.1.0/24").unwrap().len(), 254);
        assert_eq!(range("192.168.1.10-12, 10.0.0.1").unwrap().len(), 4);
        assert_eq!(range("192.168.1.7/32").unwrap().len(), 1);
        for bad in ["", "8.8.8.8", "192.168.1.0/16", "127.0.0.1", "192.168.1.9-3", "a", "192.168.0.0-192.169.0.0", "172.32.0.1", "192.168.255.250-192.169.0.3"] { assert!(range(bad).is_none(), "{bad}") }
    }
    #[test]
    fn times() {
        assert_eq!(stamp(1798290000), "2026-12-26T13:00:00Z"); assert_eq!(stamp(951782400), "2000-02-29T00:00:00Z");
        for t in (0..4_000_000_000i64).step_by(86400 * 13 + 7) { let s = stamp(t); assert_eq!(days(s[..4].parse().unwrap(), s[5..7].parse().unwrap(), s[8..10].parse().unwrap()), t / 86400) }
    }
    /// A device can answer anything; nothing of it may bring the recorder down.
    #[test]
    fn hostile_answers() {
        let deep = format!("{}{}", "<a>".repeat(150_000), "</a>".repeat(150_000)); let _ = (first(&deep, "b"), profiles(&deep), inside(&deep, "a", "b"));
        let bomb = format!("<!DOCTYPE x [<!ENTITY a \"{}\">{}]><x>&j;</x>", "z".repeat(1000), ('b'..='j').map(|c| format!("<!ENTITY {c} \"{}\">", format!("&{};", (c as u8 - 1) as char).repeat(20))).collect::<String>());
        assert!(first(&bomb, "x").len() < MOST);
        let time = |h: &str| clock(&format!("<x><UTCDateTime><Year>2026</Year><Month>12</Month><Day>26</Day><Hour>{h}</Hour><Minute>0</Minute><Second>0</Second></UTCDateTime></x>"));
        assert_eq!((time("13"), time("9223372036854775807"), time("-5")), (Some(1798290000), None, None));
    }
    #[test]
    fn logins() {
        // example of the ONVIF application programmer's guide
        let t = token("user", "userpassword", &B64.decode("LKqI6G/AikKCQrN0zqZFlg==").unwrap(), "2010-09-16T07:50:45Z");
        assert!(t.contains("tuOSpGlFlIXsozq4HFNeeGeFLEI="));
        // example of RFC 2617 has GET; the same with POST
        let a = digest(r#"Digest realm="a, b", qop="auth,auth-int", nonce="n1", opaque="o""#, "u", "p", "/x", "c").unwrap();
        let h = |s: &str| hex(Md5::digest(s)); let w = h(&format!("{}:n1:00000001:c:auth:{}", h("u:a, b:p"), h("POST:/x")));
        assert!(a.contains(&w) && a.contains(r#"opaque="o""#));
        assert!(digest("Basic realm=x", "u", "p", "/", "c").is_none());
    }
    #[test]
    fn login_stays_with_the_device() {
        let at = At::new(Ipv4Addr::new(192, 168, 1, 9), 80, PATH).unwrap();
        assert_eq!(at.moved("http://6.6.6.6:8000/onvif/media"), At { port: 8000, path: "/onvif/media".into(), ..at.clone() });
        assert_eq!(at.moved("http://x/onvif/media").port, 80);
        assert_eq!(stream("rtsp://a:b@6.6.6.6:555/s?x=1", at.ip).unwrap(), "rtsp://192.168.1.9:555/s?x=1");
        assert_eq!(stream("rtsp://6.6.6.6/s", at.ip).unwrap(), "rtsp://192.168.1.9:554/s");
        assert!(stream("http://h/", at.ip).is_none());
        assert!(At::new(Ipv4Addr::LOCALHOST, 80, PATH).is_none());
    }
    #[test]
    fn same_stream() {
        assert!(same("rtsp://u:p@1.1.1.1/Streaming/Channels/102", "rtsp://1.1.1.1:554/Streaming/Channels/102?transportmode=unicast&profile=P2"));
        assert!(!same("rtsp://u:p@1.1.1.1/Streaming/Channels/102", "rtsp://1.1.1.1:554/Streaming/Channels/101?transportmode=unicast"));
        assert!(!same("rtsp://1.1.1.1/cam/realmonitor?channel=1&subtype=1", "rtsp://1.1.1.1/cam/realmonitor?channel=1&subtype=0&unicast=true"));
        assert!(same("rtsp://1.1.1.1/cam/realmonitor?channel=1&subtype=1", "rtsp://1.1.1.1/cam/realmonitor?channel=1&subtype=1&unicast=true"));
    }
    #[test]
    fn streams() {
        let p = |t: &str, s: &str, c: &str, w: u32, h: u32| Profile { token: t.into(), source: s.into(), codec: c.into(), w, h, fps: 15, kbps: 0, url: t.into() };
        let r = pick(vec![p("m", "1", "H265", 3840, 2160), p("t", "1", "H264", 1920, 1080), p("s", "1", "H264", 640, 360), p("q", "1", "H265", 704, 480), p("m2", "2", "H264", 1920, 1080)]);
        assert_eq!(r.len(), 2); assert_eq!((r[0].0.token.as_str(), r[0].1.as_ref().unwrap().token.as_str()), ("m", "s")); assert!(r[1].1.is_none());
    }
}

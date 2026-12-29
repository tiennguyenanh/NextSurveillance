//! Which ports to use, and who is on the other side when a reverse proxy stands in between.
//! Six in a row belong to the app: the page on the first, live video on the fifth, the others only inside the NAS.
use axum::http::HeaderMap;
use std::{fs, net::{IpAddr, TcpListener, UdpSocket}, path::{Path, PathBuf}, time::Duration};

pub const USUAL: u16 = 5678;
const ROW: u16 = 6;
/// Tried in this order when the usual one is taken.
const OTHERS: [u16; 8] = [8900, 8910, 8920, 9670, 9870, 18900, 28900, 38900];
const FILE: &str = "port";

fn open(p: u16) -> bool { TcpListener::bind(("0.0.0.0", p)).is_ok() }
/// Nobody listens on any of the six, apart from ourselves.
fn free(p: u16, ours: Option<u16>) -> bool {
    let mine = |n: u16| ours.is_some_and(|o| (o..o + ROW).contains(&n));
    (p..p + ROW).all(|n| mine(n) || open(n)) && (mine(p + 4) || UdpSocket::bind(("0.0.0.0", p + 4)).is_ok())
}
/// The ports of installed packages: one that is stopped now wants its port back later.
fn reserved(packages: &Path) -> Vec<u16> {
    fs::read_dir(packages).into_iter().flatten().flatten().filter(|d| d.file_name() != "NextSurveillance")
        .filter_map(|d| fs::read_to_string(d.path().join("INFO")).ok())
        .filter_map(|i| i.lines().find_map(|l| l.trim().strip_prefix("adminport=")?.trim_matches('"').trim().parse().ok())).collect()
}
#[derive(PartialEq, Debug)]
pub enum No { Number, Taken }
/// May the user have this one?
pub fn allowed(p: u16, ours: u16, packages: &Path) -> Result<(), No> {
    if !(1024..=65_535 - ROW).contains(&p) { return Err(No::Number) }
    // browsers refuse these: 5060 and 5061 (telephony), 6000 (X11), 6566, 6665-6669 and 6697 (chat)
    if [1719, 1720, 1723, 2049, 3659, 4045, 4190, 5060, 5061, 6000, 6566, 6665, 6666, 6667, 6668, 6669, 6679, 6697, 10080].contains(&p) { return Err(No::Number) }
    if !free(p, Some(ours)) || reserved(packages).iter().any(|r| (p..p + ROW).contains(r)) { return Err(No::Taken) }
    Ok(())
}
pub fn save(var: &Path, p: u16) -> std::io::Result<()> {
    crate::config::write_private(&var.join(FILE), format!("{p}\n").as_bytes())
}
/// The port for this start. The first time a free one is looked for and kept; later the kept one is used, so that addresses stay valid.
/// Only if another program sits on it, a different one serves until the next start.
pub fn choose(var: &Path, packages: &Path, patience: Duration) -> u16 {
    let kept: Option<u16> = fs::read_to_string(var.join(FILE)).ok().and_then(|s| s.trim().parse().ok()).filter(|p| (1024..=65_535 - ROW).contains(p));
    if let Some(p) = kept {
        // after a restart the parts of the last run may need a moment to go
        let began = std::time::Instant::now();
        loop {
            if free(p, None) { return p }
            if began.elapsed() >= patience { break }
            std::thread::sleep(Duration::from_millis(200))
        }
        println!("port {p} is used by another program");
    }
    let held = reserved(packages);
    let good = |p: &u16| free(*p, None) && !held.iter().any(|r| (*p..*p + ROW).contains(r));
    let p = std::iter::once(USUAL).chain(OTHERS).find(good).or_else(|| (20_000..60_000).step_by(10).find(good)).unwrap_or(USUAL);
    if kept.is_none() { if let Err(e) = save(var, p) { println!("cannot keep the port: {e}") } }
    p
}
/// The icon on the DSM desktop leads to this port. False when DSM does not let us change it.
pub fn icon(ui: &Path, p: u16) -> bool {
    let set = || -> std::io::Result<()> {
        let old = fs::read_to_string(ui)?;
        let mut v: serde_json::Value = serde_json::from_str(&old)?;
        let a = &mut v[".url"]["NextSurveillance.App"];
        if a["port"] == p.to_string() { return Ok(()) }
        a["port"] = p.to_string().into();
        fs::write(ui, v.to_string()) // in place: owner and rights stay
    };
    set().map_err(|e| println!("cannot change the port of the DSM icon: {e}")).is_ok()
}

/// In the home network, a VPN (Tailscale included) or this machine.
pub fn home(a: IpAddr) -> bool {
    match a.to_canonical() {
        IpAddr::V4(a) => { let o = a.octets(); a.is_private() || a.is_loopback() || a.is_link_local() || o[0] == 100 && (64..128).contains(&o[1]) }
        IpAddr::V6(a) => a.is_loopback() || a.segments()[0] & 0xfe00 == 0xfc00 || a.segments()[0] & 0xffc0 == 0xfe80,
    }
}
/// What counts as one caller: with IPv6 everybody has a whole network of addresses.
pub fn whole(a: IpAddr) -> IpAddr {
    match a.to_canonical() { IpAddr::V6(a) => { let s = a.segments(); std::net::Ipv6Addr::new(s[0], s[1], s[2], s[3], 0, 0, 0, 0).into() } a => a }
}
fn this_machine(a: IpAddr) -> bool { a.is_loopback() || UdpSocket::bind((a, 0)).is_ok() }
/// Who really asks. A reverse proxy at home adds the address it was called from at the end; what stands before may be invented.
/// `None` when a proxy on this machine does not say it. Callers from the internet are never believed.
pub fn caller(peer: IpAddr, h: &HeaderMap) -> Option<IpAddr> {
    let peer = peer.to_canonical();
    if !home(peer) { return Some(peer) }
    let last = h.get_all("x-forwarded-for").iter().next_back().and_then(|v| v.to_str().ok()).and_then(|v| v.rsplit(',').next()).map(str::trim)
        .and_then(|v| v.parse::<IpAddr>().ok().or_else(|| v.parse::<std::net::SocketAddr>().ok().map(|a| a.ip())));
    match last { Some(a) => Some(a.to_canonical()), None if this_machine(peer) => None, None => Some(peer) }
}
pub fn secure(h: &HeaderMap) -> bool { h.get("x-forwarded-proto").is_some_and(|v| v.as_bytes().eq_ignore_ascii_case(b"https")) }
pub fn packages() -> PathBuf { PathBuf::from("/var/packages") }

#[cfg(test)]
mod tests {
    use super::*;
    fn dir(n: &str) -> PathBuf { let d = std::env::temp_dir().join(format!("ns-p{}-{n}", std::process::id())); let _ = fs::remove_dir_all(&d); fs::create_dir_all(&d).unwrap(); d }
    #[test]
    fn a_free_port_is_found_and_kept() {
        let (v, k) = (dir("v"), dir("k"));
        fs::create_dir_all(k.join("n8n")).unwrap(); fs::write(k.join("n8n/INFO"), "package=\"n8n\"\nadminport=\"5678\"\n").unwrap();
        let p = choose(&v, &k, Duration::ZERO); assert!(p != USUAL && free(p, None), "a stopped package keeps its port");
        assert_eq!(choose(&v, &dir("none"), Duration::ZERO), p, "kept, though 5678 is free by now");
        let l = TcpListener::bind(("127.0.0.1", p + 2)).unwrap(); // somebody took an inner one
        let q = choose(&v, &k, Duration::ZERO); assert!(q != p && !(p..p + ROW).contains(&q));
        assert_eq!(fs::read_to_string(v.join("port")).unwrap().trim(), p.to_string(), "only for this start"); drop(l);
        assert_eq!(choose(&v, &k, Duration::ZERO), p);
        assert_eq!((allowed(80, p, &k), allowed(65_533, p, &k), allowed(6000, p, &k), allowed(5675, p, &k)), (Err(No::Number), Err(No::Number), Err(No::Number), Err(No::Taken)));
        let l = TcpListener::bind(("0.0.0.0", p)).unwrap(); assert_eq!(allowed(p + 2, p, &k), Ok(()), "our own ones are no obstacle"); drop(l);
        let u = UdpSocket::bind(("0.0.0.0", 28_914)).unwrap(); assert_eq!(allowed(28_910, p, &k), Err(No::Taken)); drop(u);
        let _ = (fs::remove_dir_all(v), fs::remove_dir_all(k));
    }
    #[test]
    fn the_icon_follows() {
        let d = dir("i"); let f = d.join("config"); fs::copy("../spk/ui/config", &f).unwrap();
        assert!(icon(&f, 8900)); let v: serde_json::Value = serde_json::from_str(&fs::read_to_string(&f).unwrap()).unwrap();
        let a = &v[".url"]["NextSurveillance.App"]; assert_eq!((a["port"].as_str(), a["protocol"].as_str(), a["type"].as_str()), (Some("8900"), Some("http"), Some("url")));
        assert!(!icon(&d.join("missing"), 8900)); let _ = fs::remove_dir_all(d);
    }
    #[test]
    fn who_asks() {
        let h = |v: &[&str]| { let mut h = HeaderMap::new(); for v in v { h.append("x-forwarded-for", v.parse().unwrap()); } h };
        let ip = |s: &str| s.parse::<IpAddr>().unwrap(); let me = ip("127.0.0.1");
        assert_eq!(caller(me, &h(&["1.2.3.4, 203.0.113.9"])), Some(ip("203.0.113.9")), "what the caller invented is not believed");
        assert_eq!(caller(me, &h(&["192.168.1.5", "203.0.113.9"])), Some(ip("203.0.113.9")));
        assert_eq!(caller(ip("203.0.113.9"), &h(&["192.168.1.5"])), Some(ip("203.0.113.9")), "from the internet nothing is believed");
        assert_eq!(caller(me, &h(&[])), None); assert_eq!(caller(ip("192.168.77.5"), &h(&[])), Some(ip("192.168.77.5")));
        assert_eq!(caller(me, &h(&["::ffff:192.168.1.5"])), Some(ip("192.168.1.5")));
        assert_eq!((whole(ip("2001:db8:1:2:3:4:5:6")), whole(ip("::ffff:1.2.3.4"))), (ip("2001:db8:1:2::"), ip("1.2.3.4")));
        for (a, y) in [("192.168.1.2", true), ("100.101.1.1", true), ("fd00::1", true), ("8.8.8.8", false), ("100.128.0.1", false), ("2001:db8::1", false), ("::ffff:8.8.8.8", false)] { assert_eq!(home(ip(a)), y, "{a}") }
    }
}

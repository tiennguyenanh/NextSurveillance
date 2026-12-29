//! The texts of the page. Each language is one JSON file; the owner can load further ones or correct those that come with the package.
//! A file holds nothing but texts: the page shows them as text, never as HTML or code.
use serde_json::{json, Map, Value};
use std::{fs, path::Path};

type Texts = Map<String, Value>;
const OURS: [(&str, &str); 10] = [
    ("en", include_str!("../../web/lang/en.json")), ("vi", include_str!("../../web/lang/vi.json")), ("zh-CN", include_str!("../../web/lang/zh-CN.json")),
    ("zh-TW", include_str!("../../web/lang/zh-TW.json")), ("ja", include_str!("../../web/lang/ja.json")), ("ko", include_str!("../../web/lang/ko.json")),
    ("de", include_str!("../../web/lang/de.json")), ("fr", include_str!("../../web/lang/fr.json")), ("es", include_str!("../../web/lang/es.json")), ("pt-BR", include_str!("../../web/lang/pt-BR.json")),
];
const MOST: usize = 50;

fn ours(code: &str) -> Option<Texts> { OURS.iter().find(|o| o.0 == code).map(|o| serde_json::from_str(o.1).expect("own language file")) }
/// Such as `it` or `pt-PT`; becomes a file name, so nothing else is let through.
pub fn code(c: &str) -> bool {
    let mut p = c.split('-');
    p.next().is_some_and(|a| (2..=3).contains(&a.len()) && a.bytes().all(|b| b.is_ascii_lowercase())) && c.len() <= 16 && p.all(|a| (2..=8).contains(&a.len()) && a.bytes().all(|b| b.is_ascii_alphanumeric()))
}
fn loaded(var: &Path, c: &str) -> Option<Texts> { serde_json::from_slice(&fs::read(var.join("lang").join(format!("{c}.json"))).ok()?).ok() }
/// English below, then what comes with the package.
fn base(c: &str) -> Texts { let mut t = ours("en").unwrap(); if let Some(o) = ours(c) { t.extend(o) } t }
/// A text fits when it keeps the places for numbers.
fn fits(k: &str, was: &str, new: &str) -> bool {
    !new.trim().is_empty() && new.chars().count() <= 2000 && ['#', '@'].iter().all(|&s| !was.contains(s) || new.contains(s)) && (k != "wd" || new.split(',').count() == 7)
}
/// All texts of a language, complete.
pub fn texts(var: &Path, c: &str) -> Option<Texts> {
    if !code(c) { return None }
    let mine = loaded(var, c);
    if mine.is_none() && ours(c).is_none() { return None }
    let mut t = base(c);
    for (k, v) in mine.unwrap_or_default() { if let (Some(Value::String(was)), Value::String(new)) = (t.get(&k), &v) { if k.starts_with('_') || fits(&k, was, new) { t.insert(k, v); } } }
    t.insert("_lang".into(), json!(c)); Some(t)
}
/// [{code, name, own}]: `own` when the owner loaded something for it.
pub fn list(var: &Path) -> Value {
    let mut c: Vec<String> = OURS.iter().map(|o| o.0.to_string()).collect();
    let mut more: Vec<String> = fs::read_dir(var.join("lang")).into_iter().flatten().flatten().filter_map(|e| e.file_name().to_str()?.strip_suffix(".json").map(String::from)).filter(|n| code(n)).collect();
    more.sort(); let own = more.clone(); more.retain(|n| !c.contains(n)); c.extend(more);
    c.iter().filter_map(|c| Some(json!({ "code": c, "name": texts(var, c)?["_name"], "own": own.contains(c) }))).collect()
}
/// Keep what differs from the texts of the package, so that texts of later versions still come through.
pub fn load(var: &Path, new: Texts) -> Result<Value, &'static str> {
    let word = |k: &str| new.get(k).and_then(|v| v.as_str()).map(str::trim).unwrap_or("").to_string();
    let (c, name) = (word("_lang"), word("_name"));
    if !code(&c) || name.is_empty() || name.chars().count() > 40 { return Err("bad_code") }
    let d = var.join("lang");
    if !d.join(format!("{c}.json")).exists() && fs::read_dir(&d).map(|r| r.count()).unwrap_or(0) >= MOST { return Err("bad_lang") }
    let b = base(&c); let mut keep = Texts::new(); let mut odd = vec![];
    for (k, was) in b.iter().filter(|(k, _)| !k.starts_with('_')) {
        match new.get(k) { None => {} Some(v) if v == was => {} Some(Value::String(s)) if fits(k, was.as_str().unwrap_or(""), s) => { keep.insert(k.clone(), json!(s)); } Some(_) => odd.push(k.clone()) }
    }
    let took = keep.len();
    if took == 0 && ours(&c).is_none() { return Err("bad_lang") }
    keep.insert("_name".into(), json!(name));
    fs::create_dir_all(&d).and_then(|_| crate::config::write_private(&d.join(format!("{c}.json")), &serde_json::to_vec_pretty(&keep)?)).map_err(|_| "io")?;
    Ok(json!({ "code": c, "took": took, "odd": odd }))
}
pub fn drop(var: &Path, c: &str) { if code(c) { let _ = fs::remove_file(var.join("lang").join(format!("{c}.json"))); } }

#[cfg(test)]
mod tests {
    use super::*;
    fn dir(n: &str) -> std::path::PathBuf { let d = std::env::temp_dir().join(format!("nslang{n}{}", std::process::id())); let _ = fs::remove_dir_all(&d); fs::create_dir_all(&d).unwrap(); d }
    fn of(v: Value) -> Texts { v.as_object().unwrap().clone() }
    #[test] fn every_language_is_whole() {
        let en = ours("en").unwrap();
        for (c, _) in OURS {
            let o = ours(c).unwrap(); assert_eq!(o["_lang"], c); assert!(o.keys().eq(en.keys()), "{c}");
            for (k, v) in &o { let (a, b) = (en[k].as_str().unwrap(), v.as_str().unwrap()); assert!(k.starts_with('_') || fits(k, a, b), "{c} {k}"); assert!(k.starts_with('_') || a.contains('#') == b.contains('#'), "{c} {k}"); }
        }
    }
    #[test] fn codes() { for c in ["it", "pt-PT", "fil", "zh-Hant-HK"] { assert!(code(c)) } for c in ["", "IT", "../a", "it/..", "it-", "i", "it.json", "italian"] { assert!(!code(c), "{c}") } }
    #[test] fn new_language_falls_back_to_english_and_goes() {
        let d = dir("a"); let r = load(&d, of(json!({"_lang":"it","_name":"Italiano","live":"Dal vivo","percam":"camere","nonsense":"x","rec":5,"save":"Save"}))).unwrap();
        assert_eq!(r["took"], 1); assert_eq!(r["odd"].as_array().unwrap().len(), 2);
        let t = texts(&d, "it").unwrap(); assert_eq!(t["live"], "Dal vivo"); assert_eq!(t["save"], "Save"); assert!(t["percam"].as_str().unwrap().contains('#')); assert!(!t.contains_key("nonsense"));
        assert_eq!(list(&d).as_array().unwrap().len(), 11); drop(&d, "it"); assert!(texts(&d, "it").is_none()); let _ = fs::remove_dir_all(d);
    }
    #[test] fn a_correction_leaves_the_rest() {
        let d = dir("b"); let mut t = texts(&d, "de").unwrap(); t.insert("live".into(), json!("Direkt")); assert_eq!(load(&d, t).unwrap()["took"], 1);
        let t = texts(&d, "de").unwrap(); assert_eq!(t["live"], "Direkt"); assert_eq!(t["save"], "Speichern"); drop(&d, "de"); assert_eq!(texts(&d, "de").unwrap()["live"], "Live");
        assert_eq!(load(&d, of(json!({"_lang":"../x","_name":"a","live":"b"}))), Err("bad_code")); let _ = fs::remove_dir_all(d);
    }
}

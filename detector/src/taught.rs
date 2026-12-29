//! What the user said about the events of one camera, and what follows from it.
//! One line per answer in <events>/<camera>/taught.log, written by the manager; a later line about the same event counts.
//! Nothing follows from a single answer: a slip of the finger must not make anybody invisible.
use crate::vision::Rect;
use std::{collections::BTreeMap, path::Path};

const PERSON: usize = 0;
const PET: usize = 3;
/// There is nothing at all.
pub const NOTHING: usize = 4;
/// From this share of the person on, an animal counts; and so much of an animal must be in whoever is as small as one.
const USUAL: (f32, f32) = (0.25, 0.06);

pub struct Answer { pub kind: usize, pub said: usize, pub r: Rect, pub marks: [f32; 4] }
pub struct Taught { pub ratio: f32, pub wild: f32,
    /// Where something was taken for the wrong thing more than once: box, taken for, really.
    places: Vec<(Rect, usize, usize)> }
impl Default for Taught { fn default() -> Self { Taught { ratio: USUAL.0, wild: USUAL.1, places: vec![] } } }

/// The answers by event and the kind it was reported as; `size` is that of the picture.
pub fn read(dir: &Path, kinds: &[&str], size: (f32, f32)) -> BTreeMap<(u64, usize), Answer> {
    let mut all = BTreeMap::new();
    for l in std::fs::read_to_string(dir.join("taught.log")).unwrap_or_default().lines() {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(l) else { continue }; // cut by a power loss
        let of = |k: &str| kinds.iter().position(|x| Some(*x) == v[k].as_str());
        let (Some(id), Some(kind)) = (v["id"].as_u64(), of("kind")) else { continue };
        let list = |k: &str| { let mut o = [0f32; 4]; for (o, x) in o.iter_mut().zip(v[k].as_array().into_iter().flatten()) { *o = x.as_f64().unwrap_or(0.) as f32 } o };
        let said = if v["said"] == "none" { Some(NOTHING) } else { of("said") };
        let b = list("box");
        match said { // taken back, or "do not know"
            None => { all.remove(&(id, kind)); }
            Some(said) => { all.insert((id, kind), Answer { kind, said, marks: list("marks"), r: Rect { x1: b[0] * size.0, y1: b[1] * size.1, x2: b[2] * size.0, y2: b[3] * size.1 } }); }
        }
    }
    while all.len() > 500 { all.pop_first(); }
    all
}

/// Person or animal, judged from the marks of an event nearly as the tracker does.
fn verdict(m: &[f32; 4], (ratio, wild): (f32, f32)) -> usize {
    let [man, beast, size, way] = *m;
    if beast >= 0.08 && beast > ratio * man { if size >= 0.55 && man >= 0.3 { PERSON } else { PET } }
    else if size > 0. && size < 0.42 && way >= 0.8 && beast >= wild { PET } else { PERSON }
}

impl Taught {
    pub fn new<'a>(all: impl Iterator<Item = &'a Answer>) -> Taught {
        let all: Vec<&Answer> = all.collect();
        let mut t = Taught::default();
        // the limits between person and animal, only within what is reasonable anywhere
        let known: Vec<(&[f32; 4], usize)> = all.iter().filter(|a| a.kind % 3 == 0 && a.said % 3 == 0 && a.marks[0] + a.marks[1] > 0.).map(|a| (&a.marks, a.said)).collect();
        let wrong = |p| -> Vec<bool> { known.iter().map(|(m, said)| verdict(m, p) != *said).collect() };
        let now = wrong(USUAL);
        let cost = |w: &[bool]| w.iter().zip(&known).map(|(w, k)| if !*w { 0 } else if k.1 == PERSON { 2 } else { 1 }).sum::<u32>();
        let far = |p: (f32, f32)| (p.0 / USUAL.0).ln().abs() + (p.1 / USUAL.1).ln().abs();
        let mut best = (cost(&now), USUAL);
        for r in [0.15, 0.2, 0.25, 0.33, 0.45, 0.6] { for g in [0.035, 0.045, 0.06, 0.08, 0.11, 0.15] {
            let (p, w) = ((r, g), wrong((r, g)));
            let mended = w.iter().zip(&now).filter(|(w, n)| !**w && **n).count();
            let lost = w.iter().zip(&now).zip(&known).any(|((w, n), k)| *w && !*n && k.1 == PERSON); // a person recognised now stays one
            if mended < 2 || lost { continue }
            let c = cost(&w);
            if c < best.0 || c == best.0 && far(p) < far(best.1) { best = (c, p) }
        } }
        (t.ratio, t.wild) = best.1;
        for (i, a) in all.iter().enumerate() {
            if a.said == a.kind { continue }
            let here = |b: &&&Answer| b.kind == a.kind && b.r.iou(&a.r) > 0.5;
            let same = all.iter().filter(here).filter(|b| b.said == a.said).count();
            // for each place once, with the newest box; whoever says otherwise as often is believed too
            if same >= 2 && same > all.iter().filter(here).filter(|b| b.said != a.said).count() && !all[i + 1..].iter().filter(here).any(|b| b.said == a.said) { t.places.push((a.r, a.kind, a.said)) }
        }
        t
    }
    pub fn tell(&self) -> String { format!("limits {} {}, places {}", self.ratio, self.wild, self.places.len()) }
    /// What is really there, when something that did not come from elsewhere is taken for `kind` in this very place.
    pub fn really(&self, r: &Rect, kind: usize) -> Option<usize> { self.places.iter().rev().find(|p| p.1 == kind && p.0.iou(r) > 0.5).map(|p| p.2) }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn at(x: f32) -> Rect { Rect { x1: x, y1: 100., x2: x + 40., y2: 200. } }
    fn a(kind: usize, said: usize, x: f32, marks: [f32; 4]) -> Answer { Answer { kind, said, r: at(x), marks } }
    #[test]
    fn limits_move_with_the_answers() {
        let (cat, man) = ([0.7, 0.14, 0., 1.], [0.8, 0.03, 0., 1.]); // a camera that has not learned the size
        assert_eq!((verdict(&cat, USUAL), verdict(&man, USUAL)), (PERSON, PERSON));
        let t = Taught::new([a(0, 3, 0., cat)].iter()); assert_eq!((t.ratio, t.wild), USUAL, "one answer changes nothing");
        let t = Taught::new([a(0, 3, 0., cat), a(0, 3, 300., cat), a(0, 0, 500., man)].iter());
        assert!(t.ratio < 0.25 && t.ratio >= 0.15 && verdict(&cat, (t.ratio, t.wild)) == PET && verdict(&man, (t.ratio, t.wild)) == PERSON);
        // a person who looks the same is known: then the cat has to stay a person
        let t = Taught::new([a(0, 3, 0., cat), a(0, 3, 300., cat), a(0, 0, 500., [0.7, 0.16, 0., 1.])].iter()); assert_eq!(t.ratio, 0.25);
        // children in a toy car, small and with a little of an animal
        let child = [0.6, 0.07, 0.38, 1.5];
        let t = Taught::new([a(3, 0, 0., child), a(3, 0, 300., child)].iter()); assert!(t.wild > 0.07 && verdict(&child, (t.ratio, t.wild)) == PERSON);
        // people reported as animals
        let odd = [0.6, 0.2, 0., 0.5];
        let t = Taught::new([a(3, 0, 0., odd), a(3, 0, 300., odd)].iter()); assert!(t.ratio > 0.33 && t.ratio <= 0.6);
    }
    #[test]
    fn places_need_two() {
        let m = [0.6, 0., 0., 0.];
        assert_eq!(Taught::new([a(0, 4, 0., m)].iter()).really(&at(0.), 0), None);
        let t = Taught::new([a(0, 4, 0., m), a(0, 4, 5., m)].iter());
        assert_eq!((t.really(&at(3.), 0), t.really(&at(30.), 0), t.really(&at(3.), 2), t.places.len()), (Some(NOTHING), None, None, 1));
        assert_eq!(Taught::new([a(0, 4, 0., m), a(0, 4, 5., m), a(0, 0, 2., m), a(0, 0, 2., m)].iter()).really(&at(3.), 0), None, "people stand there too");
    }
    #[test]
    fn answers_from_the_file() {
        let d = std::env::temp_dir().join(format!("ns-t{}", std::process::id())); std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("taught.log"), "{\"id\":1,\"kind\":\"person\",\"said\":\"none\",\"box\":[0.1,0.1,0.2,0.2],\"marks\":[0.5,0.1,0,0]}\n{\"id\":2,\"kind\":\"pet\",\"said\":\"person\",\"box\":[0,0,1,1]}\n{\"id\":3,\"kind\":\"car\",\"said\":\"bike\",\"box\":[0,0,1,1]}\n{\"id\":2,\"kind\":\"pet\",\"said\":\"\"}\n{\"id\":4,\"ki").unwrap();
        let r = read(&d, &["person", "bike", "car", "pet"], (100., 100.));
        assert_eq!(r.iter().map(|(k, a)| (k.0, a.kind, a.said)).collect::<Vec<_>>(), [(1, 0, NOTHING), (3, 2, 1)]); assert!((r[&(1, 0)].r.x2 - 20.).abs() < 0.01);
        std::fs::remove_dir_all(d).unwrap();
    }
}

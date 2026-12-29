//! Pure image and tracking logic: motion map, YOLOX pre/post-processing, tracker.
use crate::taught::Taught;
pub const W: usize = 960;
pub const H: usize = 540;
const C: usize = 10; // motion cell size in pixels
const MW: usize = W / C;
const MH: usize = H / C;

pub const KINDS: [&str; 4] = ["person", "bike", "car", "pet"];
/// The model's own classes, by kind. All animals count as "pet": poultry is seen as "bird",
/// and a small cat or cow is often taken for a bear or an elephant.
fn kind_of(coco: usize) -> Option<usize> {
    match coco { 0 => Some(0), 1 | 3 => Some(1), 2 | 5 | 7 => Some(2), 14..=23 => Some(3), _ => None }
}
/// The same in the older numbering with gaps.
fn kind_of_91(coco: usize) -> Option<usize> {
    match coco { 1 => Some(0), 2 | 4 => Some(1), 3 | 6 | 8 => Some(2), 16..=25 => Some(3), _ => None }
}

/// Box in pixels of the W x H frame.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect { pub x1: f32, pub y1: f32, pub x2: f32, pub y2: f32 }
impl Rect {
    pub fn area(&self) -> f32 { (self.x2 - self.x1).max(0.) * (self.y2 - self.y1).max(0.) }
    fn inter(&self, o: &Rect) -> f32 { Rect { x1: self.x1.max(o.x1), y1: self.y1.max(o.y1), x2: self.x2.min(o.x2), y2: self.y2.min(o.y2) }.area() }
    pub fn iou(&self, o: &Rect) -> f32 { let i = self.inter(o); i / (self.area() + o.area() - i).max(1.) }
    /// Is most of `o` inside this box (with some margin)?
    pub fn covers(&self, o: &Rect) -> bool {
        let (w, h) = ((self.x2 - self.x1) * 0.25 + 10., (self.y2 - self.y1) * 0.25 + 10.);
        Rect { x1: self.x1 - w, y1: self.y1 - h, x2: self.x2 + w, y2: self.y2 + h }.inter(o) > 0.5 * o.area()
    }
    pub fn center(&self) -> (f32, f32) { ((self.x1 + self.x2) / 2., (self.y1 + self.y2) / 2.) }
    /// Cut by an edge of the picture: how large it really is cannot be seen.
    fn cut(&self) -> bool { self.x1 < 4. || self.y1 < 4. || self.x2 > W as f32 - 4. || self.y2 > H as f32 - 4. }
    /// Does it stand inside the watched area? What counts is the middle of its lower edge.
    pub fn stands(&self, zone: &[[f32; 2]]) -> bool { inside(zone, (self.x1 + self.x2) / 2. / W as f32, self.y2 / H as f32) }
}
#[derive(Clone, Copy, Debug, Default)]
pub struct Det { pub r: Rect, pub kind: usize, pub score: f32,
    /// The kind was seen in a closer look, and whether one was tried at all.
    pub close: bool, pub asked: bool,
    /// How much of a person and how much of an animal the model saw in this very box.
    pub human: f32, pub beast: f32,
    /// What the kind was judged from, over all looks: person, animal, height against a person there (0 = unknown), way walked in own sizes.
    pub marks: [f32; 4] }
impl Det {
    fn at(r: Rect) -> Det { Det { r, ..Det::default() } }
    pub fn living(&self) -> bool { self.kind == 0 || self.kind == 3 }
    /// The same object as `o`, as far as the kind goes: a small animal is often taken for a person and the other way round.
    pub fn alike(&self, o: &Det) -> bool { self.kind == o.kind || self.vehicle() && o.vehicle() || self.living() && o.living() && self.r.iou(&o.r) > 0.3 }
    /// Two looks at the same person or animal at the same moment.
    fn join(&mut self, o: &Det) { let (a, b) = (self.evidence(), o.evidence()); (self.human, self.beast) = ((a.0 + b.0) / 2., (a.1 + b.1) / 2.); self.kind = if self.beast > self.human { 3 } else { 0 } }
    fn evidence(&self) -> (f32, f32) { if self.human + self.beast > 0. { (self.human, self.beast) } else if self.kind == 3 { (0., self.score) } else { (self.score, 0.) } }
    /// Taken for a person, with a trace of an animal that people hardly ever have.
    fn odd(&self) -> bool { let (h, b) = self.evidence(); self.kind == 0 && b >= 0.04 && b > 0.06 * h }
    pub fn vehicle(&self) -> bool { self.kind == 1 || self.kind == 2 }
}
/// Where something found in the enlarged `part` is in the whole picture.
pub fn back(r: &Rect, part: &Rect) -> Rect {
    let (kx, ky) = ((part.x2 - part.x1) / W as f32, (part.y2 - part.y1) / H as f32);
    Rect { x1: part.x1 + r.x1 * kx, y1: part.y1 + r.y1 * ky, x2: part.x1 + r.x2 * kx, y2: part.y1 + r.y2 * ky }
}
/// Take over the kind found in the closer look at `r`.
pub fn settle(all: &mut [Det], near: &[Det], part: &Rect, r: &Rect) {
    if let Some(d) = all.iter_mut().find(|d| d.living() && d.r.iou(r) > 0.6) {
        if let Some(n) = near.iter().filter(|n| n.living() && back(&n.r, part).iou(&d.r) > 0.4).max_by(|a, b| a.score.total_cmp(&b.score)) { d.join(n) }
        d.asked = true;
        return
    }
    let Some(d) = all.iter_mut().find(|d| d.vehicle() && d.r.iou(r) > 0.6) else { return };
    let here = |n: &&Det| n.vehicle() && back(&n.r, part).iou(&d.r) > 0.4;
    if let Some(k) = near.iter().filter(here).max_by(|a, b| a.score.total_cmp(&b.score)).map(|n| n.kind) { (d.kind, d.close) = (k, true) }
    d.asked = true;
}

// ---------- motion
#[derive(Default)]
pub struct Motion { bg: Vec<f32>, rate: Vec<f32>, pub changed: Vec<bool>, habit: Vec<f32>, mask: Vec<bool>, since: Vec<u32>, n: u32, last: Vec<f32>,
    /// Where it moves right now, one box per group of places.
    pub spots: Vec<Rect>,
    /// Any recent movement, however small: where a closer look is worth it.
    pub hints: Vec<Rect>, hinted: u32,
    /// Movement worth recording inside the watched area.
    pub stir: bool,
    /// How many places something new moves in: tells the moment when it was in full view.
    pub burst: usize,
    /// Places where closer looks found nothing several times, see `Dull`.
    pub dull: Vec<bool> }
/// `Dull`: only such places move. They are still looked at, but not all the time.
#[derive(PartialEq, Debug)]
pub enum Level { None, Dull, Usual, New }
impl Motion {
    pub fn new(zone: &[[f32; 2]]) -> Self {
        let mask = (0..MW * MH).map(|i| inside(zone, ((i % MW) as f32 + 0.5) / MW as f32, ((i / MW) as f32 + 0.5) / MH as f32)).collect();
        Motion { rate: vec![0.; MW * MH], changed: vec![false; MW * MH], habit: vec![0.; MW * MH], mask, since: vec![0; MW * MH], n: 100, dull: vec![false; MW * MH], ..Motion::default() }
    }
    /// Compare a BGR frame with the slowly updated background. Cells that change
    /// all the time (on-screen clock, leaves) only count as `Usual`.
    pub fn update(&mut self, f: &[u8], alpha: f32) -> Level {
        let m = Self::cells(f);
        self.spots.clear();
        if self.bg.is_empty() { self.last = m.clone(); self.bg = m; return Level::None }
        // ignore overall brightness changes (clouds, exposure)
        let shift = m.iter().zip(&self.bg).map(|(a, b)| a - b).sum::<f32>() / m.len() as f32;
        let (mut n, mut mine, mut awake, mut fresh, mut stir) = (0, 0, 0, 0, 0);
        self.n += 1;
        let window = if alpha > 0.1 { 3 } else { 10 }; // pictures: about two seconds, or three key frames
        let learn = (alpha / 150.).max(1. / (self.n - 100) as f32);
        for i in 0..m.len() {
            let c = (m[i] - self.bg[i] - shift).abs() > 9.;
            if c && !self.changed[i] { self.since[i] = self.n }
            self.changed[i] = c;
            // Something real sweeps over many places within two seconds; digits of the clock on
            // the picture only change where they are. `habit` is the share of the last ten minutes
            // a place was busy: seconds and waving leaves drop out, a person working there does not.
            if self.mask[i] && self.since[i] + window > self.n && self.habit[i] < 0.25 { stir += 1 }
            self.habit[i] += (c as u8 as f32 - self.habit[i]) * learn;
            if c { n += 1 }
            // what moves outside the watched area is nobody's business
            if c && self.mask[i] { mine += 1; if !self.dull[i] { awake += 1; if self.rate[i] < 0.3 { fresh += 1 } } }
            self.rate[i] += (c as u8 as f32 - self.rate[i]) * alpha * 0.2;
            self.bg[i] += (m[i] - self.bg[i]) * alpha;
        }
        self.stir = stir >= 12; self.burst = fresh;
        // changed against the background and still changing: leaves out the trail behind a moving object
        let live: Vec<bool> = (0..m.len()).map(|i| self.changed[i] && self.mask[i] && self.habit[i] < 0.25 && (m[i] - self.last[i]).abs() > 3.).collect();
        self.last = m.clone();
        let near = if n * 10 <= m.len() * 7 { groups(&live) } else { vec![] };
        let hints = if near.is_empty() { vec![] } else { groups(&live.iter().zip(&self.dull).map(|(l, d)| *l && !d).collect::<Vec<_>>()) };
        if !hints.is_empty() { self.hints = hints; self.hinted = self.n } else if self.hinted + window < self.n { self.hints.clear() }
        if self.stir { self.spots = near }
        if n * 10 > m.len() * 7 { self.bg = m; self.changed.fill(false); return Level::None } // day/night switch
        if fresh >= 2 { Level::New } else if awake > 0 { Level::Usual } else if mine > 0 { Level::Dull } else { Level::None }
    }
    /// Average brightness of every place.
    fn cells(f: &[u8]) -> Vec<f32> {
        let mut m = vec![0f32; MW * MH];
        for (i, v) in m.iter_mut().enumerate() {
            let (cx, cy, mut s) = (i % MW * C, i / MW * C, 0u32);
            for y in (cy..cy + C).step_by(2) {
                for x in (cx..cx + C).step_by(2) { let p = (y * W + x) * 3; s += f[p] as u32 + 2 * f[p + 1] as u32 + f[p + 2] as u32; }
            }
            *v = s as f32 / 100.;
        }
        m
    }
    /// What differs from the background in this very picture, without learning from it.
    pub fn glance(&self, f: &[u8]) -> Motion {
        let mut s = self.snapshot();
        if self.bg.is_empty() { return s }
        let m = Self::cells(f); let shift = m.iter().zip(&self.bg).map(|(a, b)| a - b).sum::<f32>() / m.len() as f32;
        for i in 0..m.len() { s.changed[i] = (m[i] - self.bg[i] - shift).abs() > 9. }
        s.burst = (0..m.len()).filter(|&i| s.changed[i] && self.mask[i] && !self.dull[i] && self.rate[i] < 0.3).count();
        s
    }
    /// Only what tells about this moment.
    pub fn snapshot(&self) -> Motion { Motion { changed: self.changed.clone(), hints: self.hints.clone(), burst: self.burst, ..Motion::default() } }
    /// Share of a box covered by changed cells.
    pub fn within(&self, r: &Rect) -> f32 {
        let c = |v: f32, m: usize| ((v / C as f32).max(0.) as usize).min(m - 1);
        let (mut n, mut k) = (0, 0);
        for y in c(r.y1, MH)..=c(r.y2, MH) { for x in c(r.x1, MW)..=c(r.x2, MW) { n += 1; k += self.changed[y * MW + x] as usize; } }
        k as f32 / n as f32
    }
}

/// Remembers where things move all the time without being anything: leaves, flags, reflections.
/// Three closer looks in vain make a place dull; every minute it gets another one.
pub struct Dull { vain: Vec<u8>, at: Vec<f64> }
impl Default for Dull { fn default() -> Self { Dull { vain: vec![0; MW * MH], at: vec![0.; MW * MH] } } }
impl Dull {
    const ENOUGH: u8 = 3;
    /// `parts` were looked at closely, `found` is everything known or suspected there.
    pub fn learn(&mut self, motion: &Motion, parts: &[Rect], found: &[Rect], now: f64) {
        let inside = |r: &Rect, i: usize, more: f32| { let (x, y) = ((i % MW * C + C / 2) as f32, (i / MW * C + C / 2) as f32); x > r.x1 - more && x < r.x2 + more && y > r.y1 - more && y < r.y2 + more };
        for i in 0..self.vain.len() {
            if self.vain[i] > 0 && found.iter().any(|r| inside(r, i, 30.)) { self.vain[i] = 0 }
            // looks in quick succession count once
            else if motion.changed[i] && now - self.at[i] >= 0.65 && parts.iter().any(|p| inside(p, i, 0.)) { self.vain[i] = (self.vain[i] + 1).min(Self::ENOUGH); self.at[i] = now }
            else if self.vain[i] > 0 && now - self.at[i] > 60. { self.vain[i] -= 1; self.at[i] = now }
        }
    }
    /// Dull places including their neighbours: leaves never move exactly the same way twice.
    pub fn mask(&self) -> Vec<bool> {
        (0..self.vain.len()).map(|i| { let (x, y) = (i % MW, i / MW);
            (y.saturating_sub(1)..=(y + 1).min(MH - 1)).any(|v| (x.saturating_sub(1)..=(x + 1).min(MW - 1)).any(|u| self.vain[v * MW + u] >= Self::ENOUGH)) }).collect()
    }
}
/// One box per person or animal: the model sometimes gives the whole and a half of the same one.
pub fn single(v: &mut Vec<Det>) {
    v.sort_by(|a, b| b.score.total_cmp(&a.score));
    let mut keep: Vec<Det> = vec![];
    for d in v.drain(..) {
        let same = |o: &Det| { let u = o.r.iou(&d.r); if d.vehicle() { o.vehicle() && u > 0.7 } else { o.living() && u > 0.7 || o.kind == d.kind && (u > 0.5 || u > 0.35 && o.r.inter(&d.r) > 0.9 * o.r.area().min(d.r.area())) } };
        if !keep.iter().any(same) { keep.push(d) }
    }
    *v = keep;
}

/// Boxes around places that lie close together: of a plain object only the edges change; the largest six.
fn groups(live: &[bool]) -> Vec<Rect> {
    let (mut done, mut out) = (vec![false; live.len()], vec![]);
    for i in 0..live.len() {
        if !live[i] || done[i] { continue }
        done[i] = true;
        let (mut todo, mut n, mut b) = (vec![i], 0, [MW, MH, 0, 0]);
        while let Some(j) = todo.pop() {
            let (x, y) = (j % MW, j / MW);
            n += 1;
            b = [b[0].min(x), b[1].min(y), b[2].max(x), b[3].max(y)];
            for v in y.saturating_sub(5)..=(y + 5).min(MH - 1) { for u in x.saturating_sub(5)..=(x + 5).min(MW - 1) {
                let k = v * MW + u;
                if live[k] && !done[k] { done[k] = true; todo.push(k) }
            } }
        }
        if n >= 3 { out.push((n, Rect { x1: (b[0] * C) as f32, y1: (b[1] * C) as f32, x2: ((b[2] + 1) * C) as f32, y2: ((b[3] + 1) * C) as f32 })) }
    }
    out.sort_by_key(|(n, _)| std::cmp::Reverse(*n));
    out.into_iter().take(6).map(|(_, r)| r).collect()
}

// ---------- RF-DETR
pub const MEAN: [f32; 3] = [0.485, 0.456, 0.406];
pub const STD: [f32; 3] = [0.229, 0.224, 0.225];
/// Takes the picture from (x, y) on, one step `sx`, `sy` for every new place, and hands over for each new line of `w` places (BGR)
/// the stretched lines above and below, and how near it is to the lower one. Neighbours share them, so each is stretched once.
fn stretch(f: &[u8], (x, y): (f32, f32), (sx, sy): (f32, f32), w: usize, h: usize, mut line: impl FnMut(usize, &[f32], &[f32], f32)) {
    let at = |i: usize, a: f32, s: f32, m: usize| { let v = (a + (i as f32 + 0.5) * s - 0.5).max(0.); let p = (v as usize).min(m - 1); (p, (p + 1).min(m - 1), v - p as f32) };
    let xs: Vec<_> = (0..w).map(|i| at(i, x, sx, W)).collect();
    let wide = |y: usize, o: &mut Vec<f32>| {
        let l = &f[y * W * 3..(y + 1) * W * 3]; o.clear();
        o.extend(xs.iter().flat_map(|&(a, b, d)| { let (p, q) = (&l[a * 3..a * 3 + 3], &l[b * 3..b * 3 + 3]); [0, 1, 2].map(|c| p[c] as f32 * (1. - d) + q[c] as f32 * d) }))
    };
    let (mut up, mut low) = ((usize::MAX, vec![]), (usize::MAX, vec![]));
    for i in 0..h {
        let (y0, y1, d) = at(i, y, sy, H);
        if up.0 != y0 { if low.0 == y0 { std::mem::swap(&mut up, &mut low) } else { up.0 = y0; wide(y0, &mut up.1) } }
        if low.0 != y1 { low.0 = y1; wide(y1, &mut low.1) }
        line(i, &up.1, &low.1, d);
    }
}
/// Stretch to n x n: RGB, normalised the way the model was trained.
pub fn prepare_detr(f: &[u8], n: usize) -> Vec<f32> {
    let mut o = vec![0f32; 3 * n * n];
    let (r, gb) = o.split_at_mut(n * n); let (g, b) = gb.split_at_mut(n * n);
    let norm = |v: f32, c: usize| (v / 255. - MEAN[c]) / STD[c];
    stretch(f, (0., 0.), (W as f32 / n as f32, H as f32 / n as f32), n, n, |y, up, low, d| {
        let l = y * n..(y + 1) * n; let at = |p: &[f32], q: &[f32], c: usize| norm(p[2 - c] * (1. - d) + q[2 - c] * d, c);
        for ((((r, g), b), p), q) in r[l.clone()].iter_mut().zip(&mut g[l.clone()]).zip(&mut b[l]).zip(up.chunks_exact(3)).zip(low.chunks_exact(3)) { (*r, *g, *b) = (at(p, q, 0), at(p, q, 1), at(p, q, 2)) }
    });
    o
}
/// What the model gives, as 0..1.
pub fn share(v: f32) -> f32 { 1. / (1. + (-v).exp()) }
/// Boxes are centre and size in 0..1; the 91 scores follow the original COCO numbering.
pub fn decode_detr(boxes: &[f32], logits: &[f32], min: f32) -> Vec<Det> {
    let v = boxes.chunks_exact(4).zip(logits.chunks_exact(91)).filter_map(|(b, l)| {
        let (c, s) = l.iter().enumerate().fold((0, f32::MIN), |a, (j, &s)| if s > a.1 { (j, s) } else { a });
        let (kind, score) = (kind_of_91(c)?, share(s));
        let (human, beast) = if kind == 0 || kind == 3 { (share(l[1]), share(l[16..=25].iter().copied().fold(f32::MIN, f32::max))) } else { (0., 0.) };
        let (w, h) = (W as f32, H as f32);
        (score >= min).then(|| Det { kind, score, human, beast, ..Det::at(Rect { x1: ((b[0] - b[2] / 2.) * w).max(0.), y1: ((b[1] - b[3] / 2.) * h).max(0.), x2: ((b[0] + b[2] / 2.) * w).min(w), y2: ((b[1] + b[3] / 2.) * h).min(h) }) })
    }).collect();
    best(v, 0.75)
}
/// The part of the picture worth a closer look around `r`: same shape as the whole, 2 to 2.5 times enlarged
/// (less for large things).
pub fn closer(r: &Rect, least: f32) -> Rect {
    let k = (1.6 * ((r.x2 - r.x1) / W as f32).max((r.y2 - r.y1) / H as f32)).clamp(least, 0.7);
    let (w, h, (cx, cy)) = (k * W as f32, k * H as f32, r.center());
    let (x, y) = ((cx - w / 2.).clamp(0., W as f32 - w), (cy - h / 2.).clamp(0., H as f32 - h));
    Rect { x1: x, y1: y, x2: x + w, y2: y + h }
}
/// Enlarge a part to the full W x H.
pub fn enlarge(f: &[u8], r: &Rect) -> Vec<u8> {
    let mut o = Vec::with_capacity(W * H * 3);
    stretch(f, (r.x1, r.y1), ((r.x2 - r.x1) / W as f32, (r.y2 - r.y1) / H as f32), W, H, |_, up, low, d| o.extend(up.iter().zip(low).map(|(a, b)| (a * (1. - d) + b * d) as u8)));
    o
}
/// Add what the closer look found, back in the coordinates of the whole picture.
pub fn merge(all: &mut Vec<Det>, mut near: Vec<Det>, part: &Rect) {
    near.sort_by(|a, b| b.score.total_cmp(&a.score));
    for mut d in near {
        // things cut by the edge of the part are left to the full picture
        let cut = d.r.x1 < 4. && part.x1 > 1. || d.r.y1 < 4. && part.y1 > 1. || d.r.x2 > W as f32 - 4. && part.x2 < W as f32 - 1. || d.r.y2 > H as f32 - 4. && part.y2 < H as f32 - 1.;
        d.r = back(&d.r, part);
        d.close = true;
        // a motorcycle in front of a car is not the car: two kinds are one object only when they fill the same place
        let same = |o: &&mut Det| if o.kind == d.kind { o.r.iou(&d.r) > 0.4 || o.r.inter(&d.r) > 0.7 * o.r.area().min(d.r.area()) } else { o.vehicle() && d.vehicle() && o.r.iou(&d.r) > 0.4 || o.living() && d.living() && o.r.iou(&d.r) > 0.5 };
        match all.iter_mut().find(same) {
            Some(o) => if !cut && o.living() {
                let (mut n, asked) = (if d.score > o.score { d } else { *o }, o.asked);
                if !asked { let mut x = *o; x.join(&d); (n.human, n.beast, n.kind) = (x.human, x.beast, x.kind) } else { (n.human, n.beast, n.kind) = (o.human, o.beast, o.kind) }
                (n.close, n.asked) = (true, asked); *o = n;
            } else if !cut {
                let (kind, asked) = (if o.close { o.kind } else { d.kind }, o.asked);
                if d.score > o.score { *o = d }
                (o.kind, o.close, o.asked) = (kind, true, asked);
            },
            None => if !cut || d.score > 0.8 { all.push(d) }
        }
    }
}
/// Drop weaker boxes of the same kind that cover the same object.
fn best(mut v: Vec<Det>, same: f32) -> Vec<Det> {
    v.sort_by(|a, b| b.score.total_cmp(&a.score));
    let mut keep: Vec<Det> = vec![];
    for d in v { if keep.iter().all(|o| o.kind != d.kind || o.r.iou(&d.r) < same) { keep.push(d) } }
    keep
}

// ---------- YOLOX
/// Resize to the model input: BGR, 0..255, grey bars below the picture.
pub fn prepare(f: &[u8], n: usize) -> Vec<f32> {
    let (mut o, s) = (vec![114f32; 3 * n * n], W as f32 / n as f32);
    stretch(f, (0., 0.), (s, s), n, (H as f32 / s) as usize, |y, up, low, d| for (i, (a, b)) in up.iter().zip(low).enumerate() { o[(i % 3 * n + y) * n + i / 3] = a * (1. - d) + b * d });
    o
}
pub fn decode(out: &[f32], n: usize, min: f32) -> Vec<Det> {
    let k = W as f32 / n as f32;
    let (mut v, mut i) = (vec![], 0);
    for st in [8usize, 16, 32] {
        let g = n / st;
        for y in 0..g { for x in 0..g {
            let p = &out[i * 85..i * 85 + 85]; i += 1;
            if p[4] < min { continue }
            let (c, s) = p[5..].iter().enumerate().fold((0, 0.), |a, (j, &s)| if s > a.1 { (j, s) } else { a });
            let (score, st) = (s * p[4], st as f32);
            let Some(kind) = kind_of(c).filter(|_| score >= min) else { continue };
            let (cx, cy, w, h) = ((p[0] + x as f32) * st, (p[1] + y as f32) * st, p[2].exp() * st, p[3].exp() * st);
            v.push(Det { kind, score, ..Det::at(Rect { x1: ((cx - w / 2.) * k).max(0.), y1: ((cy - h / 2.) * k).max(0.), x2: ((cx + w / 2.) * k).min(W as f32), y2: ((cy + h / 2.) * k).min(H as f32) }) });
        } }
    }
    best(v, 0.5)
}

/// Is the point (0..1) inside the polygon? No polygon means everywhere.
pub fn inside(z: &[[f32; 2]], x: f32, y: f32) -> bool {
    if z.len() < 3 { return true }
    let mut c = false;
    for i in 0..z.len() {
        let (a, b) = (z[i], z[(i + 1) % z.len()]);
        if (a[1] > y) != (b[1] > y) && x < (b[0] - a[0]) * (y - a[1]) / (b[1] - a[1]) + a[0] { c = !c }
    }
    c
}

// ---------- how tall people are
/// How many pixels tall somebody standing is, by where the feet are: learned for every camera from the people it has seen.
/// A cat is far smaller than a person at the same place, whatever the model takes it for.
#[derive(Default)]
pub struct Scale { seen: std::collections::VecDeque<(f32, f32, f32)>, line: Option<[f32; 4]>,
    /// Where somebody was seen from head to foot: nothing stands in the way there.
    free: Vec<(f32, f32)> }
impl Scale {
    /// Somebody certain; only who stands and is seen whole tells something. Call `fit` afterwards.
    pub fn add(&mut self, r: &Rect, score: f32) {
        let (w, h) = (r.x2 - r.x1, r.y2 - r.y1);
        if score < 0.8 || r.cut() || h < 1.3 * w { return }
        if self.seen.len() >= 400 { self.seen.pop_front(); }
        self.seen.push_back((r.y2, h, r.center().0));
    }
    /// On flat ground the height grows evenly with the place of the feet. Where that does not fit (a camera turned on its
    /// side, or one that sees only people who sit), nothing is claimed.
    pub fn fit(&mut self) {
        self.line = None; self.free.clear();
        let all: Vec<(f32, f32, f32)> = self.seen.iter().copied().collect();
        if all.len() < 15 { return }
        let mid = |mut v: Vec<f32>| { v.sort_by(f32::total_cmp); v[v.len() / 2] };
        let (mut keep, mut l, mut off) = (all.clone(), (0f32, 0f32), vec![]);
        for _ in 0..4 {
            let (lo, hi) = keep.iter().fold((f32::MAX, 0f32), |a, p| (a.0.min(p.0), a.1.max(p.0)));
            let n = keep.len() as f32; let (my, mh) = (keep.iter().map(|p| p.0).sum::<f32>() / n, keep.iter().map(|p| p.1).sum::<f32>() / n);
            let (a, b) = keep.iter().fold((0f32, 0f32), |s, p| (s.0 + (p.0 - my) * (p.1 - mh), s.1 + (p.0 - my).powi(2)));
            l = if hi - lo < 60. { (0., mid(keep.iter().map(|p| p.1).collect())) } else { (a / b, mh - a / b * my) };
            off = all.iter().map(|p| (p.1 / (l.0 * p.0 + l.1).max(20.) - 1.).abs()).collect();
            let far = (2.5 * mid(off.clone())).max(0.12);
            keep = all.iter().zip(&off).filter(|(_, o)| **o < far).map(|(p, _)| *p).collect();
        }
        if mid(off.clone()) > 0.12 || (off.iter().filter(|o| **o < 0.25).count() as f32) < 0.8 * all.len() as f32 { return }
        let (lo, hi) = keep.iter().fold((f32::MAX, 0f32), |a, p| (a.0.min(p.0), a.1.max(p.0)));
        self.line = Some([l.0, l.1, lo - 40., hi + 60.]);
        self.free = all.iter().zip(&off).filter(|(_, o)| **o < 0.25).map(|(p, _)| (p.2, p.0)).collect();
    }
    /// Behind a fence or a clothes line people look small too, for only a part of them is seen.
    fn clear(&self, r: &Rect) -> bool {
        let Some([a, b, ..]) = self.line else { return false };
        let (x, y, h) = (r.center().0, r.y2, (a * r.y2 + b).max(20.));
        self.free.iter().any(|p| (p.0 - x).hypot(1.5 * (p.1 - y)) < 0.5 * h)
    }
    /// The size of this compared with somebody standing there, and whether it is cut by an edge.
    fn tall(&self, r: &Rect) -> Option<(f32, bool)> {
        let [a, b, lo, hi] = self.line?;
        if r.y2 < lo || r.y2 > hi { return None }
        let (w, h, cut) = (r.x2 - r.x1, r.y2 - r.y1, r.cut());
        Some((if cut { w.max(h) } else { h } / (a * r.y2 + b).max(20.), cut))
    }
}

// ---------- tracker
#[derive(Default)]
pub struct Track { /// Size compared with a person at this place, weighed like the rest; when it was first seen.
    tall: f32, tallw: f32, start: f64, small: bool, tiny: bool,
    /// Looks in a row that said person, and that said animal since.
    folk: u32, turned: u32,
    /// Was at the edge of the picture, perhaps only partly in it.
    edge: bool,
    /// How much of an animal was seen in all its looks together, and how many they were.
    wild: (f32, f32),
    /// The farthest it ever was from where it was first seen, in own sizes; and whether the user said that there is nothing here.
    far: f32, denied: bool,
    pub d: Det, first: (f32, f32), since: f64, pub still: bool, moving: u32, stirs: u32, missed: u32, pub seen: f64,
    /// Looks can follow each other so quickly that they tell the same thing: when movement and absence were last counted.
    told: f64, gone: f64,
    /// Share of the box that moved when it was first seen, and whether it was ever taken for moving.
    rush: f32, known: bool, best: f32,
    /// Moving at the last look; `id` stays the same while the object is followed.
    pub active: bool, pub id: u32,
    /// Pixels per second.
    speed: (f32, f32),
    /// Pictures it was found in.
    hits: u32,
    /// Bike or car: what closer looks said, what the whole picture says, and how often the two differ.
    votes: [f32; 2], vague: [f32; 2], differ: u32,
    /// Person or animal: what was seen of both, and in how many pictures (older ones count less).
    man: f32, beast: f32, weight: f32,
    /// Closer looks for the kind: how many, the last one, and the size of the object then.
    tries: u32, asked: f64, size: f32,
    /// Resting people and animals: pictures in a row with only a vague sighting, the last closer look, and how many found nobody.
    weak: u32, checked: f64, pub strikes: u32, there: bool,
    /// Closer looks at somebody who stirs without going anywhere: the last one, how many in a row found a person,
    /// and until when that counts. `held`: in a place that fooled the detector before, and not proven yet.
    tested: f64, proofs: u32, fails: u32, clear: u32, proven: f64, born: (f32, f32), pub held: bool }
impl Track {
    /// Clothes on a line resemble a person now and then, and the wind moves them. Whoever walks is not asked.
    pub fn unproven(&self, now: f64) -> bool { self.missed == 0 && self.open(now) && now - self.tested > if self.held { 0.7 } else { 1.5 } }
    /// Whatever the closer look was for: does it tell something about this one?
    pub fn open(&self, now: f64) -> bool {
        let (c, h) = (self.d.r.center(), self.d.r.y2 - self.d.r.y1);
        self.d.kind == 0 && self.present() && now >= self.proven && now - self.tested > 0.5 && (self.held || self.fails > 0 || self.stirs + self.moving > 0) && ((c.0 - self.born.0).hypot(c.1 - self.born.1) < 1.2 * h || now - self.since > 2.)
    }
    /// A chair keeps the box of whoever sat on it as long as it resembles a person a little: look closer now and then,
    /// soon after something moved there, seldom once somebody was seen.
    fn due(&self, now: f64) -> bool { now - self.checked > if self.strikes > 0 { 2. } else if self.there { 60. } else { 5. } }
    pub fn doubted(&self, now: f64) -> bool { !self.d.vehicle() && self.still && self.missed == 0 && self.weak >= 3 && self.due(now) }
    /// The outcome of that look. Nobody there twice in a row: the box goes.
    pub fn check(&mut self, there: bool, now: f64) { self.checked = now; self.there = there; if there { (self.weak, self.strikes) = (0, 0) } else { self.strikes += 1 } }
    fn again(&self, now: f64) -> bool { now - self.asked > 2. * (1u32 << self.tries.min(5)) as f64 }
    /// Not decided, and a few more pictures would help. Every question is asked ever more rarely, so this ends.
    pub fn unsure(&self, now: f64) -> bool {
        self.present() && if self.d.vehicle() { self.differ > 0 && self.again(now) || self.asks(now) } else { self.still && self.missed == 0 && self.weak > 0 && self.due(now) }
    }
    /// The kind belongs to the object and is weighed from everything seen of it; nothing is final.
    /// From afar a small car passes for a motorcycle, so closer looks go first.
    fn judge(&mut self, now: f64, strict: bool, scale: &Scale, taught: &Taught) {
        self.hits += 1;
        if self.d.living() {
            let (h, b) = self.d.evidence();
            self.wild = (self.wild.0 + b, self.wild.1 + 1.);
            (self.man, self.beast, self.weight) = (self.man * 0.9 + h, self.beast * 0.9 + b, self.weight * 0.9 + 1.);
            // Real people reach a quarter only now and then, in single pictures; to miss a person is worse than a cat too many.
            if self.hits > 1 || self.d.asked { self.d.kind = if self.beast >= 0.08 * self.weight && self.beast > if strict { taught.ratio.max(0.5) } else { taught.ratio } * self.man { 3 } else { 0 } }
            self.measure(now, strict, scale, taught);
            // who was a person for a while does not become an animal for a moment, half hidden or at the edge of the picture
            if self.d.kind == 0 { if !self.small { self.folk += 1 } self.turned = 0 }
            else if self.folk >= 3 { self.turned += 1; if self.turned < 6 { self.d.kind = 0 } else { self.folk = 0 } }
            if self.d.asked { self.tries += 1; self.asked = now }
        }
        if !self.d.vehicle() { if self.d.score >= 0.75 { (self.weak, self.strikes) = (0, 0) } else { self.weak += 1 } return }
        let (seen, close) = (self.d.kind, self.d.close);
        let v = if close { &mut self.votes } else { &mut self.vague };
        for x in v.iter_mut() { *x *= if close { 0.6 } else { 0.9 } }
        v[seen - 1] += self.d.score;
        let v = if self.votes[0] + self.votes[1] > 0. { self.votes } else { self.vague };
        self.d.kind = if v[0] > v[1] { 1 } else { 2 };
        if !close { self.differ = if seen == self.d.kind { self.differ.saturating_sub(1) } else { self.differ + 1 } }
        if self.d.asked { self.tries += 1; self.asked = now; self.size = self.d.r.area(); self.differ = 0 }
    }
    /// How far it is from where it was first seen, in own sizes.
    fn way(&self) -> f32 { let (r, c) = (&self.d.r, self.d.r.center()); (c.0 - self.born.0).hypot(c.1 - self.born.1) / (r.x2 - r.x1).max(r.y2 - r.y1).max(8.) }
    /// The user knows better, but only about what appeared in this very place: whoever comes walking is somebody else.
    fn recall(&mut self, taught: &Taught) {
        self.far = self.far.max(self.way());
        let really = if self.far < 0.6 { taught.really(&self.d.r, self.d.kind) } else { None };
        self.denied = false;
        match really { Some(k) if k < 4 && (k % 3 == 0) == self.d.living() => self.d.kind = k, Some(_) => self.denied = true, None => {} }
    }
    /// The size has the last word about person or animal where it is known.
    fn measure(&mut self, now: f64, strict: bool, scale: &Scale, taught: &Taught) {
        self.small = false;
        let Some((size, cut)) = scale.tall(&self.d.r) else {
            // a new camera: how tall people are here is not known yet. Who is only partly in the picture resembles an animal
            // easily; when there is more of a person in it, it is one
            self.edge |= self.d.r.cut();
            if self.d.kind == 3 && self.edge && self.man > self.beast { self.d.kind = 0 }
            else if self.d.kind == 3 && self.edge && (self.hits < 2 || self.man > 0.3 * self.beast) { self.small = now - self.start < 1.2 } // not clear yet: say nothing for a moment
            return
        };
        if !cut { (self.tall, self.tallw) = (self.tall * 0.9 + size, self.tallw * 0.9 + 1.) }
        let size = if cut { size } else { self.tall / self.tallw };
        let (w, h, way) = (self.d.r.x2 - self.d.r.x1, self.d.r.y2 - self.d.r.y1, self.way());
        let (man, beast) = (self.man / self.weight, self.beast / self.weight);
        if self.d.kind == 3 {
            // clothes on a line are tall too: something of a person has to be there, or it walks, or it is surely alive and upright
            let sure = if cut { size >= 0.5 && man >= 0.1 } else { size >= 0.55 && w < 1.3 * h && (man >= 0.3 || man >= 0.1 && way >= 0.6 || size >= 0.7 && w < 1.1 * h && beast >= 0.6) };
            if sure { self.d.kind = 0 }
        } else if self.tiny && size < 0.5 { self.d.kind = 3 } else if !strict && !cut && size < 0.42 && scale.clear(&self.d.r) {
            // children on the floor and people behind a table seem small too, but they do not walk around like that
            // nor does a child in a toy car, which goes around but has nothing of an animal
            if way >= 0.8 && self.wild.0 >= taught.wild * self.wild.1 { (self.d.kind, self.tiny) = (3, true) } else { self.small = now - self.start < 2. }
        }
    }
    /// See `Det::marks`.
    fn marks(&self, scale: &Scale) -> [f32; 4] {
        let n = self.weight.max(1.);
        [self.man / n, self.beast / n, if self.tallw > 0. { self.tall / self.tallw } else { scale.tall(&self.d.r).map_or(0., |s| s.0) }, self.way()]
    }
    /// Seen as a person, but something of an animal is in it: a few more pictures before anybody is told.
    fn odd(&self) -> bool { self.d.kind == 0 && self.hits < 4 && self.beast >= 0.04 * self.weight && self.beast > 0.1 * self.man }
    /// Is a closer look at the kind worth it? Once for what seems a motorcycle (from afar, cars do), again when it
    /// came much nearer, and whenever the pictures disagree.
    fn asks(&self, now: f64) -> bool {
        self.d.kind == 1 && self.tries == 0 && !self.d.close || self.tries > 0 && self.d.r.area() > self.size * 2.5 || self.differ >= 2 && self.again(now)
    }
    /// Where a moving object will be at time `t`; finding it takes a moment, and the live picture has moved on.
    pub fn at(&self, t: f64) -> Rect {
        let (r, s) = (self.d.r, if self.active { (t - self.seen).clamp(0., 1.2) as f32 } else { 0. });
        let (dx, dy) = (self.speed.0 * s, self.speed.1 * s);
        let (x, y) = (|v: f32| v.clamp(0., W as f32), |v: f32| v.clamp(0., H as f32));
        Rect { x1: x(r.x1 + dx), y1: y(r.y1 + dy), x2: x(r.x2 + dx), y2: y(r.y2 + dy) }
    }
    /// Pixels per second, 0 for what rests.
    pub fn pull(&self) -> (f32, f32) { if self.active { self.speed } else { (0., 0.) } }
    /// Certain, followed for a while, and slow enough to be found again after `gap` seconds.
    pub fn calm(&self, gap: f32) -> bool {
        self.active && self.moving >= 3 && self.missed == 0 && self.d.score >= 0.75
            && self.speed.0.hypot(self.speed.1) * gap < 0.5 * self.d.r.area().sqrt()
    }
    /// In motion when first seen, and not yet decided.
    pub fn fleeting(&self) -> bool { self.missed == 0 && !self.known && !self.still && self.rush >= 0.2 }
    /// Not to be shown: in a place that fooled the detector, or not yet clear what it is.
    pub fn hidden(&self) -> bool { self.held || self.small || self.denied }
    /// Still there as far as we know (a parked car may be missed for a moment).
    pub fn present(&self) -> bool { self.missed == 0 || self.still && self.missed < if self.d.vehicle() { 4 } else { self.hits.min(if self.d.kind == 0 { 7 } else { 4 }) } }
}
/// Seconds between two looks that count separately.
const STEP: f64 = 0.23;
#[derive(Default)]
pub struct Tracker { pub tracks: Vec<Track>, runs: u32, last: u32,
    /// Seen clearly at the look before this one, in motion, and gone now: too quick to be followed.
    pub passed: Vec<Det>,
    /// Animals are not wanted here: what might be a person stays one, unless it is quite clear.
    pub strict: bool, pub scale: Scale, pub taught: Taught,
    /// Places where a closer look found nobody although a person was reported: box, how often, when.
    ghosts: Vec<(Rect, u32, f64)> }
/// So many times in vain (at least five seconds apart), and a person has to be proven there.
const FOOLED: u32 = 3;
/// A shadow over a parked car changes its box a little: that is still the parked car.
fn same_place(a: &Det, b: &Det) -> bool { (a.kind == b.kind || a.vehicle() && b.vehicle() || a.living() && b.living() && a.r.iou(&b.r) > 0.5) && a.r.inter(&b.r) > 0.3 * a.r.area().min(b.r.area()) }
impl Tracker {
    /// Something of this kind is known to rest here.
    pub fn resting(&self, d: &Det) -> bool { self.tracks.iter().any(|t| t.still && same_place(&t.d, d)) }
    fn fooled(ghosts: &[(Rect, u32, f64)], r: &Rect) -> bool { ghosts.iter().any(|g| g.1 >= FOOLED && g.0.iou(r) > 0.3) }
    /// The outcome of a closer look at somebody unproven.
    pub fn proved(&mut self, id: u32, there: bool, now: f64) {
        self.ghosts.retain(|g| now - g.2 < 6. * 3600.);
        let Some(t) = self.tracks.iter_mut().find(|t| t.id == id) else { return };
        t.tested = now;
        let place = self.ghosts.iter_mut().filter(|g| g.0.iou(&t.d.r) > 0.4).max_by(|a, b| a.0.iou(&t.d.r).total_cmp(&b.0.iou(&t.d.r)));
        if there {
            t.proofs += 1; t.fails = 0;
            if !t.held || t.proofs >= 2 { t.proven = now + 15.; t.held = false; if let Some(g) = place { g.1 = g.1.saturating_sub(1) } }
        } else {
            t.proofs = 0; t.fails += 1;
            match place {
                Some(g) => if now - g.2 >= 5. { g.1 = (g.1 + 1).min(6); g.2 = now },
                None => { if self.ghosts.len() >= 40 { self.ghosts.remove(0); } self.ghosts.push((t.d.r, 1, now)) }
            }
        }
    }
    pub fn checked(&mut self, id: u32, there: bool, now: f64) {
        if let Some(t) = self.tracks.iter_mut().find(|t| t.id == id) { t.check(there, now) }
        self.tracks.retain(|t| t.strikes < 2);
    }
    /// Should the kind of this vehicle be looked at more closely?
    pub fn unsettled(&self, d: &Det, now: f64) -> bool {
        let known = |like: fn(&Det) -> bool| self.tracks.iter().filter(|t| like(&t.d)).map(|t| (t.d.r.iou(&d.r), t)).filter(|x| x.0 > 0.3).max_by(|a, b| a.0.total_cmp(&b.0)).map(|x| x.1);
        if d.odd() { return known(Det::living).is_none_or(|t| t.tries == 0 || t.tries < 4 && t.again(now)) }
        d.vehicle() && known(Det::vehicle).map_or(d.kind == 1, |t| t.asks(now))
    }
    /// Returns the objects that are really moving now. Parked cars, statues and
    /// everything already present at start stay silent until they leave their place.
    pub fn update(&mut self, dets: &[Det], motion: impl Fn(&Rect) -> f32, now: f64, slow: bool, sure: f32) -> Vec<Det> {
        self.runs += 1;
        let learning = self.runs <= 3;
        let mut pairs = vec![];
        for (i, t) in self.tracks.iter().enumerate() { for (j, d) in dets.iter().enumerate() {
            // the same one may be taken for a person now and for an animal then
            let k = d.r.area() / t.d.r.area().max(1.);
            if !t.d.alike(d) && !(t.d.living() && d.living() && (0.5..2.).contains(&k)) { continue }
            let (a, b) = (t.d.r.center(), d.r.center());
            let dist = ((a.0 - b.0).powi(2) + (a.1 - b.1).powi(2)).sqrt() / (t.d.r.area().sqrt() + d.r.area().sqrt()).max(1.) * 2.;
            let s = t.d.r.iou(&d.r).max(if t.still { 0. } else { 0.5 - dist * 0.4 }); // moving objects may jump between frames
            let s = if t.d.kind == d.kind { s } else { s * 0.6 }; // what a car hid is something new, not the car
            if s > 0.1 { pairs.push((s, i, j)) }
        } }
        pairs.sort_by(|a, b| b.0.total_cmp(&a.0));
        let (mut ut, mut ud) = (vec![false; self.tracks.len()], vec![false; dets.len()]);
        let mut out = vec![];
        let mut chosen = vec![];
        for (_, i, j) in pairs { if !ut[i] && !ud[j] { ut[i] = true; ud[j] = true; chosen.push((i, j, false)) } }
        // Whoever is quick has left the old box completely by the next look. What remains is joined when both
        // sightings are certain, of the same size, and in motion; the place expected from the speed goes first.
        let mut leaps = vec![];
        for (i, t) in self.tracks.iter().enumerate() { for (j, d) in dets.iter().enumerate() {
            let dt = (now - t.seen) as f32;
            if learning || ut[i] || ud[j] || t.still || !(t.rush >= 0.2 || t.active) || dt > 1.5 || d.score < sure || t.d.kind != d.kind && !(t.d.vehicle() && d.vehicle() || t.d.living() && d.living()) { continue }
            let (a, b, size) = (t.d.r.center(), d.r.center(), (t.d.r.area() * d.r.area()).sqrt().sqrt().max(8.));
            let k = d.r.area() / t.d.r.area().max(1.);
            let known = t.speed != (0., 0.);
            let miss = (b.0 - a.0 - t.speed.0 * dt).hypot(b.1 - a.1 - t.speed.1 * dt) / size;
            if !(0.45..2.2).contains(&k) || miss > if known { 2.5 } else { (10. * dt).min(6.) } || motion(&d.r) < 0.2 { continue }
            leaps.push((miss, i, j));
        } }
        leaps.sort_by(|a, b| a.0.total_cmp(&b.0));
        for (_, i, j) in leaps { if !ut[i] && !ud[j] { ut[i] = true; ud[j] = true; chosen.push((i, j, true)) } }
        for (i, j, leap) in chosen {
            let t = &mut self.tracks[i];
            let (a, b, dt) = (t.d.r.center(), dets[j].r.center(), (now - t.seen) as f32);
            if dt > 0.05 { let k = 1. - (-dt / 0.5).exp(); let mix = |v: f32, d: f32| if dt > 2. { 0. } else { v + (d / dt - v) * k }; if leap && t.speed == (0., 0.) { t.speed = ((b.0 - a.0) / dt, (b.1 - a.1) / dt) } else { t.speed = (mix(t.speed.0, b.0 - a.0), mix(t.speed.1, b.1 - a.1)) } }
            t.d = dets[j]; t.missed = 0; t.seen = now; t.best = t.best.max(t.d.score); t.judge(now, self.strict, &self.scale, &self.taught); t.recall(&self.taught);
            let m = motion(&t.d.r);
            if m >= 0.04 { t.there = false }
            let (c, size) = (t.d.r.center(), t.d.r.area().sqrt().max(8.));
            let far = ((c.0 - t.first.0).powi(2) + (c.1 - t.first.1).powi(2)).sqrt() > 0.4 * size;
            if far { t.still = false; t.since = now; t.first = c }
            // staying in one spot for a while counts as resting there, even with moving hands
            else if !t.still && t.d.kind == 0 && now - t.since > 4. { t.still = true }
            let count = now - t.told >= STEP || m < 0.04;
            if count { t.told = now }
            if m < 0.04 { t.moving = 0; if !t.still { t.still = true; t.first = c } } else if !t.still && count { t.moving += if leap { 2 } else { 1 } }
            // People matter even when they stay in one place: working, sitting, leaning.
            // Three pictures in a row with movement inside the box are enough.
            if count { t.stirs = if m < 0.04 { t.stirs.saturating_sub(1) } else { (t.stirs + 1).min(6) } }
            let alive = t.d.kind == 0 && m >= 0.04 && t.stirs >= 3;
            t.active = alive || t.moving >= if slow { 1 } else { 2 };
            let fooled = t.fails >= 3 || Self::fooled(&self.ghosts, &t.d.r); // the whole picture is not to be trusted there, however certain
            if t.d.kind == 0 && t.d.score >= 0.75 && !fooled { t.clear += 1; if t.clear >= 2 { t.proven = t.proven.max(now + 15.) } } else { t.clear = 0 }
            t.held = t.d.kind == 0 && now >= t.proven && fooled;
            if t.held || t.denied { t.active = false }
            if t.active && !t.odd() && !t.small { t.known = true; out.push(Det { marks: t.marks(&self.scale), ..t.d }) }
        }
        for (i, t) in self.tracks.iter_mut().enumerate() { if !ut[i] && (t.missed == 0 || now - t.gone >= STEP) { t.missed += 1; t.gone = now } }
        self.passed.clear();
        let rest: Vec<Det> = self.tracks.iter().filter(|t| t.still).map(|t| t.d).collect();
        let ghosts = &self.ghosts;
        for t in self.tracks.iter_mut().filter(|t| t.d.kind != 0 || now < t.proven || !Self::fooled(ghosts, &t.d.r)).filter(|t| !rest.iter().any(|r| same_place(r, &t.d))).filter(|t| t.missed == 1 && t.gone == now && !t.known && !t.still && t.rush >= 0.2 && t.best >= 0.6 && !t.denied) { t.known = true; if t.small { t.d.kind = 3 } self.passed.push(t.d) }
        self.tracks.retain(|t| t.missed == 0 || if t.still { t.missed < 15 } else { now - t.seen < if slow { 8. } else { 2.5 } });
        // somebody who shifted a little and was found anew leaves no second box behind
        self.tracks.retain(|t| t.missed == 0 || !dets.iter().any(|d| d.score >= sure && if t.d.vehicle() { d.vehicle() && d.r.iou(&t.d.r) > 0.7 } else { (d.kind == t.d.kind || d.living() && d.r.iou(&t.d.r) > 0.5) && d.r.inter(&t.d.r) > 0.5 * d.r.area().min(t.d.r.area()) }));
        for (j, d) in dets.iter().enumerate() {
            if ud[j] || d.score < sure { continue } // doubtful sightings only continue what is known already
            let still = learning || motion(&d.r) < 0.1;
            let held = d.kind == 0 && Self::fooled(&self.ghosts, &d.r);
            let sure = slow && !still && d.score > 0.6 && !held;
            self.last += 1;
            let mut t = Track { id: self.last, d: *d, best: d.score, born: d.r.center(), first: d.r.center(), start: now, since: now, seen: now, told: now, asked: now, checked: now, tested: now - 1.3,
                rush: if learning { 0. } else { motion(&d.r) }, known: sure, active: sure, held, still, moving: !still as u32, ..Track::default() };
            t.judge(now, self.strict, &self.scale, &self.taught); t.recall(&self.taught); let sure = sure && !t.denied; let d = &Det { kind: t.d.kind, ..*d }; self.tracks.push(t);
            // with only a few pictures per minute one confident sighting has to be enough
            if sure { let (h, b) = d.evidence(); out.push(Det { marks: [h, b, self.scale.tall(&d.r).map_or(0., |s| s.0), 0.], ..*d }) }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn d(x: f32, kind: usize) -> Det { Det { r: Rect { x1: x, y1: 100., x2: x + 60., y2: 250. }, kind, score: 0.8, ..Default::default() } }
    #[test]
    fn parked_is_silent_walker_is_not() {
        let mut t = Tracker::default();
        for i in 0..5 { assert!(t.update(&[d(500., 2)], |_| 0., i as f64, false, 0.5).is_empty()) }
        // someone walks in front of the parked car: motion inside both boxes
        let mut n = 0;
        for i in 0..20 {
            let o = t.update(&[d(500., 2), d(300. + 15. * i as f32, 0)], |_| 0.5, 5. + i as f64 * 0.25, false, 0.5);
            assert!(o.iter().all(|d| d.kind == 0)); n += o.len();
        }
        assert_eq!(n, 19);
        assert_eq!(t.tracks.len(), 2);
        // the car drives away
        let mut n = 0;
        for i in 0..6 { n += t.update(&[d(500. + 20. * i as f32, 2)], |_| 0.5, 10. + i as f64 * 0.25, false, 0.5).len() }
        assert!(n >= 3);
    }
    #[test]
    fn person_working_in_place_counts() {
        let mut t = Tracker::default();
        for i in 0..5 { assert!(t.update(&[d(500., 0)], |_| 0., i as f64, false, 0.5).is_empty()) } // a coat on a hook
        let n: usize = (0..10).map(|i| t.update(&[d(500., 0)], |_| 0.1, 5. + i as f64, false, 0.5).len()).sum();
        assert_eq!(n, 8);
    }
    #[test]
    fn box_runs_ahead_of_a_moving_object_only() {
        let mut t = Tracker::default();
        for i in 0..30 { t.update(&[d(100. + 25. * i as f32, 0), d(850., 2)], |_| 0.5, i as f64 * 0.25, false, 0.5); } // 100 px per second
        let (w, c) = (&t.tracks.iter().find(|t| t.d.kind == 0).unwrap(), &t.tracks.iter().find(|t| t.d.kind == 2).unwrap());
        assert!((w.at(w.seen + 0.5).x1 - w.d.r.x1 - 50.).abs() < 2.);
        assert_eq!(c.at(c.seen + 0.5), c.d.r);
    }
    #[test]
    fn new_camera_somebody_steps_in_at_the_edge() {
        let run = |man: f32, beast: f32, low: f32| {
            let mut t = Tracker::default(); for i in 0..5 { t.update(&[], |_| 0., i as f64, false, 0.5); }
            (0..8).flat_map(|i| { let y = low - 25. * i as f32; t.update(&[Det { r: Rect { x1: 80. + 40. * i as f32, y1: y - 130., x2: 150. + 40. * i as f32, y2: y }, kind: 3, score: 0.8, human: man, beast, ..Default::default() }], |_| 0.5, 5. + i as f64 * 0.4, false, 0.5) }).map(|d| d.kind).collect::<Vec<_>>()
        };
        let who = run(0.48, 0.32, H as f32 - 1.); assert!(who.len() > 3 && who.iter().all(|&k| k == 0), "{who:?}");
        assert_eq!(run(0.3, 0.5, H as f32 - 1.).len(), who.len()); // unclear: events come no later, only the box waits
        let mut t = Tracker::default(); for i in 0..5 { t.update(&[], |_| 0., i as f64, false, 0.5); }
        let half = Det { r: Rect { x1: 80., y1: H as f32 - 131., x2: 150., y2: H as f32 - 1. }, kind: 3, score: 0.8, human: 0.3, beast: 0.5, ..Default::default() };
        t.update(&[half], |_| 0.5, 5., false, 0.5); assert!(t.tracks[0].hidden());
        t.update(&[half], |_| 0.5, 6.3, false, 0.5); assert!(!t.tracks[0].hidden());
        assert!(run(0.1, 0.7, H as f32 - 1.).iter().all(|&k| k == 3)); // a cat there stays one
        assert!(run(0.48, 0.32, 400.).iter().all(|&k| k == 3)); // wholly in the picture: as before
    }
    #[test]
    fn single_glimpse_is_ignored() {
        let mut t = Tracker::default();
        for i in 0..4 { t.update(&[], |_| 0., i as f64, false, 0.5); }
        assert!(t.update(&[d(10., 0)], |_| 0.5, 5., false, 0.5).is_empty());
        assert!(t.update(&[], |_| 0.5, 9., false, 0.5).is_empty());
        assert!(t.tracks.is_empty());
        assert_eq!(t.update(&[d(10., 0)], |_| 0.5, 10., true, 0.5).len(), 1); // key-frame mode
    }
    #[test]
    fn one_box_per_person() {
        let p = |y2: f32, x: f32, score: f32| Det { r: Rect { x1: x, y1: 100., x2: x + 30., y2 }, kind: 0, score, ..Default::default() };
        let mut v = vec![p(136., 100., 0.6), p(171., 100., 0.8), p(171., 140., 0.7)];
        single(&mut v); assert_eq!(v.len(), 2); assert_eq!(v[0].r.y2, 171.);
        // a resting person shifts: the old box goes when the new one comes
        let mut t = Tracker::default();
        for i in 0..5 { t.update(&[d(500., 0)], |_| 0., i as f64, false, 0.5); }
        t.tracks[0].d.r = Rect { x1: 500., y1: 100., x2: 560., y2: 130. }; // only the head was seen last
        t.update(&[d(500., 0)], |_| 0., 5., false, 0.5);
        assert_eq!(t.tracks.iter().filter(|t| t.present()).count(), 1);
    }
    #[test]
    fn leaves_become_dull_but_a_walker_does_not() {
        let (mut m, mut dull) = (Motion::new(&[]), Dull::default());
        let pic = |i: usize, walker: Option<usize>| {
            let mut f = vec![90u8; W * H * 3];
            let mut fill = |x0: usize, y0: usize, w: usize, h: usize, v: u8| for y in y0..y0 + h { f[(y * W + x0) * 3..(y * W + x0 + w) * 3].fill(v) };
            for k in 0..6 { fill(600 + k * 30, 40 + (i * 7 + k * 13) % 5 * 10, 20, 20, 200) }
            if let Some(x) = walker { fill(x, 300, 25, 60, 30) }
            f
        };
        for i in 0..40 { let _ = m.update(&pic(i, None), 0.05); let (s, h) = (Motion::snapshot(&m), m.hints.iter().map(|r| closer(r, 0.42)).collect::<Vec<_>>()); dull.learn(&s, &h, &[], i as f64); m.dull = dull.mask() }
        let quiet = (40..60).filter(|&i| m.update(&pic(i, None), 0.05) == Level::New).count();
        assert!(quiet <= 1, "{quiet}");
        let news = (60..80).filter(|&i| m.update(&pic(i, Some(100 + (i - 60) * 15)), 0.05) == Level::New).count();
        assert!(news >= 18, "{news}");
        // somebody is found among the leaves: the place matters again
        dull.learn(&Motion::snapshot(&m), &[], &[Rect { x1: 590., y1: 30., x2: 800., y2: 120. }], 80.);
        assert!(!dull.mask().iter().any(|&d| d));
    }
    #[test]
    fn motion_map() {
        let mut m = Motion::new(&[]); let mut f = vec![90u8; W * H * 3];
        assert_eq!(m.update(&f, 0.05), Level::None);
        f.iter_mut().for_each(|v| *v += 30); assert_eq!(m.update(&f, 0.05), Level::None); // light change
        for y in 100..200 { for x in 300..350 { for c in 0..3 { f[(y * W + x) * 3 + c] = 250 } } }
        let left = [[0., 0.], [0.25, 0.], [0.25, 1.], [0., 1.]]; let mut z = Motion::new(&left); z.update(&vec![120u8; W * H * 3], 0.05);
        assert_eq!(z.update(&f, 0.05), Level::None); assert!(!z.stir); // outside the area
        assert_eq!(m.update(&f, 0.05), Level::New); assert!(m.stir);
        assert!(m.within(&Rect { x1: 300., y1: 100., x2: 349., y2: 199. }) > 0.9);
        assert_eq!(m.within(&Rect { x1: 600., y1: 100., x2: 700., y2: 200. }), 0.);
        // a clock that blinks forever becomes ordinary
        let mut m = Motion::new(&[]); let mut last = Level::New;
        for i in 0..400 { let mut f = vec![90u8; W * H * 3]; if i % 2 == 0 { f[..W * 3 * 20].fill(250); } last = m.update(&f, 0.05); }
        assert_eq!(last, Level::Usual);
    }
    #[test]
    fn clock_is_no_movement_but_a_walker_is() {
        let mut m = Motion::new(&[]); let mut stirs = 0;
        let pic = |i: usize, walker: bool| {
            let mut f = vec![90u8; W * H * 3];
            let mut fill = |x0: usize, y0: usize, w: usize, h: usize, v: u8| for y in y0..y0 + h { f[(y * W + x0) * 3..(y * W + x0 + w) * 3].fill(v) };
            let s = i / 5; // one digit per second, one every ten seconds, one per minute
            for (x, d) in [(200, s % 10), (185, s / 10 % 6), (160, s / 60)] { fill(x, 505, 13, 20, 90 + (d * 37 % 160) as u8) }
            if walker { fill(300 + i % 100 * 4, 200, 25, 60, 30) }
            f
        };
        for i in 0..1000 { m.update(&pic(i, false), 0.05); if i > 150 { stirs += m.stir as u32 } }
        assert_eq!(stirs, 0);
        for i in 1000..1100 { m.update(&pic(i, true), 0.05); stirs += m.stir as u32 }
        assert!(stirs > 80, "{stirs}");
    }
    #[test]
    #[ignore] // raw bgr24 960x540 at 5 pictures per second on stdin; prints the seconds with movement
    fn replay() {
        use std::io::Read;
        let (mut m, mut f, mut i, mut runs) = (Motion::new(&[]), vec![0u8; W * H * 3], 0, vec![]);
        while std::io::stdin().read_exact(&mut f).is_ok() { m.update(&f, 0.05); if m.stir { runs.push(i / 5) } i += 1; }
        runs.dedup(); println!("{} s, movement at {runs:?}", i / 5);
    }
    #[test]
    fn movement_gets_its_own_box() {
        let mut m = Motion::new(&[]);
        for i in 0..30 {
            let mut f = vec![90u8; W * H * 3];
            for (x0, y0) in [(100 + i * 10, 100), (800, 200 + i * 8)] { for y in y0..y0 + 60 { f[(y * W + x0) * 3..(y * W + x0 + 40) * 3].fill(220) } }
            m.update(&f, 0.05);
        }
        assert_eq!(m.spots.len(), 2, "{:?}", m.spots);
        for (x, y) in [(410., 130.), (820., 462.)] { assert!(m.spots.iter().any(|r| r.x1 <= x + 20. && r.x2 >= x - 20. && r.y1 <= y + 20. && r.y2 >= y - 20. && r.x2 - r.x1 <= 100. && r.y2 - r.y1 <= 100.), "{:?}", m.spots) }
    }
    #[test]
    fn closer_look() {
        let c = closer(&Rect { x1: 900., y1: 10., x2: 950., y2: 60. }, 0.42);
        assert!((c.x2 - 960.).abs() < 0.1 && c.y1 == 0. && ((c.x2 - c.x1) / (c.y2 - c.y1) - 16. / 9.).abs() < 0.01);
        let mut f = vec![0u8; W * H * 3]; f[(100 * W + 700) * 3 + 1] = 200;
        assert!(enlarge(&f, &c).iter().any(|v| *v > 150));
        let whole = Det { r: Rect { x1: 700., y1: 100., x2: 760., y2: 200. }, kind: 0, score: 0.5, ..Default::default() };
        let back = |r: Rect, score| Det { r: Rect { x1: (r.x1 - c.x1) * W as f32 / (c.x2 - c.x1), y1: r.y1 * W as f32 / (c.x2 - c.x1), x2: (r.x2 - c.x1) * W as f32 / (c.x2 - c.x1), y2: r.y2 * W as f32 / (c.x2 - c.x1) }, kind: 0, score, ..Default::default() };
        let mut all = vec![whole];
        merge(&mut all, vec![back(whole.r, 0.9), back(Rect { x1: 850., y1: 50., x2: 900., y2: 150. }, 0.7), back(Rect { x1: c.x1, y1: 50., x2: 580., y2: 150. }, 0.7)], &c);
        assert_eq!(all.len(), 2); // the same person once, the new one, and not the half one at the edge
        assert!(all[0].score == 0.9 && (all[0].r.x1 - 700.).abs() < 0.5 && (all[1].r.y2 - 150.).abs() < 0.5);
    }
    #[test]
    fn doubt_keeps_but_does_not_start() {
        let mut t = Tracker::default();
        let mut p = d(500., 0); p.score = 0.4;
        t.update(&[p], |_| 0.5, 0., false, 0.5); assert!(t.tracks.is_empty());
        t.update(&[d(500., 0)], |_| 0.5, 1., false, 0.5); t.update(&[p], |_| 0.5, 2., false, 0.5);
        assert!(t.tracks.len() == 1 && t.tracks[0].present() && t.tracks[0].missed == 0);
    }
    #[test]
    fn chair_does_not_stay_a_person() {
        let mut t = Tracker::default();
        for i in 0..3 { t.update(&[d(400., 0)], |_| 0., i as f64, false, 0.5); }
        for i in 3..12 { t.update(&[Det { score: 0.4, ..d(400., 0) }], |_| 0., i as f64, false, 0.5); }
        assert!(t.tracks[0].doubted(12.));
        let id = t.tracks[0].id;
        t.checked(id, true, 12.); // somebody is there
        for i in 12..24 { t.update(&[Det { score: 0.4, ..d(400., 0) }], |_| 0., i as f64, false, 0.5); }
        assert!(!t.tracks[0].doubted(24.) && !t.tracks[0].unsure(24.) && t.tracks[0].doubted(73.));
        t.checked(id, false, 24.); assert!(t.tracks.len() == 1 && t.tracks[0].doubted(26.5));
        t.checked(id, false, 26.5); assert!(t.tracks.is_empty());
    }
    #[test]
    fn kind_comes_from_a_closer_look() {
        let whole = d(400., 1); // looks like a motorcycle from afar
        let part = closer(&whole.r, 0.3);
        let k = W as f32 / (part.x2 - part.x1);
        let near = Det { r: Rect { x1: (whole.r.x1 - part.x1) * k, y1: (whole.r.y1 - part.y1) * k, x2: (whole.r.x2 - part.x1) * k, y2: (whole.r.y2 - part.y1) * k }, kind: 2, score: 0.45, ..Default::default() };
        let mut t = Tracker::default();
        let mut all = [whole];
        assert!(t.unsettled(&whole, 0.));
        settle(&mut all, &[near], &part, &whole.r);
        assert!(all[0].kind == 2 && all[0].asked);
        t.update(&all, |_| 0., 0., false, 0.5);
        assert!(!t.unsettled(&whole, 0.5));
        t.update(&[whole], |_| 0., 1., false, 0.5);
        assert!(t.tracks.len() == 1 && t.tracks[0].d.kind == 2);
        // the pictures keep disagreeing: look again, and believe what is seen then
        for i in 2..6 { t.update(&[whole], |_| 0., i as f64, false, 0.5) ; }
        assert!(t.unsettled(&whole, 6.));
        let bike = Det { close: true, asked: true, ..whole };
        t.update(&[bike], |_| 0., 6., false, 0.5);
        assert!(t.tracks[0].d.kind == 1 && !t.unsettled(&whole, 7.));
        // what a car hid keeps its own kind
        let mut t = Tracker::default();
        t.update(&[Det { close: true, asked: true, ..d(400., 2) }], |_| 0., 0., false, 0.5);
        for i in 1..5 { t.update(&[d(400., 2)], |_| 0., i as f64, false, 0.5); }
        for i in 5..9 { t.update(&[d(400. + (i - 4) as f32 * 40., 2), whole], |_| 0.5, i as f64, false, 0.5); }
        assert!(t.tracks.len() == 2 && t.unsettled(&whole, 9.));
        t.update(&[Det { close: true, asked: true, ..whole }], |_| 0., 9., false, 0.5);
        assert!(t.tracks.iter().any(|t| t.d.kind == 1 && t.d.r.iou(&whole.r) > 0.9));
        assert!(kind_of_91(23) == Some(3) && kind_of(14) == Some(3) && kind_of_91(27).is_none());
    }
    #[test]
    fn clothes_on_a_line() {
        // a shirt in the wind: a person now and then, never in a closer look
        let mut t = Tracker::default(); let (mut early, mut late) = (0, 0);
        for i in 0..1200 {
            let now = i as f64 * 0.3; let on = i % 40 > 12;
            let dets = if on { vec![Det { score: 0.6, ..d(400. + (i % 3) as f32, 0) }] } else { vec![] };
            let n = t.update(&dets, |_| 0.3, now, false, 0.5).len() + t.passed.len(); if now < 60. { early += n } else { late += n }
            let ask: Vec<u32> = t.tracks.iter().filter(|t| t.unproven(now)).map(|t| t.id).collect(); for id in ask { t.proved(id, false, now) }
        }
        assert!(early > 0 && late == 0, "{early} {late}");
        // somebody comes to take it off the line: found by two closer looks
        let come = |t: &mut Tracker, score: f32, from: f64| { let mut n = 0; for i in 0..20 { let now = from + i as f64 * 0.3; n += t.update(&[Det { score, ..d(400., 0) }], |_| 0.3, now, false, 0.5).len();
            let ask: Vec<u32> = t.tracks.iter().filter(|t| t.unproven(now)).map(|t| t.id).collect(); for id in ask { t.proved(id, true, now) } } n };
        assert!(come(&mut t, 0.6, 370.) >= 8);
        assert!(come(&mut t, 0.8, 500.) >= 12);
        // elsewhere nothing has changed
        let n: usize = (0..10).map(|i| t.update(&[d(600. + 25. * i as f32, 0)], |_| 0.3, 600. + i as f64 * 0.3, false, 0.5).len()).sum(); assert!(n >= 7, "{n}");
    }
    #[test]
    fn cat_is_not_a_person() {
        // measured on a cat at night: (person, animal) in the whole picture; nobody else reaches such a share for long
        let see = |x: f32, h: f32, b: f32| Det { human: h, beast: b, score: h.max(b), kind: if b > h { 3 } else { 0 }, ..d(x, 0) };
        let run = |l: &[(f32, f32)], strict| { let mut t = Tracker { strict, ..Default::default() }; for i in 0..4 { t.update(&[], |_| 0., i as f64, false, 0.5); }
            let mut k = vec![]; for (i, &(h, b)) in l.iter().enumerate() { k.extend(t.update(&[see(100. + 20. * i as f32, h, b)], |_| 0.5, 4. + i as f64 * 0.3, false, 0.5).iter().map(|d| d.kind)) } (k, t.tracks.len()) };
        let (k, n) = run(&[(0.56, 0.29), (0.61, 0.25), (0.40, 0.11), (0.69, 0.05), (0.27, 0.35), (0.31, 0.53)], false);
        assert!(n == 1 && k.len() >= 3 && k.iter().all(|k| *k == 3), "{k:?}");
        let (k, n) = run(&[(0.7, 0.02), (0.55, 0.05), (0.6, 0.12), (0.8, 0.01), (0.4, 0.03), (0.7, 0.02)], false);
        assert!(n == 1 && k.len() >= 4 && k.iter().all(|k| *k == 0), "{k:?}");
        // only people are wanted: in doubt it stays a person
        assert!(run(&[(0.6, 0.2), (0.6, 0.2), (0.6, 0.2), (0.6, 0.2), (0.6, 0.2), (0.6, 0.2)], true).0.contains(&0));
        // a person walks past a dog: two objects, each keeps its kind
        let mut t = Tracker::default(); let dog = |x: f32| Det { r: Rect { x1: x, y1: 200., x2: x + 60., y2: 250. }, kind: 3, score: 0.8, human: 0.02, beast: 0.8, ..Default::default() };
        for i in 0..20 { t.update(&[see(100. + 20. * i as f32, 0.8, 0.01), dog(300.)], |_| 0.5, i as f64 * 0.3, false, 0.5); }
        let mut k: Vec<_> = t.tracks.iter().map(|t| t.d.kind).collect(); k.sort(); assert_eq!(k, [0, 3]);
    }
    #[test]
    fn detr_output() {
        let (b, mut l) = ([0.5, 0.5, 0.2, 0.4, 0.5, 0.5, 0.2, 0.4, 0.1, 0.1, 0.1, 0.1], vec![-9f32; 3 * 91]);
        l[1] = 2.; l[91 + 1] = 1.; l[182 + 4] = 0.5; // person twice, motorcycle
        let d = decode_detr(&b, &l, 0.5);
        assert_eq!(d.iter().map(|d| d.kind).collect::<Vec<_>>(), [0, 1]);
        assert!((d[0].r.x1 - 384.).abs() < 0.1 && (d[0].r.y2 - 378.).abs() < 0.1);
    }
    #[test]
    fn zone() {
        let z = [[0.5, 0.], [1., 0.], [1., 1.], [0.5, 1.]];
        assert!(inside(&z, 0.7, 0.5) && !inside(&z, 0.2, 0.5) && inside(&[], 0.2, 0.5));
    }
}
#[cfg(test)]
mod speed {
    use super::*;
    fn plain(f: &[u8], r: &Rect) -> Vec<u8> {
        let mut o = vec![0u8; W * H * 3];
        let (sx, sy) = ((r.x2 - r.x1) / W as f32, (r.y2 - r.y1) / H as f32);
        for y in 0..H {
            let fy = (r.y1 + (y as f32 + 0.5) * sy - 0.5).max(0.); let y0 = (fy as usize).min(H - 1); let y1 = (y0 + 1).min(H - 1); let dy = fy - y0 as f32;
            for x in 0..W {
                let fx = (r.x1 + (x as f32 + 0.5) * sx - 0.5).max(0.); let x0 = (fx as usize).min(W - 1); let x1 = (x0 + 1).min(W - 1); let dx = fx - x0 as f32;
                for c in 0..3 {
                    let p = |yy: usize, xx: usize| f[(yy * W + xx) * 3 + c] as f32;
                    o[(y * W + x) * 3 + c] = ((p(y0, x0) * (1. - dx) + p(y0, x1) * dx) * (1. - dy) + (p(y1, x0) * (1. - dx) + p(y1, x1) * dx) * dy) as u8;
                }
            }
        }
        o
    }
    #[test]
    fn quick_ones_are_not_forgotten() {
        let d = |x: f32, score| Det { r: Rect { x1: x, y1: 100., x2: x + 60., y2: 250. }, kind: 0, score, ..Default::default() };
        let run = |x: f32, score: f32, m: f32| { let mut t = Tracker::default(); for i in 0..5 { t.update(&[], |_| 0., i as f64, false, 0.5); } t.update(&[d(x, score)], |_| m, 5., false, 0.5); let a = t.passed.len(); t.update(&[], |_| 0., 5.4, false, 0.5); let b = t.passed.len(); t.update(&[], |_| 0., 5.8, false, 0.5); (a, b, t.passed.len()) };
        assert_eq!(run(300., 0.8, 0.5), (0, 1, 0)); // told once, at the look after
        assert_eq!(run(300., 0.8, 0.05), (0, 0, 0)); // nothing moved there: a mistake of the model
        assert_eq!(run(300., 0.55, 0.5), (0, 0, 0)); // not certain enough for an alert
    }
    #[test]
    fn quick_ones_stay_one() {
        let d = |x: f32, kind| Det { r: Rect { x1: x, y1: 100., x2: x + 60., y2: 250. }, kind, score: 0.8, ..Default::default() };
        let run = |step: f32, m: f32| { let mut t = Tracker::default(); for i in 0..5 { t.update(&[d(850., 2)], |_| 0., i as f64, false, 0.5); }
            let n: usize = (0..4).map(|i| t.update(&[d(850., 2), d(20. + step * i as f32, 2)], |r| if r.x1 > 840. { 0. } else { m }, 5. + 0.25 * i as f64, false, 0.5).len()).sum(); (n, t.last) };
        assert_eq!(run(200., 0.5), (3, 2)); // twice its size between looks: one car, moving from the second look on
        assert_eq!(run(200., 0.05).0, 0); // nothing moved there: mistakes in different places are not joined
    }
    #[test]
    fn enlarging_is_exact() {
        let f: Vec<u8> = (0..W * H * 3).map(|i| (i * 7919 % 251) as u8).collect();
        for r in [Rect { x1: 100.3, y1: 50.7, x2: 503.5, y2: 277.5 }, Rect { x1: 0., y1: 0., x2: 288., y2: 162. }, Rect { x1: 288., y1: 162., x2: 960., y2: 540. }] { assert!(plain(&f, &r) == enlarge(&f, &r)) }
    }
    #[test]
    fn size_tells_people_from_animals() {
        let learn = |f: &dyn Fn(usize) -> (f32, f32)| { let mut s = Scale::default(); for i in 0..60 { let (y, h) = f(i); let x = 250. + (i * 7 % 60) as f32 * 5.; s.add(&Rect { x1: x, y1: y - h, x2: x + h * 0.4, y2: y }, 0.9) } s.fit(); s };
        let yard = || learn(&|i| { let y = 200. + i as f32 * 5.; (y, (0.28 * y + 15.) * [1f32, 0.95, 1.05, 1., 0.98, 0.6][i % 6]) });
        assert!((yard().tall(&Rect { x1: 300., y1: 280., x2: 350., y2: 400. }).unwrap().0 - 0.95).abs() < 0.08);
        assert!(learn(&|i| (200. + i as f32 * 5., [40., 200., 90.][i % 3])).line.is_none()); // no order in it
        // walks `step` pixels per look; what the model says of each: person, animal
        let run = |scale: Scale, strict: bool, (w, h, y): (f32, f32, f32), step: f32, says: &[(f32, f32)]| {
            let mut t = Tracker { strict, scale, ..Default::default() }; let mut out = vec![];
            for i in 0..4 { t.update(&[], |_| 0., i as f64, false, 0.5); }
            for (i, (p, a)) in says.iter().cycle().take(12).enumerate() {
                let x = 300. + step * i as f32; let d = Det { r: Rect { x1: x, y1: y - h, x2: x + w, y2: y }, kind: if a > p { 3 } else { 0 }, score: p.max(*a), human: *p, beast: *a, ..Default::default() };
                out.extend(t.update(&[d], |_| 0.5, 5. + i as f64 * 0.3, false, 0.5).iter().map(|d| d.kind)); } (out, t.tracks.len()) };
        let cat = (45., 35., 345.);
        let (k, n) = run(yard(), false, cat, 14., &[(0.7, 0.1)]); assert!(n == 1 && k.len() > 5 && k.iter().all(|k| *k == 3), "a cat {k:?}");
        let hidden = |mut s: Scale| { for p in &mut s.free { p.0 += 700. } s };
        assert!(run(hidden(yard()), false, cat, 14., &[(0.7, 0.1)]).0.iter().all(|k| *k == 0), "behind something: a person");
        assert!(run(yard(), true, cat, 14., &[(0.7, 0.1)]).0.iter().all(|k| *k == 0), "animals are not wanted: nobody is dropped");
        assert!(run(Scale::default(), false, cat, 14., &[(0.7, 0.1)]).0.iter().all(|k| *k == 0), "nothing learned");
        let (k, _) = run(yard(), false, cat, 14., &[(0.6, 0.02)]); assert!(k.len() > 3 && k.iter().all(|k| *k == 0), "a child in a toy car {k:?}");
        let (k, _) = run(yard(), false, (40., 38., 420.), 0., &[(0.7, 0.04)]); assert!(k.len() > 3 && k.iter().all(|k| *k == 0), "a child on the floor {k:?}");
        let (k, n) = run(yard(), false, (75., 92., 540.), 6., &[(0.6, 0.1), (0.3, 0.7), (0.15, 0.66)]); assert!(n == 1 && !k.is_empty() && k.iter().all(|k| *k == 0), "cut by the edge {k:?}");
        let (k, _) = run(yard(), false, (55., 125., 400.), 0., &[(0.08, 0.4)]); assert!(k.iter().all(|k| *k == 3), "clothes do not become people {k:?}");
        let (k, _) = run(yard(), false, (190., 110., 400.), 12., &[(0.05, 0.9)]); assert!(k.iter().all(|k| *k == 3), "a cow {k:?}");
    }
    #[test]
    fn the_user_knows_better() {
        use crate::taught::{Answer, NOTHING};
        let spot = |x: f32| Rect { x1: x, y1: 200., x2: x + 50., y2: 320. };
        let told = |kind, said| Taught::new([1., 4.].map(|x| Answer { kind, said, r: spot(300. + x), marks: [0.; 4] }).iter());
        // `path`: where it is at each look, always with movement inside the box
        let run = |taught: Taught, kind: usize, path: &dyn Fn(usize) -> f32| {
            let mut t = Tracker { taught, ..Default::default() }; let mut out = vec![];
            for i in 0..4 { t.update(&[], |_| 0., i as f64, false, 0.5); }
            for i in 0..14 { out.extend(t.update(&[Det { r: spot(path(i)), kind, score: 0.9, ..Default::default() }], |_| 0.5, 5. + i as f64 * 0.3, false, 0.5).iter().map(|d| d.kind)); }
            (out, t.tracks.iter().any(|t| t.hidden())) };
        let sway = |i: usize| 300. + (i % 3) as f32 * 6.; let walk = |i: usize| 200. + 10. * i.min(10) as f32; // up to the same spot, and stays there
        assert!(!run(Taught::default(), 0, &sway).0.is_empty());
        assert_eq!(run(told(0, NOTHING), 0, &sway), (vec![], true), "clothes on the line");
        let (o, h) = run(told(0, NOTHING), 0, &walk); assert!(o.len() > 8 && !h, "somebody who comes there is seen");
        assert!(!run(told(0, NOTHING), 0, &|i| sway(i) + 60.).0.is_empty(), "beside it as well");
        let slide = |i: usize| 290. + 1.8 * i as f32;
        let o = run(told(2, 1), 2, &slide).0; assert!(o.iter().all(|k| *k == 1), "a bike, not a car {o:?}");
        assert!(run(told(3, 0), 3, &sway).0.iter().all(|k| *k == 0));
    }
    #[test] #[ignore]
    fn speed() {
        let f: Vec<u8> = (0..W * H * 3).map(|i| (i * 7919 % 251) as u8).collect(); let r = Rect { x1: 100.3, y1: 50.7, x2: 503.5, y2: 277.5 };
        for _ in 0..3 { let t = std::time::Instant::now(); for _ in 0..20 { std::hint::black_box(prepare_detr(&f, 384)); } let a = t.elapsed() / 20; let t = std::time::Instant::now(); for _ in 0..20 { std::hint::black_box(enlarge(&f, &r)); } println!("prepare {a:?} enlarge {:?}", t.elapsed() / 20); }
    }
}

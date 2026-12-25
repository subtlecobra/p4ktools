//! One moment of a Scaleform movie ([`crate::gfx::Movie`]) as an SVG picture: the display list the timelines have built by then,
//! with shapes, gradients, bitmap fills (the external pictures embedded), morphs, masks, colour transforms, blend modes, static
//! text and authored edit text.  A picture is embedded once, after the whole stage is walked, so that whoever supplies it
//! knows how large it is shown.
//!
//! Not done: ActionScript (of the timeline only stop / play / goto run), filters, 9-slice scaling.
//!
//! What moment a still picture shows is this module's choice (INFERRED): attract movies fade their parts in and out in loops, so
//! the sampled tick that draws the most (opacity times area on the stage) is taken.

use std::collections::{BTreeMap, HashMap};
use std::fmt::Write;
use std::rc::Rc;

use rayon::prelude::*;
use serde_json::Value;

use crate::gfx::{b64, Movie};

/// The longest stretch of the timelines a still picture is looked for in, frames.
const MAX_TICKS: usize = 600;
/// About how many ticks of that stretch are sampled.
const SAMPLES: usize = 120;
/// How deep sprites nest.
const MAX_DEPTH: usize = 16;
/// The most drawn leaves of one moment (a movie that places more is cut off).
const MAX_LEAVES: usize = 20_000;
/// Half the side of the square a gradient is defined on, pixels (16384 twips).
const GRADIENT_HALF: f64 = 819.2;
/// A bitmap fill's matrix maps picture pixels to twips.
const TWIPS: f64 = 20.0;
/// Units of the em square of an embedded font.
const EM: f64 = 1024.0;
const MORPH_END: f64 = 65535.0;

/// An opacity below this is written as `0.000`: the picture is not shown.
const UNSEEN: f64 = 0.0005;
const PNG_MIME: &str = "image/png";
const WEBP_MIME: &str = "image/webp";

/// The external picture of a movie by its file name, as PNG or WebP bytes.  The second argument is the most pixels (width,
/// height) the picture covers where it is shown largest on the stage: more detail than that does not show.  Asked for several
/// pictures at once.
pub type PictureOf<'a> = &'a (dyn Fn(&str, [usize; 2]) -> Option<Vec<u8>> + Sync);

fn mime(picture: &[u8]) -> &'static str {
    if picture.starts_with(b"RIFF") {
        WEBP_MIME
    } else {
        PNG_MIME
    }
}

type Matrix = [f64; 6];
const IDENTITY: Matrix = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];
/// Colour transform `[mR, mG, mB, mA, aR, aG, aB, aA]`, adds in 0..255.
type Cxform = [f64; 8];
const PLAIN: Cxform = [1.0, 1.0, 1.0, 1.0, 0.0, 0.0, 0.0, 0.0];

/// `m` applied after `n`.
fn times(m: &Matrix, n: &Matrix) -> Matrix {
    [
        m[0] * n[0] + m[2] * n[1],
        m[1] * n[0] + m[3] * n[1],
        m[0] * n[2] + m[2] * n[3],
        m[1] * n[2] + m[3] * n[3],
        m[0] * n[4] + m[2] * n[5] + m[4],
        m[1] * n[4] + m[3] * n[5] + m[5],
    ]
}

/// The transform `child` inside `parent`.
fn chain(parent: &Cxform, child: &Cxform) -> Cxform {
    let mut o = PLAIN;
    for i in 0..4 {
        o[i] = parent[i] * child[i];
        o[i + 4] = parent[i] * child[i + 4] + parent[i + 4];
    }
    o
}

fn alpha_of(cx: &Cxform, alpha: f64) -> f64 {
    (alpha * cx[3] + cx[7] / 255.0).clamp(0.0, 1.0)
}

/// One object of a display list.
#[derive(Clone)]
struct Entry {
    ch: u16,
    matrix: Matrix,
    cx: Cxform,
    ratio: f64,
    clip: Option<u16>,
    blend: u64,
    visible: bool,
    /// the parent's tick it was placed at
    born: usize,
}

type List = BTreeMap<u16, Entry>;

fn array<const N: usize>(v: &Value) -> Option<[f64; N]> {
    let a = v.as_array()?;
    let mut o = [0.0; N];
    for (i, x) in o.iter_mut().enumerate() {
        *x = a.get(i)?.as_f64()?;
    }
    Some(o)
}

fn small(v: &Value) -> Option<u16> {
    v.as_u64().and_then(|x| u16::try_from(x).ok())
}

/// The display list of a timeline at each of its first `ticks` ticks.
fn history(frames: &[Value], ticks: usize) -> Vec<Rc<List>> {
    let mut out: Vec<Rc<List>> = Vec::with_capacity(ticks);
    let mut list = Rc::new(List::new());
    let (mut at, mut playing) = (0usize, true);
    let mut shown = None;
    for tick in 0..ticks {
        if shown != Some(at) {
            // forward one frame changes the list; any other step builds it again from the first frame
            let next = shown.is_some_and(|s| s + 1 == at);
            let before = list.clone();
            let mut now = if next { (*list).clone() } else { List::new() };
            for f in frames.iter().take(at + 1).skip(if next { at } else { 0 }) {
                apply(&mut now, f, tick);
            }
            if !next {
                for (depth, e) in now.iter_mut() {
                    if let Some(old) = before.get(depth).filter(|o| o.ch == e.ch) {
                        e.born = old.born;
                    }
                }
            }
            list = Rc::new(now);
            shown = Some(at);
            for a in frames
                .get(at)
                .and_then(|f| f["a"].as_array())
                .into_iter()
                .flatten()
            {
                match a[0].as_str() {
                    Some("stop") => playing = false,
                    Some("play") => playing = true,
                    Some("goto") => {
                        at = (a[1].as_u64().unwrap_or(0) as usize)
                            .min(frames.len().saturating_sub(1));
                        playing = a[2].as_bool().unwrap_or(false);
                    }
                    Some("label") => {
                        if let Some(i) = frames.iter().position(|f| f["l"] == a[1]) {
                            at = i;
                            playing = a[2].as_bool().unwrap_or(false);
                        }
                    }
                    _ => {}
                }
            }
        }
        out.push(list.clone());
        // a goto of this frame has already moved on
        if playing && shown == Some(at) && !frames.is_empty() {
            at = (at + 1) % frames.len();
        }
    }
    out
}

/// The placements and removals of one frame.
fn apply(list: &mut List, frame: &Value, tick: usize) {
    for op in frame["o"].as_array().into_iter().flatten() {
        let Some(depth) = small(&op[1]) else { continue };
        if op[0] == "r" {
            list.remove(&depth);
            continue;
        }
        let old = list.get(&depth).filter(|_| op[7] == true).cloned();
        let ch = small(&op[2]);
        let Some(ch) = ch.or(old.as_ref().map(|o| o.ch)) else {
            continue;
        };
        let mut e = old.unwrap_or(Entry {
            ch,
            matrix: IDENTITY,
            cx: PLAIN,
            ratio: 0.0,
            clip: None,
            blend: 0,
            visible: true,
            born: tick,
        });
        if e.ch != ch {
            e.ch = ch;
            e.born = tick;
        }
        if let Some(m) = array(&op[3]) {
            e.matrix = m;
        }
        if let Some(cx) = array(&op[4]) {
            e.cx = cx;
        }
        if let Some(c) = small(&op[6]) {
            e.clip = Some(c);
        }
        if let Some(r) = op[9].as_f64() {
            e.ratio = r / MORPH_END;
        }
        if let Some(b) = op[10].as_u64() {
            e.blend = b;
        }
        if let Some(v) = op[11].as_bool() {
            e.visible = v;
        }
        list.insert(depth, e);
    }
}

/// Something drawn: a character that is not a sprite, with where and how.
struct Leaf {
    ch: u16,
    matrix: Matrix,
    cx: Cxform,
    ratio: f64,
}

enum Node {
    Leaf(Leaf),
    Blend(u64, Vec<Node>),
    /// what the first list draws cuts out what the second shows
    Masked(Vec<Node>, Vec<Node>),
}

struct Player<'a> {
    movie: &'a Movie,
    ticks: usize,
    sprites: HashMap<u16, Rc<Vec<Rc<List>>>>,
    root: Vec<Rc<List>>,
    leaves: usize,
}

impl<'a> Player<'a> {
    fn new(movie: &'a Movie) -> Self {
        let longest = movie
            .chars
            .values()
            .filter_map(|c| c["f"].as_array().map(Vec::len))
            .chain([movie.root.len()])
            .max()
            .unwrap_or(1);
        // parts placed late still need their own fade in: look past one run of the longest timeline
        let ticks = (longest * 2).clamp(1, MAX_TICKS);
        Player {
            movie,
            ticks,
            sprites: HashMap::new(),
            root: history(&movie.root, ticks),
            leaves: 0,
        }
    }

    fn moment(&mut self, tick: usize) -> Vec<Node> {
        self.leaves = 0;
        let list = self.root[tick.min(self.ticks - 1)].clone();
        self.walk(&list, tick, &IDENTITY, &PLAIN, 0)
    }

    fn walk(
        &mut self,
        list: &List,
        age: usize,
        matrix: &Matrix,
        cx: &Cxform,
        depth: usize,
    ) -> Vec<Node> {
        let mut out = vec![];
        let mut entries = list.iter().peekable();
        while let Some((_, e)) = entries.next() {
            if let Some(last) = e.clip {
                let mask = self.draw(e, age, matrix, cx, depth);
                let mut under = List::new();
                while let Some((d, inner)) = entries.next_if(|(d, _)| **d <= last) {
                    under.insert(*d, inner.clone());
                }
                let inner = self.walk(&under, age, matrix, cx, depth);
                out.push(Node::Masked(mask, inner));
            } else if e.visible {
                let drawn = self.draw(e, age, matrix, cx, depth);
                if e.blend > 1 {
                    out.push(Node::Blend(e.blend, drawn));
                } else {
                    out.extend(drawn);
                }
            }
        }
        out
    }

    fn draw(
        &mut self,
        e: &Entry,
        age: usize,
        matrix: &Matrix,
        cx: &Cxform,
        depth: usize,
    ) -> Vec<Node> {
        let matrix = times(matrix, &e.matrix);
        let cx = chain(cx, &e.cx);
        let movie = self.movie;
        let Some(ch) = movie.chars.get(&e.ch) else {
            return vec![];
        };
        if depth >= MAX_DEPTH || self.leaves >= MAX_LEAVES {
            return vec![];
        }
        match ch["t"].as_str() {
            Some("sprite") => {
                let ticks = self.ticks;
                let history = self
                    .sprites
                    .entry(e.ch)
                    .or_insert_with(|| {
                        let frames = ch["f"].as_array().map_or(&[][..], Vec::as_slice);
                        Rc::new(history(frames, ticks))
                    })
                    .clone();
                let own = age.saturating_sub(e.born).min(ticks - 1);
                self.walk(&history[own], own, &matrix, &cx, depth + 1)
            }
            Some("button") => {
                let mut out = vec![];
                for r in ch["up"].as_array().into_iter().flatten() {
                    let Some(inner) = small(&r[0]) else { continue };
                    let e = Entry {
                        ch: inner,
                        matrix: array(&r[2]).unwrap_or(IDENTITY),
                        cx: array(&r[3]).unwrap_or(PLAIN),
                        ratio: 0.0,
                        clip: None,
                        blend: 0,
                        visible: true,
                        born: 0,
                    };
                    out.extend(self.draw(&e, age, &matrix, &cx, depth + 1));
                }
                out
            }
            _ => {
                self.leaves += 1;
                vec![Node::Leaf(Leaf {
                    ch: e.ch,
                    matrix,
                    cx,
                    ratio: e.ratio,
                })]
            }
        }
    }

    /// How much a moment draws: opacity times area on the stage.
    fn weight(&self, nodes: &[Node]) -> f64 {
        nodes
            .iter()
            .map(|n| match n {
                Node::Leaf(l) => self.leaf_weight(l),
                Node::Blend(_, inner) | Node::Masked(_, inner) => self.weight(inner),
            })
            .sum()
    }

    fn leaf_weight(&self, l: &Leaf) -> f64 {
        let Some(ch) = self.movie.chars.get(&l.ch) else {
            return 0.0;
        };
        let Some(b) = array::<4>(&ch["b"]) else {
            return 0.0;
        };
        let m = &l.matrix;
        let corners = [(b[0], b[1]), (b[2], b[1]), (b[0], b[3]), (b[2], b[3])]
            .map(|(x, y)| (m[0] * x + m[2] * y + m[4], m[1] * x + m[3] * y + m[5]));
        let side = |v: [f64; 4], size: f64| {
            let low = v.iter().copied().fold(f64::INFINITY, f64::min);
            let high = v.iter().copied().fold(f64::NEG_INFINITY, f64::max);
            (high.min(size) - low.max(0.0)).max(0.0)
        };
        let area = side(corners.map(|c| c.0), self.movie.size[0])
            * side(corners.map(|c| c.1), self.movie.size[1]);
        // the opacity of the first fill; texts and lines count as opaque
        let paint = ch["p"][0]["c"].as_str().map_or(1.0, |c| colour(c).1);
        area * alpha_of(&l.cx, paint)
    }

    fn still(&mut self) -> Vec<Node> {
        let step = (self.ticks / SAMPLES).max(1);
        let mut best = (0, f64::NEG_INFINITY);
        for tick in (0..self.ticks).step_by(step) {
            let nodes = self.moment(tick);
            let weight = self.weight(&nodes);
            if weight > best.1 * (1.0 + 1e-6) || best.1 == f64::NEG_INFINITY {
                best = (tick, weight);
            }
        }
        self.moment(best.0)
    }
}

/// `#rrggbb` or `rgba(r,g,b,a)` as channels in 0..255 and an opacity in 0..1.
fn colour(s: &str) -> ([f64; 3], f64) {
    let hex = |i: usize| {
        s.get(i..i + 2)
            .and_then(|h| u8::from_str_radix(h, 16).ok())
            .map_or(0.0, f64::from)
    };
    if s.starts_with('#') {
        return ([hex(1), hex(3), hex(5)], 1.0);
    }
    let v: Vec<f64> = s
        .trim_start_matches("rgba(")
        .trim_end_matches(')')
        .split(',')
        .map(|x| x.trim().parse().unwrap_or(0.0))
        .collect();
    let at = |i: usize| v.get(i).copied().unwrap_or(0.0);
    ([at(0), at(1), at(2)], at(3))
}

fn mix(a: f64, b: f64, t: f64) -> f64 {
    a + (b - a) * t
}

fn mixed(a: &str, b: Option<&str>, t: f64) -> ([f64; 3], f64) {
    let (ca, aa) = colour(a);
    let Some((cb, ab)) = b.map(colour) else {
        return (ca, aa);
    };
    ([0, 1, 2].map(|i| mix(ca[i], cb[i], t)), mix(aa, ab, t))
}

/// Path data `d` with every number moved toward the one of `end` at the same place.
fn morph(d: &str, end: &str, t: f64) -> String {
    let split = |s: &str| {
        let mut out: Vec<(Option<char>, f64)> = vec![];
        let mut number = String::new();
        for c in s.chars().chain([' ']) {
            if c.is_ascii_digit() || c == '.' || c == '-' {
                number.push(c);
                continue;
            }
            if let Ok(v) = number.parse() {
                out.push((None, v));
            }
            number.clear();
            if c.is_ascii_alphabetic() {
                out.push((Some(c), 0.0));
            }
        }
        out
    };
    let mut o = String::new();
    for ((command, a), (_, b)) in split(d).into_iter().zip(split(end)) {
        match command {
            Some(c) => o.push(c),
            None => {
                let _ = write!(o, "{:.2} ", mix(a, b, t));
            }
        }
    }
    o
}

fn matrix_text(m: &Matrix) -> String {
    format!(
        "matrix({:.5} {:.5} {:.5} {:.5} {:.2} {:.2})",
        m[0], m[1], m[2], m[3], m[4], m[5]
    )
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// The words of an edit text, its HTML tags taken out.
fn plain_text(s: &str) -> String {
    let mut o = String::new();
    let mut tag = false;
    for c in s.chars() {
        match c {
            '<' => tag = true,
            '>' => tag = false,
            _ if !tag && !c.is_control() => o.push(c),
            _ => {}
        }
    }
    o.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&apos;", "'")
        .replace("&quot;", "\"")
}

/// Whether authored text only holds the place of what game code writes: a language key (`@…`), or a designer's size mark, one
/// word that starts with `T` (for text) and has the size in it.  INFERRED from the movies of the archive.
fn placeholder(words: &str) -> bool {
    let mark = words.starts_with('T')
        && !words.contains(char::is_whitespace)
        && words.contains(|c: char| c.is_ascii_digit());
    words.starts_with('@') || mark
}

struct Svg<'a> {
    movie: &'a Movie,
    defs: String,
    body: String,
    /// the pictures drawn, each with the most stage pixels it covers
    pictures: BTreeMap<u16, [f64; 2]>,
    next: usize,
}

impl Svg<'_> {
    fn id(&mut self) -> usize {
        self.next += 1;
        self.next
    }

    fn nodes(&mut self, nodes: &[Node]) {
        for n in nodes {
            match n {
                Node::Leaf(l) => self.leaf(l),
                Node::Blend(mode, inner) => {
                    let style = match mode {
                        3 => "multiply",
                        4 => "screen",
                        5 => "lighten",
                        6 => "darken",
                        7 => "difference",
                        8 => "plus-lighter",
                        13 => "overlay",
                        14 => "hard-light",
                        _ => "normal",
                    };
                    let _ = write!(self.body, "<g style=\"mix-blend-mode:{style}\">");
                    self.nodes(inner);
                    self.body.push_str("</g>");
                }
                Node::Masked(mask, inner) => {
                    let id = self.id();
                    let mut shapes = String::new();
                    self.outlines(mask, &mut shapes);
                    let _ = write!(self.defs, "<clipPath id=\"c{id}\">{shapes}</clipPath>");
                    let _ = write!(self.body, "<g clip-path=\"url(#c{id})\">");
                    self.nodes(inner);
                    self.body.push_str("</g>");
                }
            }
        }
    }

    /// The filled areas of a mask, as the shapes of a clip path.
    fn outlines(&self, nodes: &[Node], out: &mut String) {
        for n in nodes {
            match n {
                Node::Leaf(l) => {
                    let Some(ch) = self.movie.chars.get(&l.ch) else {
                        continue;
                    };
                    for p in ch["p"].as_array().into_iter().flatten() {
                        let _ = write!(
                            out,
                            "<path transform=\"{}\" clip-rule=\"evenodd\" d=\"{}\"/>",
                            matrix_text(&l.matrix),
                            path_of(p, l.ratio)
                        );
                    }
                }
                Node::Blend(_, inner) | Node::Masked(_, inner) => self.outlines(inner, out),
            }
        }
    }

    fn leaf(&mut self, l: &Leaf) {
        let movie = self.movie;
        let Some(ch) = movie.chars.get(&l.ch) else {
            return;
        };
        let _ = write!(self.body, "<g transform=\"{}\">", matrix_text(&l.matrix));
        match ch["t"].as_str() {
            Some("shape") | Some("morph") => self.shape(ch, l),
            Some("stext") => self.static_text(ch, l),
            Some("text") => self.edit_text(ch, l),
            _ => {}
        }
        self.body.push_str("</g>");
    }

    /// `fill="…"` (or stroke) of a flat colour under the colour transform.
    fn flat(&self, what: &str, (rgb, a): ([f64; 3], f64), cx: &Cxform) -> String {
        let c = [0, 1, 2].map(|i| (rgb[i] * cx[i] + cx[i + 4]).clamp(0.0, 255.0).round() as u8);
        format!(
            "{what}=\"#{:02x}{:02x}{:02x}\" {what}-opacity=\"{:.3}\"",
            c[0],
            c[1],
            c[2],
            alpha_of(cx, a)
        )
    }

    fn shape(&mut self, ch: &Value, l: &Leaf) {
        for p in ch["p"].as_array().into_iter().flatten() {
            let d = path_of(p, l.ratio);
            if let Some(bitmap) = small(&p["bmp"]) {
                self.bitmap(p, bitmap, &d, l);
                continue;
            }
            let fill = match p["g"].as_str() {
                Some(kind) => self.gradient(p, kind == "rad", l),
                None => {
                    let c = p["c"].as_str().unwrap_or("#000");
                    self.flat("fill", mixed(c, p["c1"].as_str(), l.ratio), &l.cx)
                }
            };
            let _ = write!(self.body, "<path {fill} fill-rule=\"evenodd\" d=\"{d}\"/>");
        }
        for s in ch["l"].as_array().into_iter().flatten() {
            let c = s["c"].as_str().unwrap_or("#000");
            let paint = self.flat("stroke", mixed(c, s["c1"].as_str(), l.ratio), &l.cx);
            let w = s["w"].as_f64().unwrap_or(1.0);
            let w = mix(w, s["w1"].as_f64().unwrap_or(w), l.ratio);
            let _ = write!(
                self.body,
                "<path fill=\"none\" {paint} stroke-width=\"{w:.2}\" stroke-linecap=\"round\" stroke-linejoin=\"round\" d=\"{}\"/>",
                path_of(s, l.ratio)
            );
        }
    }

    fn gradient(&mut self, p: &Value, radial: bool, l: &Leaf) -> String {
        let id = self.id();
        let mut m: Matrix = array(&p["m"]).unwrap_or(IDENTITY);
        if let Some(end) = array::<6>(&p["m1"]) {
            for (v, e) in m.iter_mut().zip(end) {
                *v = mix(*v, e, l.ratio);
            }
        }
        let mut stops = String::new();
        for s in p["s"].as_array().into_iter().flatten() {
            // a morph's stop is [ratio, colour, end ratio, end colour]
            let at = s[0].as_f64().unwrap_or(0.0);
            let at = mix(at, s[2].as_f64().unwrap_or(at), l.ratio);
            let c = mixed(s[1].as_str().unwrap_or("#000"), s[3].as_str(), l.ratio);
            let paint = self.flat("stop-color", c, &l.cx);
            let paint = paint.replace("stop-color-opacity", "stop-opacity");
            let _ = write!(stops, "<stop offset=\"{at:.4}\" {paint}/>");
        }
        let (tag, shape) = if radial {
            (
                "radialGradient",
                format!("cx=\"0\" cy=\"0\" r=\"{GRADIENT_HALF}\""),
            )
        } else {
            (
                "linearGradient",
                format!("x1=\"-{GRADIENT_HALF}\" y1=\"0\" x2=\"{GRADIENT_HALF}\" y2=\"0\""),
            )
        };
        let _ = write!(
            self.defs,
            "<{tag} id=\"g{id}\" gradientUnits=\"userSpaceOnUse\" {shape} gradientTransform=\"{}\">{stops}</{tag}>",
            matrix_text(&m)
        );
        format!("fill=\"url(#g{id})\"")
    }

    /// The definitions of the pictures drawn.  One that is not to be had stays undefined: what refers to it draws nothing.
    fn embed(&mut self, picture: PictureOf) {
        let movie = self.movie;
        let found: Vec<String> = self
            .pictures
            .par_iter()
            .filter_map(|(id, shown)| {
                let p = movie.pictures.get(id)?;
                let bytes = picture(&p.file, shown.map(|x| x.ceil() as usize))?;
                Some(format!(
                    "<image id=\"i{id}\" width=\"{}\" height=\"{}\" preserveAspectRatio=\"none\" href=\"data:{};base64,{}\"/>",
                    p.size[0],
                    p.size[1],
                    mime(&bytes),
                    b64(&bytes)
                ))
            })
            .collect();
        self.defs.extend(found);
    }

    fn bitmap(&mut self, p: &Value, picture: u16, d: &str, l: &Leaf) {
        let cx = &l.cx;
        let opacity = alpha_of(cx, 1.0);
        let Some(size) = self.movie.pictures.get(&picture).map(|p| p.size) else {
            return;
        };
        if opacity < UNSEEN {
            return;
        }
        let mut m: Matrix = array(&p["m"]).unwrap_or(IDENTITY);
        for v in m.iter_mut().take(4) {
            *v /= TWIPS;
        }
        // how long the picture's sides are on the stage
        let on_stage = times(&l.matrix, &m);
        let shown = self.pictures.entry(picture).or_insert([0.0; 2]);
        for (axis, side) in shown.iter_mut().enumerate() {
            let scale = on_stage[2 * axis].hypot(on_stage[2 * axis + 1]);
            *side = side.max(f64::from(size[axis]) * scale);
        }
        let id = self.id();
        let mut attributes = format!("opacity=\"{opacity:.3}\"");
        if (0..3).any(|i| cx[i] != 1.0 || cx[i + 4] != 0.0) {
            let row = |i: usize| {
                let mut r = [0.0; 5];
                r[i] = cx[i];
                r[4] = cx[i + 4] / 255.0;
                r.map(|v| format!("{v:.4}")).join(" ")
            };
            let _ = write!(
                self.defs,
                "<filter id=\"f{id}\" x=\"0\" y=\"0\" width=\"1\" height=\"1\" color-interpolation-filters=\"sRGB\"><feColorMatrix values=\"{} {} {} 0 0 0 1 0\"/></filter>",
                row(0),
                row(1),
                row(2)
            );
            let _ = write!(attributes, " filter=\"url(#f{id})\"");
        }
        let _ = write!(
            self.defs,
            "<clipPath id=\"c{id}\"><path clip-rule=\"evenodd\" d=\"{d}\"/></clipPath>"
        );
        // a tiled fill repeats the picture; a clipped one is the picture once
        if p["rep"] == true {
            let _ = write!(
                self.defs,
                "<pattern id=\"p{id}\" patternUnits=\"userSpaceOnUse\" width=\"{}\" height=\"{}\" patternTransform=\"{}\"><use href=\"#i{picture}\"/></pattern>",
                size[0],
                size[1],
                matrix_text(&m)
            );
            let _ = write!(
                self.body,
                "<path {attributes} fill=\"url(#p{id})\" d=\"{d}\"/>"
            );
        } else {
            let _ = write!(
                self.body,
                "<g clip-path=\"url(#c{id})\"><use href=\"#i{picture}\" {attributes} transform=\"{}\"/></g>",
                matrix_text(&m)
            );
        }
    }

    fn static_text(&mut self, ch: &Value, l: &Leaf) {
        let movie = self.movie;
        let own: Matrix = array(&ch["m"]).unwrap_or(IDENTITY);
        let _ = write!(self.body, "<g transform=\"{}\">", matrix_text(&own));
        for run in ch["r"].as_array().into_iter().flatten() {
            let Some(font) = small(&run["f"]).and_then(|f| movie.chars.get(&f)) else {
                continue;
            };
            let paint = self.flat("fill", colour(run["c"].as_str().unwrap_or("#000")), &l.cx);
            let scale = run["h"].as_f64().unwrap_or(0.0) / EM;
            for g in run["g"].as_array().into_iter().flatten() {
                let Some(d) = g[0].as_u64().and_then(|i| font["g"][i as usize].as_str()) else {
                    continue;
                };
                let (x, y) = (g[1].as_f64().unwrap_or(0.0), g[2].as_f64().unwrap_or(0.0));
                let _ = write!(
                    self.body,
                    "<path {paint} transform=\"translate({x} {y}) scale({scale:.6})\" d=\"{d}\"/>"
                );
            }
        }
        self.body.push_str("</g>");
    }

    /// The text an edit field holds as authored, in a plain font (what game code writes into it is not known).
    fn edit_text(&mut self, ch: &Value, l: &Leaf) {
        let words = plain_text(ch["txt"].as_str().unwrap_or(""));
        let Some(b) = array::<4>(&ch["b"]).filter(|_| !words.is_empty() && !placeholder(&words))
        else {
            return;
        };
        let size = ch["h"].as_f64().unwrap_or(12.0);
        let paint = self.flat("fill", colour(ch["c"].as_str().unwrap_or("#000")), &l.cx);
        let (x, anchor) = match ch["al"].as_u64() {
            Some(1) => (b[2], "end"),
            Some(2) => ((b[0] + b[2]) / 2.0, "middle"),
            _ => (b[0], "start"),
        };
        let _ = write!(
            self.body,
            "<text x=\"{x:.2}\" y=\"{:.2}\" text-anchor=\"{anchor}\" font-family=\"sans-serif\" font-size=\"{size}\" {paint}>{}</text>",
            b[1] + size,
            escape(&words)
        );
    }
}

/// A shape's or line's path data, moved by `ratio` for a morph.
fn path_of(p: &Value, ratio: f64) -> String {
    let d = p["d"].as_str().unwrap_or("");
    match p["d1"].as_str() {
        Some(end) => morph(d, end, ratio),
        None => d.to_string(),
    }
}

/// The still picture of `movie` over its background colour, the stage's size; `None` when nothing is drawn.
pub fn still_svg(movie: &Movie, picture: PictureOf) -> Option<String> {
    let [w, h] = movie.size;
    let nodes = Player::new(movie).still();
    let mut svg = Svg {
        movie,
        defs: String::new(),
        body: String::new(),
        pictures: BTreeMap::new(),
        next: 0,
    };
    svg.nodes(&nodes);
    svg.embed(picture);
    if svg.body.is_empty() || w <= 0.0 || h <= 0.0 {
        return None;
    }
    let ground = movie.bg.as_deref().map_or(String::new(), |c| {
        format!(
            "<rect width=\"{w}\" height=\"{h}\" fill=\"{}\"/>",
            escape(c)
        )
    });
    Some(format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{w}\" height=\"{h}\" viewBox=\"0 0 {w} {h}\"><defs>{}</defs>{ground}{}</svg>",
        svg.defs, svg.body
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gfx::Picture;
    use serde_json::json;

    fn movie(root: Vec<Value>, chars: Vec<(u16, Value)>) -> Movie {
        Movie {
            version: 10,
            size: [100.0, 50.0],
            fps: 30.0,
            bg: Some("#000000".into()),
            root,
            chars: chars.into_iter().collect(),
            pictures: BTreeMap::new(),
            exports: vec![],
            imports: vec![],
            imap: vec![],
            init: vec![],
            skipped: BTreeMap::new(),
            errors: 0,
            failed: BTreeMap::new(),
        }
    }

    fn square(colour: &str) -> Value {
        json!({"t": "shape", "b": [0, 0, 10, 10], "p": [{"c": colour, "d": "M0 0L10 0L10 10Z"}], "l": []})
    }

    fn place(depth: u16, ch: u16) -> Value {
        json!(["p", depth, ch, null, null, null, null, false, null, null, null, null])
    }

    fn move_alpha(depth: u16, alpha: f64) -> Value {
        json!([
            "p",
            depth,
            null,
            null,
            [1, 1, 1, alpha, 0, 0, 0, 0],
            null,
            null,
            true,
            null,
            null,
            null,
            null
        ])
    }

    fn no_picture(_: &str, _: [usize; 2]) -> Option<Vec<u8>> {
        None
    }

    #[test]
    fn a_still_picture_is_taken_where_most_shows() {
        // a sprite that fades in from nothing
        let sprite = json!({"t": "sprite", "n": 3, "f": [
            {"o": [place(1, 1), move_alpha(1, 0.0)]},
            {"o": [move_alpha(1, 0.5)]},
            {"o": [move_alpha(1, 1.0)], "a": [["stop"]]},
        ]});
        let m = movie(
            vec![json!({"o": [place(1, 2)]})],
            vec![(1, square("#ff0000")), (2, sprite)],
        );
        let svg = still_svg(&m, &no_picture).unwrap();
        assert!(
            svg.contains("fill=\"#ff0000\" fill-opacity=\"1.000\""),
            "{svg}"
        );
        assert!(svg.contains("viewBox=\"0 0 100 50\""));
    }

    #[test]
    fn a_stopped_timeline_holds_and_a_looping_one_keeps_its_objects() {
        let frames = [
            json!({"o": [place(1, 1)]}),
            json!({"o": [["r", 1]], "a": [["stop"]]}),
        ];
        let held = history(&frames, 5);
        assert!(held[4].is_empty());
        let looping = history(&frames[..1], 5);
        assert_eq!(looping[4][&1].born, 0);
    }

    #[test]
    fn a_bitmap_fill_embeds_its_picture_once() {
        let shape = json!({"t": "shape", "b": [0, 0, 10, 10], "l": [], "p": [{"bmp": 7, "m": [20, 0, 0, 20, 0, 0], "rep": false, "d": "M0 0L10 0L10 10Z"}]});
        let mut m = movie(
            vec![json!({"o": [place(1, 1), place(2, 1)]})],
            vec![(1, shape)],
        );
        m.pictures.insert(
            7,
            Picture {
                size: [10, 10],
                file: "a.tif".into(),
            },
        );
        // the shape places the picture at its own size, so no more than its 10 pixels a side show
        let svg = still_svg(&m, &|f, shown| {
            (f == "a.tif" && shown == [10, 10]).then(|| b"png".to_vec())
        })
        .unwrap();
        assert_eq!(svg.matches("data:image/png;base64,cG5n").count(), 1);
        assert_eq!(svg.matches("<use href=\"#i7\"").count(), 2);
        assert!(svg.contains("matrix(1.00000 0.00000 0.00000 1.00000 0.00 0.00)"));
    }

    #[test]
    fn a_picture_shown_small_or_not_at_all_says_so() {
        let shape = json!({"t": "shape", "b": [0, 0, 10, 10], "l": [], "p": [{"bmp": 7, "m": [20, 0, 0, 20, 0, 0], "rep": false, "d": "M0 0L10 0L10 10Z"}]});
        let halved = json!([
            "p",
            1,
            1,
            [0.5, 0, 0, 0.25, 0, 0],
            null,
            null,
            null,
            false,
            null,
            null,
            null,
            null
        ]);
        let mut m = movie(vec![json!({"o": [halved]})], vec![(1, shape)]);
        m.pictures.insert(
            7,
            Picture {
                size: [100, 80],
                file: "a.tif".into(),
            },
        );
        let svg = still_svg(&m, &|_, shown| {
            (shown == [50, 20]).then(|| b"RIFF".to_vec())
        })
        .unwrap();
        assert!(svg.contains("<image id=\"i7\" width=\"100\" height=\"80\""));
        assert!(svg.contains("data:image/webp;base64,"));
        m.root = vec![json!({"o": [place(1, 1), move_alpha(1, 0.0)]})];
        let hidden = still_svg(&m, &|_, _| Some(b"png".to_vec())).unwrap();
        assert!(!hidden.contains("data:"));
    }

    #[test]
    fn a_mask_cuts_what_lies_up_to_its_clip_depth() {
        let mask = json!(["p", 1, 1, null, null, null, 2, false, null, null, null, null]);
        let m = movie(
            vec![json!({"o": [mask, place(2, 2), place(3, 2)]})],
            vec![(1, square("#ffffff")), (2, square("#00ff00"))],
        );
        let svg = still_svg(&m, &no_picture).unwrap();
        assert_eq!(svg.matches("<g clip-path").count(), 1);
        assert_eq!(svg.matches("fill=\"#00ff00\"").count(), 2);
        assert!(!svg.contains("fill=\"#ffffff\""));
    }

    #[test]
    fn morph_paths_move_with_the_ratio() {
        assert_eq!(
            morph("M0 0L10 0Z", "M0 0L20 -4Z", 0.5),
            "M0.00 0.00 L15.00 -2.00 Z"
        );
    }

    #[test]
    fn texts_that_only_hold_a_place_are_told_apart() {
        for t in ["@a_key", "T12", "Tx3_Left"] {
            assert!(placeholder(t), "{t}");
        }
        assert!(!placeholder("Touch anywhere to begin"));
        assert!(!placeholder("Textiles"));
    }

    #[test]
    fn an_empty_movie_has_no_picture() {
        assert_eq!(still_svg(&movie(vec![], vec![]), &no_picture), None);
    }
}

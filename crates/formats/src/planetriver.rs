//! The rivers of a planet: the courses its definition holds, the channel they are given and what they do to the ground.
//!
//! Evidence (EMPIRICAL, live archive 2026-12; nothing here is traced from the engine):
//! * `riverParams.data[]` holds a course as nodes about a hundred metres apart, from the spring down: `position` (metres, the body's frame), `size`
//!   (grows downstream) and `flowSpeed`. The height of a node over the terrain radius agrees with the terrain rule of [`crate::planetheight`] to a
//!   median of about a metre, so a course lies on that ground. A course ends with a node of no height and no flow, which is not part of it.
//! * Not every body's courses are its own: one body's definition holds another's, with a terrain they miss by a median of over a kilometre. A course
//!   whose nodes miss the ground by a median of more than [`MAX_MISFIT_M`] is left out.
//! * `riverParams.starts[]` names the profile of a course; a start lies at the first node of its course.
//! * The river profile file of the game's libraries gives the channel: sections of a size range, each with widths, depths and banks. Which section
//!   a node takes, and how the width runs within it, are INFERRED: the first section with a water mesh and a gentle slope whose size range reaches
//!   the node's size (the largest past them all), its `minSize`..`maxSize` width run along the section's size range.
//!
//! The carved shape is INFERRED as well: the water lies `bankHeightAboveWater` under the ground along the course (never over it at the middle), the
//! bed falls from the water's edge by the profile's steepness to the channel's depth, a bank rises to the profile's height and width, and higher
//! ground beyond is cut back to a slope.

use std::collections::HashMap;

use serde_json::Value;

type V3 = [f64; 3];

/// The distance between the samples of a course, metres.
pub const SAMPLE_M: f64 = 8.0;
/// Samples each way that the water level is taken as the lowest of, and then the mean of, so that the detail of the ground does not ripple it.
const LEVEL_WINDOW: usize = 3;
/// The slope of the ground cut back beside a channel, and of a bank built up where the ground falls away (rise over run).
pub const WALL_SLOPE: f64 = 1.0;
const LEVEE_SLOPE: f64 = 0.6;
/// The reach of a segment's effect beyond its banks: this much, and this much more per metre of the cut at its middle, at most the last.
const REACH_MIN_M: f64 = 30.0;
const REACH_PER_CUT: f64 = 1.5;
const REACH_MAX_M: f64 = 250.0;
/// A ground sample this coarse widens a channel to hold at least this many of its steps, up to the widest half width.
const WIDEN_PER_STEP: f64 = 0.75;
const WIDEN_MAX_M: f64 = 40.0;
/// The side of a cell of the segment index, metres.
const CELL_M: f64 = 256.0;
/// The most the middle one of a course's nodes may be off the ground, metres.
pub const MAX_MISFIT_M: f64 = 100.0;
/// A start names the course whose first node is this near it.
const START_MATCH_M: f64 = 1000.0;
/// The steepest slope, degrees, a section may be for gentle ground.
const GENTLE_MAX_DEG: f64 = 30.0;

/// The channel a profile gives a node.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Channel {
    pub half_width: f64,
    pub depth: f64,
    pub bank_height: f64,
    pub bank_width: f64,
    pub steepness: f64,
}

impl Channel {
    /// The channel `t` of the way from `a` to `b`.
    fn between(a: &Channel, b: &Channel, t: f64) -> Channel {
        let at = |f: fn(&Channel) -> f64| lerp(f(a), f(b), t);
        Channel {
            half_width: at(|c| c.half_width),
            depth: at(|c| c.depth),
            bank_height: at(|c| c.bank_height),
            bank_width: at(|c| c.bank_width),
            steepness: at(|c| c.steepness),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Node {
    /// metres, the body's frame
    pub pos: V3,
    pub size: f64,
    pub speed: f64,
    pub channel: Channel,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Course {
    /// The water material, as the profile names it (no extension).
    pub material: String,
    /// The side of one repeat of the water's pictures, metres.
    pub tile_m: f64,
    pub nodes: Vec<Node>,
}

fn num(v: &Value) -> Option<f64> {
    v.as_f64().filter(|x| x.is_finite())
}

fn lerp(a: f64, b: f64, t: f64) -> f64 {
    a + (b - a) * t
}

/// The channel of a node of `size`, from the sections of the profile file.
pub fn channel_of(sections: &[Value], size: f64) -> Option<Channel> {
    let usable = |s: &&Value| {
        s["profile"]["buildWaterMesh"].as_bool() == Some(true)
            && num(&s["maxGradient"]).is_some_and(|g| g <= GENTLE_MAX_DEG)
    };
    let max_of = |s: &Value| num(&s["maxSize"]).unwrap_or(0.0);
    let section = sections
        .iter()
        .filter(usable)
        .find(|s| size <= max_of(s))
        .or_else(|| {
            sections
                .iter()
                .filter(usable)
                .rev()
                .max_by(|a, b| max_of(a).total_cmp(&max_of(b)))
        })?;
    let p = &section["profile"];
    let (lo, hi) = (num(&section["minSize"])?, max_of(section));
    let t = if hi > lo {
        ((size - lo) / (hi - lo)).clamp(0.0, 1.0)
    } else {
        1.0
    };
    let width = lerp(num(&p["minSize"])?, num(&p["maxSize"])?, t) * num(&p["baseWidthMultiplier"])?;
    let bank = &p["bankControls"];
    Some(Channel {
        half_width: width / 2.0,
        depth: num(&p["waterDepth"])?.max(width * num(&p["depthWidthRatio"])?),
        bank_height: num(&bank["bankHeightAboveWater"])?,
        bank_width: lerp(num(&bank["fBankMinWidth"])?, num(&bank["fBankMaxWidth"])?, t),
        steepness: num(&p["baseSteepness"])?.max(0.5),
    })
}

fn point(v: &Value) -> Option<V3> {
    let a = v.as_array()?;
    Some([num(a.first()?)?, num(a.get(1)?)?, num(a.get(2)?)?])
}

fn distance(a: V3, b: V3) -> f64 {
    let d = [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
    (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt()
}

/// The courses of a definition's `riverParams`, with the channels `profiles` (the parsed profile file) gives them.
pub fn courses(params: &Value, profiles: &Value) -> Vec<Course> {
    let empty = vec![];
    let sections = profiles["erosion"]["sectionParameters"]
        .as_array()
        .unwrap_or(&empty);
    let list = profiles["riverProfiles"].as_array().unwrap_or(&empty);
    let starts = params["starts"].as_array().unwrap_or(&empty);
    let data = params["data"].as_array().unwrap_or(&empty);
    data.iter()
        .filter_map(|entry| {
            let nodes: Vec<Node> = entry["value"]["nodes"]
                .as_array()?
                .iter()
                .filter(|n| {
                    num(&n["height"]).is_some_and(|h| h != 0.0)
                        || num(&n["flowSpeed"]).is_some_and(|s| s != 0.0)
                })
                .filter_map(|n| {
                    let size = num(&n["size"])?;
                    Some(Node {
                        pos: point(&n["position"])?,
                        size,
                        speed: num(&n["flowSpeed"]).unwrap_or(0.0),
                        channel: channel_of(sections, size)?,
                    })
                })
                .collect();
            let first = nodes.first()?.pos;
            let guid = starts
                .iter()
                .filter_map(|s| Some((distance(point(&s["startPos"])?, first), s)))
                .filter(|(d, _)| *d <= START_MATCH_M)
                .min_by(|a, b| a.0.total_cmp(&b.0))
                .and_then(|(_, s)| s["profileGUID"].as_str());
            let profile = list
                .iter()
                .find(|p| p["guid"].as_str() == guid)
                .or_else(|| list.first())?;
            Some(Course {
                material: profile["riverMaterial"].as_str()?.to_owned(),
                tile_m: num(&profile["tileSize"]).filter(|t| *t > 0.0)?,
                nodes,
            })
        })
        .filter(|c| c.nodes.len() > 1)
        .collect()
}

/// A point of a course as it lies on the ground.
#[derive(Debug, Clone, Copy)]
pub struct Sample {
    /// The unit direction of the point from the body's centre.
    pub dir: V3,
    /// The water's height over the terrain radius.
    pub level: f64,
    /// How far the ground at the middle stands over the water.
    pub cut: f64,
    pub speed: f64,
    /// The fall of the water per metre downstream.
    pub fall: f64,
    /// The distance from the spring, metres.
    pub along: f64,
    pub channel: Channel,
}

/// A course sampled, and which material it is drawn with.
#[derive(Debug, Clone)]
pub struct Reach {
    pub course: usize,
    pub samples: Vec<Sample>,
}

/// Every course of a body over its ground, indexed to carve it.
#[derive(Debug, Default)]
pub struct Rivers {
    radius: f64,
    pub courses: Vec<Course>,
    pub reaches: Vec<Reach>,
    /// (reach, first sample of the segment) by the cell the segment's effect reaches into.
    grid: HashMap<[i32; 3], Vec<(u32, u32)>>,
}

fn unit(a: V3) -> V3 {
    let l = (a[0] * a[0] + a[1] * a[1] + a[2] * a[2])
        .sqrt()
        .max(f64::MIN_POSITIVE);
    [a[0] / l, a[1] / l, a[2] / l]
}

fn cell(p: V3) -> [i32; 3] {
    p.map(|v| (v / CELL_M).floor() as i32)
}

/// The lowest and then the mean of each value's neighbours.
fn smoothed(v: &[f64]) -> Vec<f64> {
    let window =
        |i: usize| i.saturating_sub(LEVEL_WINDOW)..(i + LEVEL_WINDOW + 1).min(v.len());
    let lows: Vec<f64> = (0..v.len())
        .map(|i| v[window(i)].iter().copied().fold(f64::INFINITY, f64::min))
        .collect();
    (0..v.len())
        .map(|i| {
            let w = &lows[window(i)];
            w.iter().sum::<f64>() / w.len() as f64
        })
        .collect()
}

/// Whether the nodes of a course lie on this ground.
fn fits(course: &Course, radius: f64, ground: &impl Fn(V3) -> f64) -> bool {
    let mut off: Vec<f64> = course
        .nodes
        .iter()
        .map(|n| (ground(unit(n.pos)) - (distance(n.pos, [0.0; 3]) - radius)).abs())
        .collect();
    off.sort_by(f64::total_cmp);
    off.get(off.len() / 2).is_some_and(|m| *m <= MAX_MISFIT_M)
}

fn sample_course(course: &Course, radius: f64, ground: &impl Fn(V3) -> f64) -> Vec<Sample> {
    let mut out: Vec<Sample> = vec![];
    let mut levels = vec![];
    let mut grounds = vec![];
    let mut along = 0.0;
    for (i, pair) in course.nodes.windows(2).enumerate() {
        let (a, b) = (&pair[0], &pair[1]);
        let length = distance(a.pos, b.pos);
        let steps = (length / SAMPLE_M).ceil().max(1.0) as usize;
        let last = i + 2 == course.nodes.len();
        for k in 0..steps + usize::from(last) {
            let t = k as f64 / steps as f64;
            let pos = [0, 1, 2].map(|c| lerp(a.pos[c], b.pos[c], t));
            let dir = unit(pos);
            let node_height = lerp(
                distance(a.pos, [0.0; 3]) - radius,
                distance(b.pos, [0.0; 3]) - radius,
                t,
            );
            let under = ground(dir);
            let channel = Channel::between(&a.channel, &b.channel, t);
            levels.push(node_height.min(under) - channel.bank_height);
            grounds.push(under);
            out.push(Sample {
                dir,
                level: 0.0,
                cut: 0.0,
                speed: lerp(a.speed, b.speed, t),
                fall: 0.0,
                along: along + length * t,
                channel,
            });
        }
        along += length;
    }
    let levels = smoothed(&levels);
    for (s, (level, under)) in out.iter_mut().zip(levels.into_iter().zip(grounds)) {
        s.level = level;
        s.cut = (under - level).max(0.0);
    }
    for i in 0..out.len().saturating_sub(1) {
        let run = (out[i + 1].along - out[i].along).max(SAMPLE_M / 2.0);
        out[i].fall = ((out[i].level - out[i + 1].level) / run).max(0.0);
    }
    out
}

/// The ground `from` metres off the middle of a channel, where the plain ground is `h` and the water `level`; `widen` is the least half width.
fn carved(channel: &Channel, level: f64, from: f64, h: f64, widen: f64) -> f64 {
    let half = channel.half_width.max(widen);
    let bank = level + channel.bank_height;
    if from <= half {
        let u = from / half;
        return level - channel.depth * (1.0 - u.powf(2.0 * channel.steepness));
    }
    let edge = half + channel.bank_width;
    if from <= edge {
        return lerp(level, bank, (from - half) / channel.bank_width.max(f64::MIN_POSITIVE));
    }
    let over = from - edge;
    h.min(bank + over * WALL_SLOPE)
        .max(bank - over * LEVEE_SLOPE)
}

impl Rivers {
    /// `ground` is the plain height of the terrain over the terrain radius at a unit direction.
    pub fn new(courses: Vec<Course>, radius: f64, ground: impl Fn(V3) -> f64) -> Rivers {
        let mut courses = courses;
        courses.retain(|c| fits(c, radius, &ground));
        let reaches: Vec<Reach> = courses
            .iter()
            .enumerate()
            .map(|(course, c)| Reach {
                course,
                samples: sample_course(c, radius, &ground),
            })
            .collect();
        let mut grid: HashMap<[i32; 3], Vec<(u32, u32)>> = HashMap::new();
        for (r, reach) in reaches.iter().enumerate() {
            for (i, pair) in reach.samples.windows(2).enumerate() {
                let (a, b) = (&pair[0], &pair[1]);
                let channel = &a.channel;
                let span = channel.half_width.max(WIDEN_MAX_M)
                    + channel.bank_width
                    + (REACH_MIN_M + REACH_PER_CUT * a.cut.max(b.cut)).min(REACH_MAX_M);
                let lo = cell([0, 1, 2].map(|k| a.dir[k].min(b.dir[k]) * radius - span));
                let hi = cell([0, 1, 2].map(|k| a.dir[k].max(b.dir[k]) * radius + span));
                for x in lo[0]..=hi[0] {
                    for y in lo[1]..=hi[1] {
                        for z in lo[2]..=hi[2] {
                            grid.entry([x, y, z])
                                .or_default()
                                .push((r as u32, i as u32));
                        }
                    }
                }
            }
        }
        Rivers {
            radius,
            courses,
            reaches,
            grid,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.reaches.is_empty()
    }

    /// The channel nearest to the unit direction `d` (by the distance to its edge): that distance, the distance to its middle, the water's
    /// level and the channel there. `None` where no course reaches.
    fn nearest(&self, d: V3) -> Option<(f64, f64, f64, Channel)> {
        let p = d.map(|v| v * self.radius);
        let mut best: Option<(f64, f64, f64, Channel)> = None;
        for &(r, i) in self.grid.get(&cell(p))? {
            let samples = &self.reaches[r as usize].samples;
            let (a, b) = (&samples[i as usize], &samples[i as usize + 1]);
            let (pa, pb) = (a.dir.map(|v| v * self.radius), b.dir.map(|v| v * self.radius));
            let ab = [0, 1, 2].map(|k| pb[k] - pa[k]);
            let ap = [0, 1, 2].map(|k| p[k] - pa[k]);
            let len2 = ab.iter().map(|v| v * v).sum::<f64>().max(f64::MIN_POSITIVE);
            let t = (ap.iter().zip(ab).map(|(x, y)| x * y).sum::<f64>() / len2).clamp(0.0, 1.0);
            let from = distance(p, [0, 1, 2].map(|k| pa[k] + ab[k] * t));
            let off = from - lerp(a.channel.half_width, b.channel.half_width, t);
            if best.is_none_or(|x| off < x.0) {
                let channel = Channel::between(&a.channel, &b.channel, t);
                best = Some((off, from, lerp(a.level, b.level, t), channel));
            }
        }
        best
    }

    /// Whether the unit direction `d` lies in a river's water or on its banks.
    pub fn wet(&self, d: V3) -> bool {
        self.nearest(d)
            .is_some_and(|(off, _, _, channel)| off <= channel.bank_width)
    }

    /// The terrain height at the unit direction `d` where the plain height is `h`; `step` is the metres between the samples of the grid asking.
    pub fn carve(&self, d: V3, h: f64, step: f64) -> f64 {
        let widen = (step * WIDEN_PER_STEP).min(WIDEN_MAX_M);
        self.nearest(d).map_or(h, |(_, from, level, channel)| {
            carved(&channel, level, from, h, widen)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn profiles() -> Value {
        let section = |min: f64, max: f64, lo: f64, hi: f64| {
            json!({"minSize": min, "maxSize": max, "maxGradient": 30.0, "profile": {
                "buildWaterMesh": true, "minSize": lo, "maxSize": hi, "baseWidthMultiplier": 1.0, "waterDepth": 1.0, "depthWidthRatio": 0.1,
                "baseSteepness": 1.0, "bankControls": {"bankHeightAboveWater": 0.5, "fBankMinWidth": 2.0, "fBankMaxWidth": 4.0}}})
        };
        json!({"erosion": {"sectionParameters": [section(0.0, 10.0, 4.0, 8.0), section(10.0, 80.0, 20.0, 40.0)]},
               "riverProfiles": [{"guid": "a", "riverMaterial": "m/a", "tileSize": 30.0}, {"guid": "b", "riverMaterial": "m/b", "tileSize": 25.0}]})
    }

    #[test]
    fn a_channel_takes_the_section_of_its_size() {
        let p = profiles();
        let sections = p["erosion"]["sectionParameters"].as_array().unwrap();
        let small = channel_of(sections, 5.0).unwrap();
        assert_eq!((small.half_width, small.depth, small.bank_width), (3.0, 1.0, 3.0));
        let past = channel_of(sections, 500.0).unwrap();
        assert_eq!((past.half_width, past.depth), (20.0, 4.0));
        assert!(channel_of(&[], 5.0).is_none());
    }

    #[test]
    fn a_course_takes_the_profile_of_its_start_and_drops_its_end_marker() {
        let at = |y: f64, h: f64, speed: f64| json!({"position": [1000.0, y, 0.0], "size": 5.0, "flowSpeed": speed, "height": h});
        let params = json!({"starts": [{"startPos": [1001.0, 0.0, 0.0], "profileGUID": "b"}],
            "data": [{"value": {"nodes": [at(0.0, 3.0, 1.0), at(100.0, 2.0, 1.0), at(100.0, 0.0, 0.0)]}}]});
        let c = courses(&params, &profiles());
        assert_eq!(c.len(), 1);
        assert_eq!((c[0].material.as_str(), c[0].nodes.len()), ("m/b", 2));
        assert!(courses(&json!({}), &profiles()).is_empty());
    }

    #[test]
    fn a_river_lies_in_a_channel_under_the_ground() {
        let r = 100_000.0;
        let node = |y: f64| Node {
            pos: [r + 10.0, y, 0.0],
            size: 5.0,
            speed: 1.0,
            channel: Channel { half_width: 5.0, depth: 2.0, bank_height: 0.5, bank_width: 2.0, steepness: 1.0 },
        };
        let course = Course { material: "m".into(), tile_m: 30.0, nodes: vec![node(0.0), node(200.0)] };
        assert!(Rivers::new(vec![course.clone()], r, |_| 10.0 + MAX_MISFIT_M * 2.0).is_empty());
        let rivers = Rivers::new(vec![course], r, |_| 10.0);
        let at = |x: f64, h: f64| rivers.carve(unit([r, 100.0, x]), h, 0.0);
        let level = 9.5;
        assert!((at(0.0, 10.0) - (level - 2.0)).abs() < 0.05);
        assert!((at(5.0, 10.0) - level).abs() < 0.05);
        assert!((at(7.0, 10.0) - 10.0).abs() < 0.05);
        // higher ground beside is cut to a slope, lower ground is banked up and left alone further off
        assert!((at(17.0, 100.0) - 20.0).abs() < 0.05);
        assert!((at(9.0, 0.0) - 8.8).abs() < 0.05);
        assert_eq!(at(25.0, 0.0), 0.0);
        assert_eq!(at(5000.0, 3.0), 3.0);
        assert!(rivers.wet(unit([r, 100.0, 6.0])) && !rivers.wet(unit([r, 100.0, 20.0])));
    }
}

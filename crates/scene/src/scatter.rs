//! The rocks and plants scattered over a planet's or a moon's ground: the `.opr` brush items the body's `.ale` picks by climate.
//!
//! The rule follows the engine's CPU brush path as traced from the game: per candidate point the climate picks an object preset
//! (`objectPresetLUT`, with the substitution of the brush painted there, `brushIDLUT`), the preset's groups are tried in a rotated
//! order with one roll each against their percent `probability`, the elevation window, the spawn-mask band of the class tiles and
//! the bedrock gate; the first that passes spawns its brush items, each `nNumInstances` times with its own slope gate, offsets,
//! scale, turn and lean.
//!
//! NOT the game's: the candidate lattice is a jittered square grid on a cube face (the engine uses its own point patterns and
//! per-point seeds, which were not recovered, so no object is where the game has that very one); an item of spawn level `L` is taken
//! from the lattice of spacing `4.5 * 2^L` m (the engine gates levels by the spawn cell's level of detail; this spacing is INFERRED);
//! the order of the climate axes of the tables (as the ground layers: row G, column R; INFERRED); the slope measured as
//! `1 - normal . up`; ground cover (`GroundCoverProperties`, grass and pebbles: a GPU pass whose rule is not known) is left out.

use std::collections::HashMap;

use p4k::P4k;
use p4k_formats::planetheight::{planet_uv, tangent_frame, HeightField};
use serde_json::Value;

use crate::objectpreset::{self, Brush, ObjectPreset, ObjectPresetGroup};
use crate::planet::{self, BodyFiles};
use crate::planetsurface as ps;
use crate::textures::{level_rgba, DdsTexture};

/// The spacing of the candidate points of level 0, metres.
pub const SPACING_M: f64 = 4.5;
/// The highest spawn level looked for.
pub const MAX_LEVEL: u32 = 4;
const MASK_FOLDER: &str = "Data/Textures/planets/terrain/";
const MASK_KEY: &str = "ObjectPresetSpawnMask";
const PRESET_SUFFIX: &str = ".opr";
/// The widest climate map read.
const CLIMATE_SIDE: usize = 2048;
/// The multiplier and increment of the engine's per-point generator.
const LCG_MUL: u64 = 0x343fd;
const LCG_ADD: u64 = 0x269ec3;
const LCG_SHIFT: u32 = 16;
const U32_SPAN: f64 = 4_294_967_296.0;
const PERCENT: f64 = 100.0;
const BYTE: f64 = 255.0;
/// The engine lets an item on ground up to twice its `fMaxSlope`.
const SLOPE_SLACK: f64 = 2.0;
/// How near a terrace step an item must be, metres.
const TERRACE_NEAR_M: f64 = 10.0;
/// The faces of the cube the lattice lies on: the axis and its sign.
const FACES: [(usize, f64); 6] = [(0, 1.0), (0, -1.0), (1, 1.0), (1, -1.0), (2, 1.0), (2, -1.0)];
/// A face is looked at when the middle of the disc is this close to it (the cosine to its axis).
const FACE_REACH: f64 = 0.4;
/// A turn of a quarter, for `b90DegreesRandomRotation`.
const QUARTER_TURN_DEG: f64 = 90.0;

/// What the ground is at a point: its height above the terrain radius and its unit normal (body frame).
#[derive(Debug, Clone, Copy)]
pub struct Probe {
    pub height: f64,
    pub normal: [f64; 3],
}

/// One object placed.
#[derive(Debug, Clone)]
pub struct Spawn {
    /// The model's path as the preset writes it.
    pub path: String,
    /// Where its origin is, in the body's frame, metres from the centre.
    pub at: [f64; 3],
    /// Its own x, y and z axes in the body's frame, scaled.
    pub axes: [[f64; 3]; 3],
}

/// The entries of one brush's `blendedObjectPresets`: the preset indices with their weights.
type Blend = Vec<Vec<(u8, f64)>>;

/// Everything the scatter of one body needs.
pub struct Scatter {
    /// The climate map: width, height, two bytes (R, G) a texel.
    climate: (usize, usize, Vec<u8>),
    preset_lut: Vec<u8>,
    brush_lut: Vec<u8>,
    brushes: Vec<Blend>,
    /// The presets by their index in `uniqueObjectPresetsGUIDs`.
    presets: Vec<Option<ObjectPreset>>,
    /// The spawn mask of each class: its side and bytes.
    masks: Vec<Option<(usize, Vec<u8>)>>,
    bedrock_cutoff: f64,
    seed: u64,
}

fn lut_bytes(v: &Value) -> Option<Vec<u8>> {
    let flat: Vec<u8> = v.as_array()?.iter().flat_map(|r| r.as_array().into_iter().flatten()).map(|c| c.as_u64().unwrap_or(0).min(u64::from(u8::MAX)) as u8).collect();
    (flat.len() == ps::LUT_SIDE * ps::LUT_SIDE).then_some(flat)
}

fn blends(def: &Value) -> Vec<Blend> {
    let list = def["data"]["General"]["brushes"].as_array();
    list.into_iter()
        .flatten()
        .map(|brush| {
            let entries = brush["surfaceBrush"]["blendedObjectPresets"].as_array();
            entries
                .into_iter()
                .flatten()
                .map(|e| {
                    let weighted = e["weightedObjectPresets"].as_array();
                    weighted.into_iter().flatten().filter_map(|w| Some((u8::try_from(w["objectPresetIndex"].as_u64()?).ok()?, w["probability"].as_f64().unwrap_or(0.0)))).collect()
                })
                .collect()
        })
        .collect()
}

/// The mask of a class: its `.r8` file, square.
fn mask_of(p4k: &P4k, eco: &ps::Eco) -> Option<(usize, Vec<u8>)> {
    let (_, file) = eco.textures.iter().find(|(k, _)| k == MASK_KEY)?;
    let path = format!("{MASK_FOLDER}{}", file.replace('\\', "/"));
    let suffix = &path[path.rfind('.')?..];
    let bytes = p4k.read(p4k.find_path(&path, suffix)?).ok()?;
    let side = (bytes.len() as f64).sqrt().round() as usize;
    (side > 0 && side * side == bytes.len()).then_some((side, bytes))
}

/// The scatter of a body, or None when its definition lacks a table or the climate map. `ecos` as in `planetsurface::class_slots`.
pub fn load(p4k: &P4k, files: &BodyFiles, def: &Value, ecos: &HashMap<String, ps::Eco>) -> Option<Scatter> {
    let preset_lut = lut_bytes(&def["data"]["objectPresetLUT"])?;
    let brush_lut = lut_bytes(&def["data"]["brushIDLUT"])?;
    let maps = planet::resolve_maps(p4k, def, files);
    let tex = DdsTexture::new(p4k, p4k.get(maps["clim"].as_str()?)?, false).ok()?;
    let (_, w, h, px) = level_rgba(&tex, CLIMATE_SIDE)?;
    let climate = px.as_chunks::<4>().0.iter().flat_map(|c| [c[0], c[1]]).collect();
    let mut by_guid: HashMap<String, ObjectPreset> =
        objectpreset::index_bytes(p4k.find(PRESET_SUFFIX, &[PRESET_SUFFIX]).filter_map(|e| p4k.read(e).ok().map(|d| (e.name.to_string(), d))));
    let guids = def["data"]["General"]["uniqueObjectPresetsGUIDs"].as_array()?;
    let presets = guids.iter().map(|g| g.as_str().and_then(|g| by_guid.remove(&g.to_lowercase()))).collect();
    let (slots, _) = ps::class_slots(def, ecos);
    let masks = slots.iter().map(|s| s.eco.and_then(|e| mask_of(p4k, e))).collect();
    let seed = files.id.bytes().fold(0u64, |h, b| mix(h ^ u64::from(b)));
    Some(Scatter {
        climate: (w, h, climate),
        preset_lut,
        brush_lut,
        brushes: blends(def),
        presets,
        masks,
        bedrock_cutoff: ps::bedrock_slope_cutoff(def).unwrap_or(f64::INFINITY),
        seed,
    })
}

/// The constants of splitmix64.
const MIX_GAMMA: u64 = 0x9E37_79B9_7F4A_7C15;
const MIX_MUL: [u64; 2] = [0xBF58_476D_1CE4_E5B9, 0x94D0_49BB_1331_11EB];
const MIX_SHIFT: [u32; 3] = [30, 27, 31];

/// splitmix64's finish, to make a point's seed from its whole numbers.
fn mix(v: u64) -> u64 {
    let mut z = v.wrapping_add(MIX_GAMMA);
    z = (z ^ (z >> MIX_SHIFT[0])).wrapping_mul(MIX_MUL[0]);
    z = (z ^ (z >> MIX_SHIFT[1])).wrapping_mul(MIX_MUL[1]);
    z ^ (z >> MIX_SHIFT[2])
}

struct Rng(u64);

impl Rng {
    /// 0 up to but not 1.
    fn next(&mut self) -> f64 {
        self.0 = self.0.wrapping_mul(LCG_MUL).wrapping_add(LCG_ADD);
        f64::from((self.0 >> LCG_SHIFT) as u32) / U32_SPAN
    }

    fn between(&mut self, lo: f32, hi: f32) -> f64 {
        f64::from(lo) + f64::from(hi - lo) * self.next()
    }

    /// The engine's offset along one tangent axis: at least `lo` to either side, at most `hi`.
    fn offset(&mut self, lo: f32, hi: f32) -> f64 {
        let x = self.next() * 2.0 - 1.0;
        x.signum() * f64::from(lo) + f64::from(hi - lo) * x
    }
}

fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn unit(a: [f64; 3]) -> [f64; 3] {
    let l = dot(a, a).sqrt().max(f64::MIN_POSITIVE);
    [a[0] / l, a[1] / l, a[2] / l]
}

fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

/// The candidate points of `level` within `reach` metres of the unit direction `centre` on a body of radius `radius`: each with
/// its direction and seed. A point is the same whatever the disc it is asked for in.
pub fn lattice(seed: u64, radius: f64, centre: [f64; 3], reach: f64, level: u32) -> Vec<([f64; 3], u64)> {
    let step = SPACING_M * f64::from(1u32 << level);
    let mut out = vec![];
    for (face, &(axis, sign)) in FACES.iter().enumerate() {
        let major = centre[axis] * sign;
        if major < FACE_REACH {
            continue;
        }
        let (a, b) = ((axis + 1) % 3, (axis + 2) % 3);
        let (s, t) = (centre[a] / major, centre[b] / major);
        // a metre of the face is less than a metre of the ground away from its middle
        let grow = 1.0 + s * s + t * t;
        let span = reach * grow;
        let cell = |v: f64| (v / step).floor() as i64;
        for j in cell(t * radius - span)..=cell(t * radius + span) {
            for i in cell(s * radius - span)..=cell(s * radius + span) {
                let key = [face as u64, u64::from(level), i as u64, j as u64].iter().fold(seed, |h, &v| mix(h ^ v));
                let mut rng = Rng(key);
                let (x, y) = ((i as f64 + rng.next()) * step / radius, (j as f64 + rng.next()) * step / radius);
                if x.abs() > 1.0 || y.abs() > 1.0 {
                    continue;
                }
                let mut p = [0.0; 3];
                (p[axis], p[a], p[b]) = (sign, x, y);
                let d = unit(p);
                let apart = [0, 1, 2].map(|k| (d[k] - centre[k]) * radius);
                if dot(apart, apart) <= reach * reach {
                    out.push((d, rng.0));
                }
            }
        }
    }
    out
}

/// The first group from a rotated start that passes its roll and its gates.
fn pick_group<'a>(groups: &'a [ObjectPresetGroup], height: f64, mask: f64, bedrock: bool, rng: &mut dyn FnMut() -> f64) -> Option<&'a ObjectPresetGroup> {
    if groups.is_empty() {
        return None;
    }
    let start = (rng() * groups.len() as f64) as usize;
    (0..groups.len()).map(|k| &groups[(start + k) % groups.len()]).find(|g| {
        rng() * PERCENT < f64::from(g.probability)
            && height >= f64::from(g.min_elevation)
            && height <= f64::from(g.max_elevation)
            && in_band(mask, g.min_spawn_mask, g.max_spawn_mask)
            && (!g.bedrock_only || bedrock)
    })
}

/// The mask is a band filter on bytes.
fn in_band(mask: f64, lo: f32, hi: f32) -> bool {
    let byte = mask.round();
    byte >= (BYTE * f64::from(lo)).floor() && byte <= (BYTE * f64::from(hi)).floor()
}

/// Whether an item may stand on ground of this slope (`1 - normal . up`) and height.
fn item_passes(b: &Brush, slope: f64, height: f64, mask: f64) -> bool {
    let step = f64::from(b.terrace_step);
    slope >= f64::from(b.min_slope)
        && slope <= SLOPE_SLACK * f64::from(b.max_slope)
        && (step <= 0.0 || (height - (height / step).round() * step).abs() <= TERRACE_NEAR_M)
        && in_band(mask, b.min_spawn_mask, b.max_spawn_mask)
}

/// The axes of an object that stands on ground of `normal` under the planet's up `up`, turned by `yaw` radians and scaled.
fn axes(b: &Brush, up: [f64; 3], normal: [f64; 3], yaw: f64, scale: f64) -> [[f64; 3]; 3] {
    let k = f64::from((1.0 - b.align_to_slope) * b.align_to_normal).clamp(0.0, 1.0);
    let z = unit([0, 1, 2].map(|i| up[i] * (1.0 - k) + normal[i] * k));
    let (east, _) = tangent_frame(up);
    let lean = dot(east, z);
    let x = unit([0, 1, 2].map(|i| east[i] - z[i] * lean));
    let y = cross(z, x);
    let (s, c) = yaw.sin_cos();
    [[0, 1, 2].map(|i| (x[i] * c + y[i] * s) * scale), [0, 1, 2].map(|i| (y[i] * c - x[i] * s) * scale), z.map(|v| v * scale)]
}

impl Scatter {
    /// The preset index at a unit direction: the table's value, with the painted brush's substitution (`pick` in 0..1).
    fn preset_index(&self, d: [f64; 3], pick: f64) -> u8 {
        let (w, h, px) = &self.climate;
        let (u, v) = planet_uv(d);
        let (x, y) = ((u * *w as f64) as usize % (*w).max(1), ((v * *h as f64) as usize).min(h.saturating_sub(1)));
        let t = (y * *w + x) * 2;
        let at = (px[t + 1] as usize >> 1) * ps::LUT_SIDE + (px[t] as usize >> 1);
        let value = self.preset_lut[at];
        let entry = self.brushes.get(self.brush_lut[at] as usize).and_then(|b| b.iter().find(|e| e.first().is_some_and(|f| f.0 == value)));
        let Some(entry) = entry else { return value };
        let mut left = pick * entry.iter().map(|e| e.1).sum::<f64>();
        for &(index, weight) in entry {
            left -= weight;
            if left < 0.0 {
                return index;
            }
        }
        value
    }

    /// The spawn-mask value (0 to 255) at a unit direction: a class without a mask passes every band from 0.
    fn mask(&self, field: &HeightField, d: [f64; 3]) -> f64 {
        let (u, v) = planet_uv(d);
        field.blend_tiles(d, u, v, |class, x, y| match self.masks.get(class).and_then(Option::as_ref) {
            Some((side, bytes)) => {
                let texel = |c: f64| ((c.rem_euclid(1.0) * *side as f64) as usize).min(side - 1);
                f64::from(bytes[texel(y) * side + texel(x)])
            }
            None => 0.0,
        })
    }

    /// Adds what the candidate points of `level` within `reach` metres of `centre` spawn. `probe` gives the ground at a direction;
    /// `keep` leaves points out (built-over ground).
    #[allow(clippy::too_many_arguments)]
    pub fn spawn(&self, field: &HeightField, radius: f64, centre: [f64; 3], reach: f64, level: u32, probe: &dyn Fn([f64; 3]) -> Probe, keep: &dyn Fn([f64; 3]) -> bool, out: &mut Vec<Spawn>) {
        for (d, seed) in lattice(self.seed, radius, centre, reach, level) {
            if !keep(d) {
                continue;
            }
            let mut rng = Rng(seed);
            let index = self.preset_index(d, rng.next());
            let Some(preset) = self.presets.get(index as usize).and_then(Option::as_ref) else { continue };
            // nothing of this level anywhere in the preset: the ground need not be read
            if !preset.groups.iter().any(|g| g.brush.iter().any(|b| b.mip_level == level)) {
                continue;
            }
            let ground = probe(d);
            let mask = self.mask(field, d);
            let bedrock = 1.0 - dot(ground.normal, d) > self.bedrock_cutoff;
            let Some(group) = pick_group(&preset.groups, ground.height, mask, bedrock, &mut || rng.next()) else { continue };
            let (east, north) = tangent_frame(d);
            for b in group.brush.iter().filter(|b| b.mip_level == level) {
                for _ in 0..b.instances {
                    let (x, y) = (rng.offset(b.random_offset_min, b.random_offset_max), rng.offset(b.random_offset_min, b.random_offset_max));
                    let lift = rng.between(b.random_z_offset_min, b.random_z_offset_max);
                    let scale = rng.between(b.min_scale, b.max_scale);
                    let turn = rng.next();
                    let yaw = if b.random_90 {
                        (turn * 4.0).floor() * QUARTER_TURN_DEG
                    } else {
                        turn * f64::from(b.rotation_range)
                    };
                    let at = unit([0, 1, 2].map(|i| d[i] * radius + east[i] * x + north[i] * y));
                    if !keep(at) {
                        continue;
                    }
                    let ground = probe(at);
                    if !item_passes(b, 1.0 - dot(ground.normal, at), ground.height, mask) {
                        continue;
                    }
                    let r = radius + ground.height + lift;
                    out.push(Spawn { path: b.path.clone(), at: at.map(|v| v * r), axes: axes(b, at, ground.normal, yaw.to_radians(), scale) });
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn group(probability: f64, bedrock: bool) -> Value {
        json!({"name": format!("p{probability}"), "probability": probability, "Advanced Properties": {"bBedrockOnly": bedrock, "fMaxSpawnMask": 0.5}})
    }

    fn preset(groups: Vec<Value>) -> ObjectPreset {
        let v = json!({"GUID": "aa", "name": "p", "ObjectPresetGroups": groups});
        objectpreset::parse_opr(v.to_string().as_bytes()).unwrap()
    }

    #[test]
    fn a_point_is_the_same_in_any_disc_that_holds_it() {
        let c = unit([1.0, 0.3, 0.2]);
        let small = lattice(7, 300_000.0, c, 30.0, 0);
        let large = lattice(7, 300_000.0, c, 90.0, 0);
        assert!(!small.is_empty());
        assert!(small.iter().all(|p| large.contains(p)));
        // about one point to a spacing squared
        let want = std::f64::consts::PI * 90.0 * 90.0 / (SPACING_M * SPACING_M);
        assert!((large.len() as f64 / want - 1.0).abs() < 0.5, "{}", large.len());
        assert!(lattice(7, 300_000.0, c, 90.0, 1).len() < large.len() / 2);
    }

    #[test]
    fn the_first_passing_group_spawns_and_the_gates_hold() {
        let p = preset(vec![group(0.0, false), group(100.0, true)]);
        let mut roll = || 0.25;
        assert_eq!(pick_group(&p.groups, 10.0, 0.0, true, &mut roll).map(|g| g.name.as_str()), Some("p100"));
        assert!(pick_group(&p.groups, 10.0, 0.0, false, &mut roll).is_none(), "bedrock only");
        assert!(pick_group(&p.groups, 10.0, 200.0, true, &mut roll).is_none(), "outside the mask band");
        assert!(pick_group(&[], 0.0, 0.0, true, &mut roll).is_none());
    }

    #[test]
    fn an_offset_keeps_its_least_distance_and_an_item_its_slope() {
        let mut rng = Rng(mix(1));
        for _ in 0..200 {
            let x = rng.offset(5.0, 10.0).abs();
            assert!((5.0..=10.0).contains(&x), "{x}");
        }
        let p = preset(vec![json!({"BrushProperties": [{"sPath": "a.cgf", "fMinSlope": 0.1, "fMaxSlope": 0.2, "nTerraceStep": 100}]})]);
        let b = &p.groups[0].brush[0];
        assert!(item_passes(b, 0.35, 101.0, 0.0));
        assert!(!item_passes(b, 0.45, 101.0, 0.0), "over twice the maximum");
        assert!(!item_passes(b, 0.05, 101.0, 0.0));
        assert!(!item_passes(b, 0.3, 150.0, 0.0), "between terraces");
    }

    #[test]
    fn an_object_stands_on_the_planet_up_unless_it_leans_to_the_ground() {
        let up = [0.0, 0.0, 1.0];
        let normal = unit([1.0, 0.0, 1.0]);
        let brush = |coef: f64| preset(vec![json!({"BrushProperties": [{"sPath": "a.cgf", "fAlignToNormalCoefficient": coef}]})]).groups[0].brush[0].clone();
        let a = axes(&brush(0.0), up, normal, 0.0, 2.0);
        assert!((a[2][2] - 2.0).abs() < 1e-9);
        let a = axes(&brush(1.0), up, normal, 1.0, 1.0);
        assert!((dot(a[2], normal) - 1.0).abs() < 1e-9);
        assert!(dot(a[0], a[1]).abs() < 1e-9 && dot(a[0], a[2]).abs() < 1e-9);
    }

    #[test]
    fn the_brush_blends_are_read() {
        let d = json!({"data": {"General": {"brushes": [{"surfaceBrush": {"blendedObjectPresets": [{"weightedObjectPresets": [{"objectPresetIndex": 36, "probability": 100}, {"objectPresetIndex": 18, "probability": 50}]}]}}]}}});
        assert_eq!(blends(&d), vec![vec![vec![(36, 100.0), (18, 50.0)]]]);
    }
}

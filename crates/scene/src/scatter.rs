//! The rocks and plants scattered over a planet's or a moon's ground: the `.opr` brush items the body's `.ale` picks by climate.
//!
//! The rule follows the engine's CPU brush path as traced from the game: per candidate point the climate picks an object preset
//! (`objectPresetLUT`, with the substitution of the brush painted there, `brushIDLUT`), the preset's groups are tried in a rotated
//! order with one roll each against their percent `probability`, the elevation window, the spawn-mask band of the class tiles and
//! the bedrock gate; the first that passes spawns its brush items, each `nNumInstances` times with its own slope gate, offsets,
//! scale, turn and lean.
//!
//! The climate a table is read at is moved by the ecosystem's climate texture, as the engine's ground shader moves it (the size
//! of the move is INFERRED).
//!
//! NOT the game's: the candidate lattice is a jittered square grid on a cube face (the engine uses its own point patterns and
//! per-point seeds, which were not recovered, so no object is where the game has that very one); an item of spawn level `L` is taken
//! from the lattice of spacing `4.5 * 2^L` m (the engine gates levels by the spawn cell's level of detail; this spacing is INFERRED),
//! level `WIDE_LEVEL` from one of `WIDE_SPACING_M` (MEASURED from the models, see there). No file of the archive gives the size of a
//! level's cell: the presets hold only the level of each item, a planet's definition only `fSpawnAreaLengthMultiplier` and
//! `bUseVertexDerivedSpawnPointDensity` (both other than 1 and false only on ArcCorp, and not applied here), and the CVar group of
//! the planet scatter only memory bins and LOD and screen size ratios;
//! the order of the climate axes of the tables (as the ground layers: row G, column R; INFERRED); the slope measured as
//! `1 - normal . up`.
//!
//! Ground cover (`GroundCoverProperties`: grass, pebbles, moss) is a GPU pass of the engine whose rule was not recovered. The game's
//! are the models, their materials, scale, offsets and the preset's groups with their gates; NOT the game's are the point spacing
//! `COVER_SPACING_M` and that one group a point is taken, as the brushes are.
//!
//! The ground tint is the preset's `colorGround` (linear RGB, A its weight): that the engine lays it over the ground this way is
//! INFERRED from its name and values.

use std::collections::HashMap;

use p4k::P4k;
use p4k_formats::planetheight::{planet_uv, tangent_frame, HeightField};
use p4k_formats::texels::Texels;
use serde_json::Value;

use crate::objectpreset::{self, Brush, ObjectPreset, ObjectPresetGroup};
use crate::planet::{self, BodyFiles};
use crate::planetsurface as ps;
use crate::textures::{level_rgba, DdsTexture};

/// The spacing of the candidate points of level 0, metres.
pub const SPACING_M: f64 = 4.5;
/// The spacing of the ground cover's points, metres (a viewer choice).
pub const COVER_SPACING_M: f64 = 2.5;
/// What sets the ground cover's points apart from the brushes' own.
const COVER_SEED: u64 = 0x6772_6173_7300_0001;
/// The spawn level of the widest pieces: ArcCorp's city blocks and plates, forest clumps, rock arches.
pub const WIDE_LEVEL: u32 = 10;
/// The spacing of that level's points, metres. Doubling as the levels below would set them 4.6 km apart and leave ArcCorp's city
/// bare, so it is MEASURED instead, from the models and in pictures of the ground between the city tiles: at this spacing the
/// pieces ArcCorp's presets pick (their probabilities, model footprints and scales, each preset weighted by the climate cells that
/// take it) cover the ground about four times over, and little is left bare. At 560 m, once over on average, most of the ground
/// between the tiles stayed empty. The presets taken one by one would ask for 40 m to 1.2 km to cover theirs once.
pub const WIDE_SPACING_M: f64 = 280.0;
/// The spawn levels that the object presets use.
pub const LEVELS: [u32; 10] = [0, 1, 2, 3, 4, 5, 6, 7, 8, WIDE_LEVEL];
const MASK_FOLDER: &str = "Data/Textures/planets/terrain/";
const MASK_KEY: &str = "ObjectPresetSpawnMask";
const PRESET_SUFFIX: &str = ".opr";
/// The widest climate map read.
const CLIMATE_SIDE: usize = 2048;
const SHIFT_KEY: &str = "ecoSystemClimateTexture";
/// The widest climate texture of a class read (the game's are 1024).
const SHIFT_SIDE: usize = 1024;
/// How far, in the climate maps' 0..255, a texel a whole unit from the middle moves a value: a quarter of the table. INFERRED:
/// the shader takes it from the planet's parameters.
const SHIFT_SPAN: f64 = 0.25 * 255.0;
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
const FACES: [(usize, f64); 6] = [
    (0, 1.0),
    (0, -1.0),
    (1, 1.0),
    (1, -1.0),
    (2, 1.0),
    (2, -1.0),
];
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
    /// The material that replaces the model's own, when the preset names one.
    pub mtl: Option<String>,
}

/// Whether the object of a model (its path), at a scale and a unit direction, is wanted: asked before the ground under it is read.
pub type Wanted<'a> = dyn Fn(&str, f64, [f64; 3]) -> bool + 'a;

/// A square picture of two bytes a texel and its halves: each level's side and texels.
type MipChain = Vec<(usize, Texels<u8>)>;

/// The entries of one brush's `blendedObjectPresets`: the preset indices with their weights.
type Blend = Vec<Vec<(u8, f64)>>;

/// What the ground takes at a point (`Scatter::ground_at`).
#[derive(Debug, Clone, Copy)]
pub struct GroundAt {
    /// The presets' ground tint: linear RGB times its weight, and the weight.
    pub tint: [f64; 4],
    /// The planet's soil and rock colours there, on a body with the tables.
    pub colours: Option<ps::PlanetColours>,
    /// The gloss of the soil (0 to 1), on such a body.
    pub soil_gloss: Option<f64>,
    /// How far the ecosystem moves the climate values there, in the climate map's 0..255.
    pub climate_shift: [f64; 2],
}

/// Everything the scatter of one body needs.
pub struct Scatter {
    /// The climate map: width, height, two bytes (R, G) a texel.
    climate: (usize, usize, Texels<u8>),
    preset_lut: Vec<u8>,
    brush_lut: Vec<u8>,
    brushes: Vec<Blend>,
    /// The presets by their index in `uniqueObjectPresetsGUIDs`.
    presets: Vec<Option<ObjectPreset>>,
    /// The climate texture of each class (two bytes a texel: the shifts of the two climate values about 128): its side and texels.
    /// Each with its mip chain (the full texture first, each next half the side), for samples that stand for a wide footprint.
    shifts: Vec<Option<MipChain>>,
    /// The spawn mask of each class: its side and bytes.
    masks: Vec<Option<(usize, Texels<u8>)>>,
    /// The ground tint of each table cell, mixed over its brush's blend: linear RGB times its weight, and the weight.
    tint: Vec<[f64; 4]>,
    /// The body's soil and rock colour tables, when it has them.
    colours: Option<ps::PlanetTables>,
    bedrock_cutoff: f64,
    seed: u64,
}

fn lut_bytes(v: &Value) -> Option<Vec<u8>> {
    let flat: Vec<u8> = v
        .as_array()?
        .iter()
        .flat_map(|r| r.as_array().into_iter().flatten())
        .map(|c| c.as_u64().unwrap_or(0).min(u64::from(u8::MAX)) as u8)
        .collect();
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
                    weighted
                        .into_iter()
                        .flatten()
                        .filter_map(|w| {
                            Some((
                                u8::try_from(w["objectPresetIndex"].as_u64()?).ok()?,
                                w["probability"].as_f64().unwrap_or(0.0),
                            ))
                        })
                        .collect()
                })
                .collect()
        })
        .collect()
}

/// The mask of a class: its `.r8` file, square.
fn mask_of(p4k: &P4k, eco: &ps::Eco) -> Option<(usize, Texels<u8>)> {
    let (_, file) = eco.textures.iter().find(|(k, _)| k == MASK_KEY)?;
    let path = format!("{MASK_FOLDER}{}", file.replace('\\', "/"));
    let suffix = &path[path.rfind('.')?..];
    let bytes = p4k.read(p4k.find_path(&path, suffix)?).ok()?;
    let side = (bytes.len() as f64).sqrt().round() as usize;
    (side > 0 && side * side == bytes.len()).then(|| (side, bytes.into()))
}

/// A square picture of two bytes a texel and its box-filtered halves, down to one texel (or an odd side).
fn mip_chain(side: usize, texels: Vec<u8>) -> MipChain {
    let mut chain = vec![(side, Texels::from(texels))];
    while let Some((side, last)) = chain.last().filter(|(s, _)| *s > 1 && s.is_multiple_of(2)) {
        let half = side / 2;
        let mut next = Vec::with_capacity(half * half * 2);
        for j in 0..half {
            for i in 0..half {
                for c in 0..2 {
                    let at = |x: usize, y: usize| u32::from(last[(y * side + x) * 2 + c]);
                    let sum = at(2 * i, 2 * j) + at(2 * i + 1, 2 * j) + at(2 * i, 2 * j + 1) + at(2 * i + 1, 2 * j + 1);
                    next.push(((sum + 2) / 4) as u8);
                }
            }
        }
        chain.push((half, next.into()));
    }
    chain
}

/// The climate texture of a class (`ecoSystemClimateTexture`, the shader's `AlbedoEcoSystem`), red and green.
fn shift_of(p4k: &P4k, eco: &ps::Eco) -> Option<MipChain> {
    let (_, file) = eco.textures.iter().find(|(k, _)| k == SHIFT_KEY)?;
    let file = file.replace('\\', "/");
    let stem = file.rsplit_once('.').map_or(file.as_str(), |x| x.0);
    let tex = DdsTexture::new(
        p4k,
        p4k.find_path(&format!("{MASK_FOLDER}{stem}.dds"), ".dds")?,
        false,
    )
    .ok()?;
    let (_, w, h, px) = level_rgba(&tex, SHIFT_SIDE)?;
    (w == h && w > 0).then(|| {
        let texels = px.as_chunks::<4>().0.iter().flat_map(|c| [c[0], c[1]]).collect();
        mip_chain(w, texels)
    })
}

/// A climate value moved by an ecosystem's texel, as the engine's ground shader does: `climate + (texel - 0.5) * SHIFT_SPAN`.
fn shifted(climate: u8, shift: f64) -> u8 {
    (f64::from(climate) + shift * SHIFT_SPAN)
        .round()
        .clamp(0.0, 255.0) as u8
}

/// Channel `c` of a square two-bytes-a-texel picture at tile coordinates (1.0 is once over it, wrapped), bilinear.
fn bilinear(side: usize, texels: &[u8], c: usize, x: f64, y: f64) -> f64 {
    let (px, py) = (x * side as f64 - 0.5, y * side as f64 - 0.5);
    let (x0, y0) = (px.floor(), py.floor());
    let (fx, fy) = (px - x0, py - y0);
    let at = |i: i64, j: i64| f64::from(texels[(j.rem_euclid(side as i64) as usize * side + i.rem_euclid(side as i64) as usize) * 2 + c]);
    let (i, j) = (x0 as i64, y0 as i64);
    let top = at(i, j) * (1.0 - fx) + at(i + 1, j) * fx;
    let bottom = at(i, j + 1) * (1.0 - fx) + at(i + 1, j + 1) * fx;
    top * (1.0 - fy) + bottom * fy
}

/// The scatter of a body, or None when its definition lacks a table or the climate map. `ecos` as in `planetsurface::class_slots`.
pub fn load(
    p4k: &P4k,
    files: &BodyFiles,
    def: &Value,
    ecos: &HashMap<String, ps::Eco>,
) -> Option<Scatter> {
    let preset_lut = lut_bytes(&def["data"]["objectPresetLUT"])?;
    let brush_lut = lut_bytes(&def["data"]["brushIDLUT"])?;
    let maps = planet::resolve_maps(p4k, def, files);
    let tex = DdsTexture::new(p4k, p4k.get(maps["clim"].as_str()?)?, false).ok()?;
    let (_, w, h, px) = level_rgba(&tex, CLIMATE_SIDE)?;
    let climate = px
        .as_chunks::<4>()
        .0
        .iter()
        .flat_map(|c| [c[0], c[1]])
        .collect::<Vec<u8>>()
        .into();
    let by_guid: HashMap<String, ObjectPreset> = objectpreset::index_bytes(
        p4k.find(PRESET_SUFFIX, &[PRESET_SUFFIX])
            .filter_map(|e| p4k.read(e).ok().map(|d| (e.name.to_string(), d))),
    );
    let guids = def["data"]["General"]["uniqueObjectPresetsGUIDs"].as_array()?;
    let presets: Vec<Option<ObjectPreset>> = guids
        .iter()
        .map(|g| {
            g.as_str()
                .and_then(|g| by_guid.get(&g.to_lowercase()).cloned())
        })
        .collect();
    let brushes = blends(def);
    let tint = tints(&preset_lut, &brush_lut, &brushes, &presets);
    let (slots, _) = ps::class_slots(def, ecos);
    let masks = slots
        .iter()
        .map(|s| s.eco.and_then(|e| mask_of(p4k, e)))
        .collect();
    let shifts = slots
        .iter()
        .map(|s| s.eco.and_then(|e| shift_of(p4k, e)))
        .collect();
    let seed = files.id.bytes().fold(0u64, |h, b| mix(h ^ u64::from(b)));
    Some(Scatter {
        climate: (w, h, climate),
        preset_lut,
        brush_lut,
        brushes,
        tint,
        colours: ps::PlanetTables::load(def),
        presets,
        shifts,
        masks,
        bedrock_cutoff: ps::bedrock_slope_cutoff(def).unwrap_or(f64::INFINITY),
        seed,
    })
}

/// The entry of a cell's brush that stands for its preset `value`, when the brush blends it with others.
fn blend_of(brushes: &[Blend], brush: u8, value: u8) -> Option<&[(u8, f64)]> {
    brushes
        .get(brush as usize)?
        .iter()
        .find(|e| e.first().is_some_and(|f| f.0 == value))
        .map(Vec::as_slice)
}

/// The ground tint of every table cell (see `Scatter::tint`).
fn tints(
    preset_lut: &[u8],
    brush_lut: &[u8],
    brushes: &[Blend],
    presets: &[Option<ObjectPreset>],
) -> Vec<[f64; 4]> {
    let of = |index: u8| {
        presets
            .get(index as usize)
            .and_then(Option::as_ref)
            .map_or([0.0; 4], |p| {
                let [r, g, b, a] = p.color_ground.map(|v| f64::from(v).clamp(0.0, 1.0));
                [r * a, g * a, b * a, a]
            })
    };
    preset_lut
        .iter()
        .zip(brush_lut)
        .map(|(&value, &brush)| {
            let entry = blend_of(brushes, brush, value).unwrap_or(&[]);
            let total: f64 = entry.iter().map(|e| e.1).sum();
            if total <= 0.0 {
                return of(value);
            }
            entry.iter().fold([0.0; 4], |acc, &(index, weight)| {
                let t = of(index);
                [0, 1, 2, 3].map(|c| acc[c] + t[c] * weight / total)
            })
        })
        .collect()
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
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

/// The candidate points of `level` within `reach` metres of the unit direction `centre` on a body of radius `radius`: each with
/// its direction and seed. A point is the same whatever the disc it is asked for in.
pub fn lattice(
    seed: u64,
    radius: f64,
    centre: [f64; 3],
    reach: f64,
    level: u32,
) -> Vec<([f64; 3], u64)> {
    jittered(seed, radius, centre, reach, level, spacing_of(level))
}

/// The spacing of the candidate points of a spawn level, metres.
fn spacing_of(level: u32) -> f64 {
    if level == WIDE_LEVEL {
        WIDE_SPACING_M
    } else {
        SPACING_M * f64::from(1u32 << level)
    }
}

fn jittered(
    seed: u64,
    radius: f64,
    centre: [f64; 3],
    reach: f64,
    level: u32,
    step: f64,
) -> Vec<([f64; 3], u64)> {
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
                let key = [face as u64, u64::from(level), i as u64, j as u64]
                    .iter()
                    .fold(seed, |h, &v| mix(h ^ v));
                let mut rng = Rng(key);
                let (x, y) = (
                    (i as f64 + rng.next()) * step / radius,
                    (j as f64 + rng.next()) * step / radius,
                );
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

/// The first `wanted` group from a rotated start that passes its roll and its gates.
fn pick_group<'a>(
    groups: &'a [ObjectPresetGroup],
    wanted: &dyn Fn(&ObjectPresetGroup) -> bool,
    height: f64,
    mask: f64,
    bedrock: bool,
    rng: &mut dyn FnMut() -> f64,
) -> Option<&'a ObjectPresetGroup> {
    if groups.is_empty() {
        return None;
    }
    let start = (rng() * groups.len() as f64) as usize;
    (0..groups.len())
        .map(|k| &groups[(start + k) % groups.len()])
        .find(|g| {
            wanted(g)
                && rng() * PERCENT < f64::from(g.probability)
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

/// A material override, when the preset names one.
fn named(mtl: &str) -> Option<String> {
    (!mtl.is_empty()).then(|| mtl.to_owned())
}

/// The axes of an object that stands on ground of `normal` under the planet's up `up`, leaning the share `k` of the way to the
/// normal, turned by `yaw` radians and scaled.
fn axes(up: [f64; 3], normal: [f64; 3], k: f64, yaw: f64, scale: f64) -> [[f64; 3]; 3] {
    let z = unit([0, 1, 2].map(|i| up[i] * (1.0 - k) + normal[i] * k));
    let (east, _) = tangent_frame(up);
    let lean = dot(east, z);
    let x = unit([0, 1, 2].map(|i| east[i] - z[i] * lean));
    let y = cross(z, x);
    let (s, c) = yaw.sin_cos();
    [
        [0, 1, 2].map(|i| (x[i] * c + y[i] * s) * scale),
        [0, 1, 2].map(|i| (y[i] * c - x[i] * s) * scale),
        z.map(|v| v * scale),
    ]
}

impl Scatter {
    /// Has the maps (the climate map and each class's mask and climate texture) kept where `keep` puts them.
    pub fn keep_in(&mut self, keep: &impl Fn(&[u8]) -> Texels<u8>) {
        self.climate.2 = keep(&self.climate.2);
        let masks = self.masks.iter_mut().flatten().map(|m| &mut m.1);
        let shifts = self.shifts.iter_mut().flatten().flatten().map(|level| &mut level.1);
        masks.chain(shifts).for_each(|texels| *texels = keep(texels));
    }

    /// How the ecosystems about `d` move the two climate values there (texel values minus their middle), blended and tiled as
    /// their heights are. It is what mixes neighbouring presets into patches. A sample that stands for `footprint` radians of
    /// the body reads the mip whose texels are as wide (0 reads the texture in full).
    fn shift(&self, field: &HeightField, d: [f64; 3], footprint: f64) -> [f64; 2] {
        let (u, v) = planet_uv(d);
        // a tile repeats this often over the half turn of latitude (see `HeightField::detail`)
        let repeats = field.splat.1 as f64 / field.fractal_scale;
        [0, 1].map(|channel| {
            field.blend_tiles(d, u, v, |class, x, y| {
                let Some(chain) = self.shifts.get(class).and_then(Option::as_ref) else {
                    return 0.0;
                };
                let across = chain[0].0 as f64;
                let level = (repeats * footprint / std::f64::consts::PI * across).max(1.0).log2().floor() as usize;
                let (side, texels) = &chain[level.min(chain.len() - 1)];
                bilinear(*side, texels, channel, x, y) / 255.0 - 0.5
            })
        })
    }

    /// The table cell of a unit direction: the climate map's `(R, G)` there, moved by the ecosystems.
    fn cell(&self, field: &HeightField, d: [f64; 3]) -> usize {
        let (w, h, px) = &self.climate;
        let (u, v) = planet_uv(d);
        let (x, y) = (
            (u * *w as f64) as usize % (*w).max(1),
            ((v * *h as f64) as usize).min(h.saturating_sub(1)),
        );
        let t = (y * *w + x) * 2;
        let [r, g] = self.shift(field, d, 0.0);
        (usize::from(shifted(px[t + 1], g)) >> 1) * ps::LUT_SIDE
            + (usize::from(shifted(px[t], r)) >> 1)
    }

    /// The preset index at a unit direction: the table's value, with the painted brush's substitution (`pick` in 0..1).
    fn preset_index(&self, field: &HeightField, d: [f64; 3], pick: f64) -> u8 {
        let at = self.cell(field, d);
        let value = self.preset_lut[at];
        let Some(entry) = blend_of(&self.brushes, self.brush_lut[at], value) else {
            return value;
        };
        let mut left = pick * entry.iter().map(|e| e.1).sum::<f64>();
        for &(index, weight) in entry {
            left -= weight;
            if left < 0.0 {
                return index;
            }
        }
        value
    }

    /// The soil and rock colours the game hands what lies on the ground at a unit direction: its tables at the climate there,
    /// between the four texels about it, moved by the ecosystem. None for a body without the tables.
    pub fn planet_colours(&self, field: &HeightField, d: [f64; 3]) -> Option<ps::PlanetColours> {
        self.colours_shifted(d, self.shift(field, d, 0.0))
    }

    /// What the ground takes at a unit direction, for a sample that stands for `footprint` radians: the ecosystem's climate
    /// texture, which all of it needs, is read one time.
    pub fn ground_at(&self, field: &HeightField, d: [f64; 3], footprint: f64) -> GroundAt {
        let shift = self.shift(field, d, footprint);
        let climate = self.shifted_climate(d, shift);
        GroundAt {
            tint: self.tint_shifted(d, shift),
            colours: self.colours.as_ref().map(|t| t.at(climate)),
            soil_gloss: self.colours.as_ref().map(|t| t.soil_gloss(climate)),
            climate_shift: shift.map(|v| v * SHIFT_SPAN),
        }
    }

    /// The climate values `(R, G)` at a unit direction, between the four texels about it, moved by the ecosystem's `shift`.
    fn shifted_climate(&self, d: [f64; 3], [r, g]: [f64; 2]) -> [f64; 2] {
        let climate = self
            .climate_texels(d)
            .into_iter()
            .fold([0.0; 2], |acc, (t, weight)| {
                [
                    acc[0] + f64::from(self.climate.2[t]) * weight,
                    acc[1] + f64::from(self.climate.2[t + 1]) * weight,
                ]
            });
        [climate[0] + r * SHIFT_SPAN, climate[1] + g * SHIFT_SPAN].map(|v| v.clamp(0.0, BYTE))
    }

    fn colours_shifted(&self, d: [f64; 3], shift: [f64; 2]) -> Option<ps::PlanetColours> {
        Some(self.colours.as_ref()?.at(self.shifted_climate(d, shift)))
    }

    /// Where in the climate map's bytes the four texels about a unit direction begin, with their bilinear weights.
    fn climate_texels(&self, d: [f64; 3]) -> [(usize, f64); 4] {
        let (w, h, _) = &self.climate;
        let (u, v) = planet_uv(d);
        let (x, y) = (
            u * *w as f64 - 0.5,
            (v * *h as f64 - 0.5).clamp(0.0, (*h - 1) as f64),
        );
        let (x0, y0) = (x.floor(), y.floor());
        let (fx, fy) = (x - x0, y - y0);
        let weights = [
            (1.0 - fx) * (1.0 - fy),
            fx * (1.0 - fy),
            (1.0 - fx) * fy,
            fx * fy,
        ];
        std::array::from_fn(|k| {
            let xi = (x0 as i64 + (k & 1) as i64).rem_euclid(*w as i64) as usize;
            let yi = (y0 as i64 + (k >> 1) as i64).clamp(0, *h as i64 - 1) as usize;
            ((yi * *w + xi) * 2, weights[k])
        })
    }

    /// The ground tint at a unit direction, between the four climate texels about it: linear RGB times its weight, and the weight.
    fn tint_shifted(&self, d: [f64; 3], [r, g]: [f64; 2]) -> [f64; 4] {
        let px = &self.climate.2;
        let mut out = [0.0; 4];
        for (t, weight) in self.climate_texels(d) {
            let tint = self.tint[(usize::from(shifted(px[t + 1], g)) >> 1) * ps::LUT_SIDE
                + (usize::from(shifted(px[t], r)) >> 1)];
            out.iter_mut().zip(tint).for_each(|(o, t)| *o += t * weight);
        }
        out
    }

    /// The spawn-mask value (0 to 255) at a unit direction: a class without a mask passes every band from 0.
    fn mask(&self, field: &HeightField, d: [f64; 3]) -> f64 {
        let (u, v) = planet_uv(d);
        field.blend_tiles(d, u, v, |class, x, y| {
            match self.masks.get(class).and_then(Option::as_ref) {
                Some((side, bytes)) => {
                    let texel =
                        |c: f64| ((c.rem_euclid(1.0) * *side as f64) as usize).min(side - 1);
                    f64::from(bytes[texel(y) * side + texel(x)])
                }
                None => 0.0,
            }
        })
    }

    /// Adds what the candidate points of `level` within `reach` metres of `centre` spawn. `probe` gives the ground at a direction;
    /// `keep` leaves points out (built-over ground), `wanted` objects (too small to see that far).
    #[allow(clippy::too_many_arguments)]
    pub fn spawn(
        &self,
        field: &HeightField,
        radius: f64,
        centre: [f64; 3],
        reach: f64,
        level: u32,
        probe: &dyn Fn([f64; 3]) -> Probe,
        keep: &dyn Fn([f64; 3]) -> bool,
        wanted: &Wanted,
        out: &mut Vec<Spawn>,
    ) {
        for (d, seed) in lattice(self.seed, radius, centre, reach, level) {
            if !keep(d) {
                continue;
            }
            let mut rng = Rng(seed);
            let index = self.preset_index(field, d, rng.next());
            let Some(preset) = self.presets.get(index as usize).and_then(Option::as_ref) else {
                continue;
            };
            // nothing of this level anywhere in the preset: the ground need not be read
            if !preset
                .groups
                .iter()
                .any(|g| g.brush.iter().any(|b| b.mip_level == level))
            {
                continue;
            }
            let ground = probe(d);
            let mask = self.mask(field, d);
            let bedrock = 1.0 - dot(ground.normal, d) > self.bedrock_cutoff;
            let Some(group) = pick_group(
                &preset.groups,
                &|_| true,
                ground.height,
                mask,
                bedrock,
                &mut || rng.next(),
            ) else {
                continue;
            };
            let (east, north) = tangent_frame(d);
            for b in group.brush.iter().filter(|b| b.mip_level == level) {
                for _ in 0..b.instances {
                    let (x, y) = (
                        rng.offset(b.random_offset_min, b.random_offset_max),
                        rng.offset(b.random_offset_min, b.random_offset_max),
                    );
                    let lift = rng.between(b.random_z_offset_min, b.random_z_offset_max);
                    let scale = rng.between(b.min_scale, b.max_scale);
                    let turn = rng.next();
                    let yaw = if b.random_90 {
                        (turn * 4.0).floor() * QUARTER_TURN_DEG
                    } else {
                        turn * f64::from(b.rotation_range)
                    };
                    let at = unit([0, 1, 2].map(|i| d[i] * radius + east[i] * x + north[i] * y));
                    if !keep(at) || !wanted(&b.path, scale, at) {
                        continue;
                    }
                    let ground = probe(at);
                    if !item_passes(b, 1.0 - dot(ground.normal, at), ground.height, mask) {
                        continue;
                    }
                    let r = radius + ground.height + lift;
                    let lean =
                        f64::from((1.0 - b.align_to_slope) * b.align_to_normal).clamp(0.0, 1.0);
                    out.push(Spawn {
                        path: b.path.clone(),
                        at: at.map(|v| v * r),
                        axes: axes(at, ground.normal, lean, yaw.to_radians(), scale),
                        mtl: named(&b.material_override),
                    });
                }
            }
        }
    }

    /// Adds the ground cover within `reach` metres of `centre`, arguments as `spawn`. An item stands on the plane of the ground at
    /// its point: the ground is read once a point.
    #[allow(clippy::too_many_arguments)]
    pub fn cover(
        &self,
        field: &HeightField,
        radius: f64,
        centre: [f64; 3],
        reach: f64,
        probe: &dyn Fn([f64; 3]) -> Probe,
        keep: &dyn Fn([f64; 3]) -> bool,
        wanted: &Wanted,
        out: &mut Vec<Spawn>,
    ) {
        for (d, seed) in jittered(
            self.seed ^ COVER_SEED,
            radius,
            centre,
            reach,
            0,
            COVER_SPACING_M,
        ) {
            if !keep(d) {
                continue;
            }
            let mut rng = Rng(seed);
            let index = self.preset_index(field, d, rng.next());
            let Some(preset) = self.presets.get(index as usize).and_then(Option::as_ref) else {
                continue;
            };
            if preset.groups.iter().all(|g| g.ground.is_empty()) {
                continue;
            }
            let ground = probe(d);
            let slope = 1.0 - dot(ground.normal, d);
            let mask = self.mask(field, d);
            let covers = |g: &ObjectPresetGroup| {
                !g.ground.is_empty()
                    && slope >= f64::from(g.min_slope)
                    && slope <= f64::from(g.max_slope)
            };
            let Some(group) = pick_group(
                &preset.groups,
                &covers,
                ground.height,
                mask,
                slope > self.bedrock_cutoff,
                &mut || rng.next(),
            ) else {
                continue;
            };
            let (east, north) = tangent_frame(d);
            let upright = dot(ground.normal, d).max(f64::MIN_POSITIVE);
            for c in &group.ground {
                for _ in 0..c.instances {
                    let (x, y) = (
                        rng.between(-c.xy_offset, c.xy_offset),
                        rng.between(-c.xy_offset, c.xy_offset),
                    );
                    let scale = rng.between(c.min_scale, c.max_scale);
                    let yaw = (rng.next() * 360.0).to_radians();
                    let at = unit([0, 1, 2].map(|i| d[i] * radius + east[i] * x + north[i] * y));
                    if !wanted(&c.path, scale, at) {
                        continue;
                    }
                    let rise =
                        -(dot(ground.normal, east) * x + dot(ground.normal, north) * y) / upright;
                    let r = radius + ground.height + rise + f64::from(c.z_offset);
                    let lean = if c.align_to_surface { 1.0 } else { 0.0 };
                    out.push(Spawn {
                        path: c.path.clone(),
                        at: at.map(|v| v * r),
                        axes: axes(at, ground.normal, lean, yaw, scale),
                        mtl: named(&c.material_override),
                    });
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_climate_textures_mips_hold_the_means_and_are_read_between_texels() {
        let chain = mip_chain(2, vec![0, 10, 40, 10, 80, 10, 120, 10]);
        assert_eq!(chain.len(), 2);
        assert_eq!(chain[1], (1, vec![60, 10].into()));
        assert_eq!(bilinear(2, &chain[0].1, 0, 0.25, 0.25), 0.0);
        assert_eq!(bilinear(2, &chain[0].1, 0, 0.5, 0.25), 20.0);
        assert_eq!(bilinear(2, &chain[0].1, 0, 1.25, -0.75), 0.0);
        assert_eq!(bilinear(1, &chain[1].1, 1, 0.3, 0.9), 10.0);
    }

    #[test]
    fn an_ecosystems_texel_moves_a_climate_value_by_up_to_an_eighth_of_the_table() {
        assert_eq!(shifted(100, 0.0), 100);
        assert_eq!((shifted(100, 0.5), shifted(100, -0.5)), (132, 68));
        assert_eq!((shifted(250, 0.5), shifted(5, -0.5)), (255, 0));
    }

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
        assert!(
            (large.len() as f64 / want - 1.0).abs() < 0.5,
            "{}",
            large.len()
        );
        assert!(lattice(7, 300_000.0, c, 90.0, 1).len() < large.len() / 2);
    }

    #[test]
    fn a_levels_spacing_doubles_but_for_the_widest_pieces() {
        assert_eq!((spacing_of(0), spacing_of(5)), (SPACING_M, 32.0 * SPACING_M));
        assert_eq!(spacing_of(WIDE_LEVEL), WIDE_SPACING_M);
        assert!(LEVELS.is_sorted() && LEVELS.contains(&WIDE_LEVEL));
    }

    #[test]
    fn the_first_passing_group_spawns_and_the_gates_hold() {
        let p = preset(vec![group(0.0, false), group(100.0, true)]);
        let mut roll = || 0.25;
        assert_eq!(
            pick_group(&p.groups, &|_| true, 10.0, 0.0, true, &mut roll).map(|g| g.name.as_str()),
            Some("p100")
        );
        assert!(
            pick_group(&p.groups, &|_| true, 10.0, 0.0, false, &mut roll).is_none(),
            "bedrock only"
        );
        assert!(
            pick_group(&p.groups, &|_| true, 10.0, 200.0, true, &mut roll).is_none(),
            "outside the mask band"
        );
        assert!(
            pick_group(&p.groups, &|g| g.name != "p100", 10.0, 0.0, true, &mut roll).is_none(),
            "not wanted"
        );
        assert!(pick_group(&[], &|_| true, 0.0, 0.0, true, &mut roll).is_none());
    }

    #[test]
    fn an_offset_keeps_its_least_distance_and_an_item_its_slope() {
        let mut rng = Rng(mix(1));
        for _ in 0..200 {
            let x = rng.offset(5.0, 10.0).abs();
            assert!((5.0..=10.0).contains(&x), "{x}");
        }
        let p = preset(vec![
            json!({"BrushProperties": [{"sPath": "a.cgf", "fMinSlope": 0.1, "fMaxSlope": 0.2, "nTerraceStep": 100}]}),
        ]);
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
        let a = axes(up, normal, 0.0, 0.0, 2.0);
        assert!((a[2][2] - 2.0).abs() < 1e-9);
        let a = axes(up, normal, 1.0, 1.0, 1.0);
        assert!((dot(a[2], normal) - 1.0).abs() < 1e-9);
        assert!(dot(a[0], a[1]).abs() < 1e-9 && dot(a[0], a[2]).abs() < 1e-9);
    }

    #[test]
    fn a_cell_takes_its_preset_tint_weighted_and_mixed_over_its_brush() {
        let tinted = |alpha: f64| {
            Some(
                objectpreset::parse_opr(
                    json!({"GUID": "aa", "colorGround": [0.5, 0.0, 0.0, alpha]})
                        .to_string()
                        .as_bytes(),
                )
                .unwrap(),
            )
        };
        let presets = vec![tinted(1.0), None];
        let brushes = vec![vec![], vec![vec![(0, 1.0), (1, 3.0)]]];
        // a plain cell, and one whose brush blends preset 0 with one that tints nothing
        let out = tints(&[0, 0], &[0, 1], &brushes, &presets);
        assert_eq!(
            (out[0], out[1]),
            ([0.5, 0.0, 0.0, 1.0], [0.125, 0.0, 0.0, 0.25])
        );
    }

    #[test]
    fn the_brush_blends_are_read() {
        let d = json!({"data": {"General": {"brushes": [{"surfaceBrush": {"blendedObjectPresets": [{"weightedObjectPresets": [{"objectPresetIndex": 36, "probability": 100}, {"objectPresetIndex": 18, "probability": 50}]}]}}]}}});
        assert_eq!(blends(&d), vec![vec![vec![(36, 100.0), (18, 50.0)]]]);
    }
}

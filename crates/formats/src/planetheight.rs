//! Terrain height of a planet or moon at any point: the global elevation map plus the per-class detail tiles.
//!
//! The rule is the engine's, as traced from the game: the base is the bilinear sample of the global R16
//! map, `(texel / 65535 - fNegativeOffsetWorld) * fScaleH`; the detail is the blend, over the four surrounding splat texels (smootherstep weights,
//! each with its random offset), of the class tiles `(t / 65535 - 0.5) * 2000`, in an equirectangular and a dual-paraboloid set mixed by the pole
//! weight, times `fGScale`. The latitude of the maps and the equirectangular set comes from the engine's approximate arcsine (`planet_uv`); the
//! paraboloid set takes the direction itself. Not applied: the beach term and `bHemisphereMapping`.
//!
//! Checked against the game: the rocks it puts on the open ground of seven bodies stand within a few centimetres of this rule (median), and a
//! half texel shift of either map, a changed tile scale or an exact arcsine all make it many times worse. A sample that stands for a wide footprint (a coarse terrain grid) reads the tiles from their mip chain: the tiles hold ground
//! at a few metres a texel, which a grid of ninety metres or more would only alias.

use std::f64::consts::{FRAC_PI_2, PI};
use std::sync::Arc;

use crate::texels::Texels;

/// The scale of a detail tile: `(t / 65535 - 0.5) * TILE_SPAN_M`.
const TILE_SPAN_M: f64 = 2000.0;
const R16_MAX: f64 = 65535.0;
/// The engine's arcsine: `PI / 2 - p(x) * sqrt(1 - x)` with this cubic `p`, the highest power first.
const ASIN_POLY: [f64; 4] = [-0.0188236, 0.0747737, -0.2125329, FRAC_PI_2];
/// Where the pole blend starts and how fast it grows: `clamp(POLE_GAIN * z^2 - POLE_BIAS, 0, 1)`.
const POLE_GAIN: f64 = 10.0;
const POLE_BIAS: f64 = 1.5;
/// The equirectangular set stretches the first axis by two; the paraboloid set grows by this when offsets are in 2D.
const EQUIRECT_STRETCH: f64 = 2.0;
const PARABOLOID_GROW: f64 = 1.11;
const NIBBLE_STEPS: f64 = 16.0;
const BYTE_STEPS: f64 = 256.0;
const NIBBLE_MASK: u8 = 15;
const CLASS_MASK: usize = 15;
/// The smallest horizontal length at which east is still defined (at the poles it is +y).
const POLE_EPSILON: f64 = 1e-9;
/// Octaves added to the mip level a footprint asks for (a fine mip is chosen: its texel is half a sample step), so that bilinear taps in the level
/// plus the box of the level come out about as wide as the sample step. Measured against the mean of the fine ground over the step: at this bias a
/// coarse sample is 2 to 3 times closer to it than a point sample, and at 0 it is blurrier than the point sample.
const MIP_BIAS: f64 = -1.0;

/// An R16 image, row-major, with the chain of its box-filtered halves (a mip chain) for sampling it from afar.
#[derive(Debug, Clone)]
pub struct R16 {
    pub w: usize,
    pub h: usize,
    pub v: Texels<u16>,
    mips: Vec<R16>,
}

impl R16 {
    /// The image and its mip chain (each level halves both sides, down to the first odd or single-texel side).
    pub fn new(w: usize, h: usize, v: Vec<u16>) -> R16 {
        let mut mips: Vec<R16> = vec![];
        loop {
            let last = mips
                .last()
                .map_or((w, h, v.as_slice()), |m| (m.w, m.h, &m.v));
            match halve(last.0, last.1, last.2) {
                Some(next) => mips.push(next),
                None => break,
            }
        }
        R16 { w, h, v: v.into(), mips }
    }

    /// Has the image and its mip chain kept where `keep` puts them.
    pub fn keep_in(&mut self, keep: &impl Fn(&[u16]) -> Texels<u16>) {
        self.v = keep(&self.v);
        self.mips.iter_mut().for_each(|m| m.keep_in(keep));
    }

    pub fn from_le(w: usize, h: usize, bytes: &[u8]) -> Option<R16> {
        if w == 0 || h == 0 || bytes.len() < w * h * 2 {
            return None;
        }
        Some(R16::new(
            w,
            h,
            bytes
                .as_chunks::<2>()
                .0
                .iter()
                .take(w * h)
                .map(|c| u16::from_le_bytes([c[0], c[1]]))
                .collect(),
        ))
    }

    /// The image `level` halvings down (0 is the image itself), `None` past the chain.
    fn level(&self, level: usize) -> Option<&R16> {
        if level == 0 {
            Some(self)
        } else {
            self.mips.get(level - 1)
        }
    }

    /// Bilinear at the unit coordinates `(u, v)` of the image (wrapped), blended between the two mip levels around `lod` (0 is the image, 1 its half).
    /// A texel of level `n` holds the mean of `2^n` by `2^n` texels, so its centre is `(2^n - 1) / 2` texels in: the coordinate is moved to match.
    fn sample_lod(&self, u: f64, v: f64, lod: f64) -> f64 {
        let lod = lod.clamp(0.0, self.mips.len() as f64);
        let lo = lod.floor();
        let at = |n: usize| {
            let m = self.level(n).unwrap_or(self);
            let shift = (1.0 - 0.5f64.powi(n as i32)) / 2.0;
            m.bilinear(u * m.w as f64 - shift, v * m.h as f64 - shift)
        };
        let a = at(lo as usize);
        let f = lod - lo;
        if f > 0.0 {
            a * (1.0 - f) + at(lo as usize + 1) * f
        } else {
            a
        }
    }

    /// Bilinear at texel coordinates, both axes wrapped, 0 to 1.
    fn bilinear(&self, x: f64, y: f64) -> f64 {
        let (x0, y0) = (x.floor(), y.floor());
        let (fx, fy) = (x - x0, y - y0);
        let at = |i: i64, j: i64| {
            self.v[j.rem_euclid(self.h as i64) as usize * self.w
                + i.rem_euclid(self.w as i64) as usize] as f64
                / R16_MAX
        };
        let (i, j) = (x0 as i64, y0 as i64);
        let top = at(i, j) * (1.0 - fx) + at(i + 1, j) * fx;
        let bot = at(i, j + 1) * (1.0 - fx) + at(i + 1, j + 1) * fx;
        top * (1.0 - fy) + bot * fy
    }
}

/// Everything the height needs for one body.
#[derive(Debug, Clone)]
pub struct HeightField {
    pub elev: R16,
    pub scale_h: f64,
    pub negative_offset: f64,
    pub g_scale: f64,
    pub fractal_scale: f64,
    /// The splat size and the class (0 to 15) of each texel.
    pub splat: (usize, usize),
    pub classes: Texels<u8>,
    /// `randomOffset`, a byte per splat texel; empty when the engine would not use it.
    pub offsets: Texels<u8>,
    pub offsets_2d: bool,
    pub eco_blending: bool,
    /// The tile of each class (16 entries).
    pub tiles: Vec<Option<Arc<R16>>>,
}

/// The mean of each 2 by 2 block, when both sides are even and more than one.
fn halve(w: usize, h: usize, v: &[u16]) -> Option<R16> {
    if w < 2 || h < 2 || !w.is_multiple_of(2) || !h.is_multiple_of(2) {
        return None;
    }
    let (hw, hh) = (w / 2, h / 2);
    let mut out = Vec::with_capacity(hw * hh);
    for j in 0..hh {
        for i in 0..hw {
            let s: u32 = [(0, 0), (1, 0), (0, 1), (1, 1)]
                .iter()
                .map(|(dx, dy)| v[(2 * j + dy) * w + 2 * i + dx] as u32)
                .sum();
            out.push(((s + 2) / 4) as u16);
        }
    }
    Some(R16 {
        w: hw,
        h: hh,
        v: out.into(),
        mips: vec![],
    })
}

fn smootherstep(f: f64) -> f64 {
    f * f * f * (f * (f * 6.0 - 15.0) + 10.0)
}

/// The arcsine the engine takes the latitude with (its terrain shader). It is off by up to 9e-5 radians, some 36 m on a planet, and the maps
/// and tiles are laid out with that error: an exact arcsine puts ground with relief metres off the game's.
fn game_asin(x: f64) -> f64 {
    let a = x.abs().min(1.0);
    let p = ASIN_POLY.iter().fold(0.0, |p, &c| p * a + c);
    (FRAC_PI_2 - p * (1.0 - a).sqrt()).copysign(x)
}

/// The engine's planet UV of a unit direction (the axis is +z).
pub fn planet_uv(d: [f64; 3]) -> (f64, f64) {
    (
        0.5 + (-d[1]).atan2(-d[0]) / (2.0 * PI),
        0.5 - game_asin(d[2]) / PI,
    )
}

impl HeightField {
    /// The global map term, metres.
    pub fn base(&self, u: f64, v: f64) -> f64 {
        let e = self
            .elev
            .bilinear(u * self.elev.w as f64, v * self.elev.h as f64);
        (e - self.negative_offset) * self.scale_h
    }

    /// The detail term, metres (already times `fGScale`), for a sample that stands for `footprint` radians of the body: the tiles are read from the mip
    /// whose texels are as wide, so that a coarse grid of samples gets the smoothed ground and not the aliased fine one. 0 reads the tiles in full.
    pub fn detail(&self, d: [f64; 3], u: f64, v: f64, footprint: f64) -> f64 {
        let (sw, sh) = self.splat;
        if sw == 0 || sh == 0 || self.classes.len() != sw * sh || self.fractal_scale == 0.0 {
            return 0.0;
        }
        let hs = sh as f64 / self.fractal_scale;
        // a tile repeats `hs` times over the half turn of latitude (the first axis is stretched to match), so a footprint covers this many texels
        let lod =
            |side: usize| ((hs * footprint / PI * side as f64).max(1.0).log2() + MIP_BIAS).max(0.0);
        self.blend_tiles(d, u, v, |class, x, y| {
            match self.tiles.get(class).and_then(|t| t.as_deref()) {
                Some(t) => (t.sample_lod(x, y, lod(t.w)) - 0.5) * TILE_SPAN_M,
                None => 0.0,
            }
        }) * self.g_scale
    }

    /// The engine's blend of a picture that each class has over its own tile: `sample(class, x, y)` reads the picture of a class at
    /// tile coordinates (1.0 is once over it, wrapped by the reader). The four splat texels around `(u, v)` are mixed with their
    /// random offsets, in the equirectangular and the paraboloid set by the pole weight. 0 when the body has no splat.
    pub fn blend_tiles(
        &self,
        d: [f64; 3],
        u: f64,
        v: f64,
        sample: impl Fn(usize, f64, f64) -> f64,
    ) -> f64 {
        let (sw, sh) = self.splat;
        if sw == 0 || sh == 0 || self.classes.len() != sw * sh || self.fractal_scale == 0.0 {
            return 0.0;
        }
        let hs = sh as f64 / self.fractal_scale;
        let (sx, sy) = (u * sw as f64, v * sh as f64);
        let (x0, y0) = (sx.floor(), sy.floor());
        let (wx, wy) = if self.eco_blending {
            (smootherstep(sx - x0), smootherstep(sy - y0))
        } else {
            (0.0, 0.0)
        };
        let corners = [(0i64, 0i64), (1, 0), (0, 1), (1, 1)].map(|(dx, dy)| {
            let i = (x0 as i64 + dx).rem_euclid(sw as i64) as usize
                + (y0 as i64 + dy).rem_euclid(sh as i64) as usize * sw;
            let off = match self.offsets.get(i) {
                Some(&b) if self.eco_blending => {
                    if self.offsets_2d {
                        (
                            (b & NIBBLE_MASK) as f64 / NIBBLE_STEPS,
                            (b >> 4) as f64 / NIBBLE_STEPS,
                        )
                    } else {
                        (b as f64 / BYTE_STEPS, b as f64 / BYTE_STEPS)
                    }
                }
                _ => (0.0, 0.0),
            };
            (self.classes[i] as usize & CLASS_MASK, off)
        });
        let set = |cx: f64, cy: f64| {
            let h = corners.map(|(class, (ox, oy))| sample(class, cx + ox, cy + oy));
            let r0 = h[0] * (1.0 - wx) + h[1] * wx;
            let r1 = h[2] * (1.0 - wx) + h[3] * wx;
            r0 * (1.0 - wy) + r1 * wy
        };
        let pole = (POLE_GAIN * d[2] * d[2] - POLE_BIAS).clamp(0.0, 1.0);
        let eq = if pole < 1.0 {
            set((EQUIRECT_STRETCH * hs * u).abs(), (hs * v).abs())
        } else {
            0.0
        };
        let para = if pole > 0.0 {
            let k = if self.offsets_2d {
                PARABOLOID_GROW
            } else {
                1.0
            };
            let q = d[2].abs() + 1.0;
            set(
                (hs * (d[0] / q * 0.5 + 0.5) * k).abs(),
                (hs * (d[1] / q * 0.5 + 0.5) * k).abs(),
            )
        } else {
            0.0
        };
        (1.0 - pole) * eq + pole * para
    }

    /// The height above the terrain radius, metres, at the unit direction `d`.
    pub fn height(&self, d: [f64; 3]) -> f64 {
        self.height_over(d, 0.0)
    }

    /// As `height`, for a sample that stands for `footprint` radians of the body (see `detail`): the grid of a coarse terrain tile samples it so.
    pub fn height_over(&self, d: [f64; 3], footprint: f64) -> f64 {
        let (u, v) = planet_uv(d);
        self.base(u, v) + self.detail(d, u, v, footprint)
    }
}

/// East and north unit vectors of the tangent plane at `a` (axis +z); at the poles east is +y.
pub fn tangent_frame(a: [f64; 3]) -> ([f64; 3], [f64; 3]) {
    let e = [-a[1], a[0], 0.0];
    let l = (e[0] * e[0] + e[1] * e[1]).sqrt();
    let e = if l < POLE_EPSILON {
        [0.0, 1.0, 0.0]
    } else {
        [e[0] / l, e[1] / l, 0.0]
    };
    let n = [
        a[1] * e[2] - a[2] * e[1],
        a[2] * e[0] - a[0] * e[2],
        a[0] * e[1] - a[1] * e[0],
    ];
    (e, n)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flat(v: u16) -> R16 {
        R16::new(4, 4, vec![v; 16])
    }

    /// The image with one texel changed.
    fn set(t: &mut R16, at: usize, v: u16) {
        let mut own = t.v.to_vec();
        own[at] = v;
        t.v = own.into();
    }

    #[test]
    fn an_image_and_its_mips_kept_elsewhere_read_the_same() {
        let mut image = flat(20000);
        set(&mut image, 0, 0);
        image = R16::new(4, 4, image.v.to_vec());
        let before = (image.sample_lod(0.3, 0.6, 0.5), image.mips.len());
        let moved = std::cell::Cell::new(0);
        image.keep_in(&|texels| {
            moved.set(moved.get() + 1);
            Texels::kept_in(texels.to_vec().into_boxed_slice())
        });
        assert_eq!(moved.get(), 1 + before.1);
        assert_eq!((image.sample_lod(0.3, 0.6, 0.5), image.mips.len()), before);
    }

    fn field() -> HeightField {
        HeightField {
            elev: flat(49151),
            scale_h: 4096.0,
            negative_offset: 0.5,
            g_scale: 1.0,
            fractal_scale: 2.0,
            splat: (4, 4),
            classes: vec![0; 16].into(),
            offsets: vec![0; 16].into(),
            offsets_2d: true,
            eco_blending: true,
            tiles: vec![None; 16],
        }
    }

    #[test]
    fn uv_follows_the_engine_convention() {
        let (u, v) = planet_uv([1.0, 0.0, 0.0]);
        assert!(u.abs() < 1e-12 || (u - 1.0).abs() < 1e-12);
        assert!((v - 0.5).abs() < 1e-12);
        assert!((planet_uv([0.0, 1.0, 0.0]).0 - 0.25).abs() < 1e-12);
        assert!(planet_uv([0.0, 0.0, 1.0]).1.abs() < 1e-12);
    }

    #[test]
    fn latitude_carries_the_engines_arcsine_error() {
        assert_eq!(game_asin(0.0), 0.0);
        assert!((game_asin(1.0) - FRAC_PI_2).abs() < 1e-12);
        // at 6 degrees the engine reads 8.7e-5 radians nearer the equator, in the south as in the north
        for lat in [6f64.to_radians(), -6f64.to_radians()] {
            let short = lat.abs() - game_asin(lat.sin()).abs();
            assert!((short - 8.7e-5).abs() < 2e-6, "{short}");
        }
    }

    #[test]
    fn base_is_the_scaled_global_map() {
        let h = field().height([1.0, 0.0, 0.0]);
        assert!((h - (49151.0 / 65535.0 - 0.5) * 4096.0).abs() < 1e-6);
    }

    #[test]
    fn bilinear_wraps_in_both_axes() {
        let mut t = flat(0);
        set(&mut t, 3, 65535);
        assert!((t.bilinear(3.5, 0.0) - 0.5).abs() < 1e-9);
        assert!((t.bilinear(-0.5, 0.0) - 0.5).abs() < 1e-9);
        assert!((t.bilinear(3.0, 3.5) - 0.5).abs() < 1e-9);
    }

    #[test]
    fn a_mip_holds_the_mean_of_its_texels() {
        let t = R16::new(
            4,
            4,
            (0..16)
                .map(|i| if i % 2 == 0 { 0 } else { 40000 })
                .collect(),
        );
        assert_eq!(t.mips.len(), 2);
        assert_eq!(t.mips[0].v[..], [20000; 4]);
        assert!((t.sample_lod(0.3, 0.6, 1.0) - 20000.0 / R16_MAX).abs() < 1e-9);
        // past the chain the last level answers
        assert!((t.sample_lod(0.3, 0.6, 9.0) - 20000.0 / R16_MAX).abs() < 1e-9);
        // lod 0 is the plain bilinear sample
        assert!((t.sample_lod(0.25, 0.0, 0.0) - t.bilinear(1.0, 0.0)).abs() < 1e-12);
    }

    #[test]
    fn a_wide_footprint_smooths_the_detail_and_a_zero_one_does_not() {
        let mut f = field();
        let mut t = R16::new(
            64,
            64,
            (0..64 * 64)
                .map(|i| if (i % 64) % 2 == 0 { 0 } else { 65535 })
                .collect(),
        );
        set(&mut t, 0, 0);
        f.tiles[0] = Some(Arc::new(t));
        f.fractal_scale = 1.0;
        let (d, u, v) = ([1.0, 0.0, 0.0], 0.1003, 0.5);
        let sharp = f.detail(d, u, v, 0.0);
        let smooth = f.detail(d, u, v, 0.05);
        assert!(
            sharp.abs() > 100.0,
            "the stripes are full height in the tile: {sharp}"
        );
        assert!(
            smooth.abs() < 30.0,
            "a wide footprint reads the mean: {smooth}"
        );
    }

    #[test]
    fn a_coarse_sample_is_nearer_the_mean_of_its_cell_than_a_point_sample() {
        let mut f = field();
        // a tile of fine ripples (period 3 texels) over a slow ramp
        let t = R16::new(
            64,
            64,
            (0..64 * 64)
                .map(|i| (20000 + (i % 64) * 300 + if (i % 64) % 3 == 0 { 9000 } else { 0 }) as u16)
                .collect(),
        );
        f.tiles[0] = Some(Arc::new(t));
        f.fractal_scale = 1.0;
        let (d, u, v) = ([1.0, 0.0, 0.0], 0.1003, 0.5);
        // the half turn holds `hs` tiles of 64 texels: this footprint is about 12 texels wide
        let footprint = PI * 12.0 / (f.splat.1 as f64 / f.fractal_scale * 64.0);
        let mean: f64 = (0..24)
            .map(|i| {
                f.detail(
                    d,
                    u + (i as f64 - 11.5) * footprint / 24.0 / (2.0 * PI),
                    v,
                    0.0,
                )
            })
            .sum::<f64>()
            / 24.0;
        let point = (f.detail(d, u, v, 0.0) - mean).abs();
        let mip = (f.detail(d, u, v, footprint) - mean).abs();
        assert!(
            mip < point,
            "the filtered sample ({mip}) should be nearer the mean than the point sample ({point})"
        );
    }

    #[test]
    fn a_flat_tile_adds_its_scaled_height_on_both_sets() {
        let mut f = field();
        f.tiles[0] = Some(Arc::new(flat(65535)));
        f.g_scale = 0.5;
        assert!((f.detail([1.0, 0.0, 0.0], 0.1, 0.5, 0.0) - 500.0).abs() < 1e-6);
        let z: f64 = 0.9;
        let dir = [(1.0 - z * z).sqrt(), 0.0, z];
        let (u, v) = planet_uv(dir);
        assert!((f.detail(dir, u, v, 0.0) - 500.0).abs() < 1e-6);
    }

    #[test]
    fn a_missing_tile_adds_nothing() {
        assert_eq!(field().detail([1.0, 0.0, 0.0], 0.3, 0.5, 0.0), 0.0);
    }

    #[test]
    fn the_tangent_frame_is_orthonormal_with_north_up() {
        let a = [0.6, 0.8, 0.0];
        let (e, n) = tangent_frame(a);
        let dot = |p: [f64; 3], q: [f64; 3]| p[0] * q[0] + p[1] * q[1] + p[2] * q[2];
        assert!(dot(e, a).abs() < 1e-12 && dot(n, a).abs() < 1e-12 && dot(e, n).abs() < 1e-12);
        assert!((n[2] - 1.0).abs() < 1e-12);
        assert_eq!(tangent_frame([0.0, 0.0, 1.0]).0, [0.0, 1.0, 0.0]);
    }
}

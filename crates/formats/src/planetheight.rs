//! Terrain height of a planet or moon at any point: the global elevation map plus the per-class detail tiles.
//!
//! The rule is the engine's, as traced from the game: the base is the bilinear sample of the global R16
//! map, `(texel / 65535 - fNegativeOffsetWorld) * fScaleH`; the detail is the blend, over the four surrounding splat texels (smootherstep weights,
//! each with its random offset), of the class tiles `(t / 65535 - 0.5) * 2000`, in an equirectangular and a dual-paraboloid set mixed by the pole
//! weight, times `fGScale`. Not applied: the beach term and `bHemisphereMapping`.

use std::f64::consts::PI;
use std::sync::Arc;

/// The scale of a detail tile: `(t / 65535 - 0.5) * TILE_SPAN_M`.
const TILE_SPAN_M: f64 = 2000.0;
const R16_MAX: f64 = 65535.0;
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

/// An R16 image, row-major.
#[derive(Debug, Clone)]
pub struct R16 {
    pub w: usize,
    pub h: usize,
    pub v: Vec<u16>,
}

impl R16 {
    pub fn from_le(w: usize, h: usize, bytes: &[u8]) -> Option<R16> {
        if w == 0 || h == 0 || bytes.len() < w * h * 2 {
            return None;
        }
        Some(R16 { w, h, v: bytes.chunks_exact(2).take(w * h).map(|c| u16::from_le_bytes([c[0], c[1]])).collect() })
    }

    /// Bilinear at texel coordinates, both axes wrapped, 0 to 1.
    fn bilinear(&self, x: f64, y: f64) -> f64 {
        let (x0, y0) = (x.floor(), y.floor());
        let (fx, fy) = (x - x0, y - y0);
        let at = |i: i64, j: i64| self.v[j.rem_euclid(self.h as i64) as usize * self.w + i.rem_euclid(self.w as i64) as usize] as f64 / R16_MAX;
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
    pub classes: Vec<u8>,
    /// `randomOffset`, a byte per splat texel; empty when the engine would not use it.
    pub offsets: Vec<u8>,
    pub offsets_2d: bool,
    pub eco_blending: bool,
    /// The tile of each class (16 entries).
    pub tiles: Vec<Option<Arc<R16>>>,
}

fn smootherstep(f: f64) -> f64 {
    f * f * f * (f * (f * 6.0 - 15.0) + 10.0)
}

/// The engine's planet UV of a unit direction (the axis is +z).
pub fn planet_uv(d: [f64; 3]) -> (f64, f64) {
    (0.5 + (-d[1]).atan2(-d[0]) / (2.0 * PI), 0.5 - d[2].clamp(-1.0, 1.0).asin() / PI)
}

impl HeightField {
    /// The global map term, metres.
    pub fn base(&self, u: f64, v: f64) -> f64 {
        (self.elev.bilinear(u * self.elev.w as f64, v * self.elev.h as f64) - self.negative_offset) * self.scale_h
    }

    /// The detail term, metres (already times `fGScale`).
    pub fn detail(&self, d: [f64; 3], u: f64, v: f64) -> f64 {
        let (sw, sh) = self.splat;
        if sw == 0 || sh == 0 || self.classes.len() != sw * sh || self.fractal_scale == 0.0 {
            return 0.0;
        }
        let (sx, sy) = (u * sw as f64, v * sh as f64);
        let (x0, y0) = (sx.floor(), sy.floor());
        let (wx, wy) = if self.eco_blending { (smootherstep(sx - x0), smootherstep(sy - y0)) } else { (0.0, 0.0) };
        let corners = [(0i64, 0i64), (1, 0), (0, 1), (1, 1)].map(|(dx, dy)| {
            let i = (x0 as i64 + dx).rem_euclid(sw as i64) as usize + (y0 as i64 + dy).rem_euclid(sh as i64) as usize * sw;
            let off = match self.offsets.get(i) {
                Some(&b) if self.eco_blending => {
                    if self.offsets_2d {
                        ((b & NIBBLE_MASK) as f64 / NIBBLE_STEPS, (b >> 4) as f64 / NIBBLE_STEPS)
                    } else {
                        (b as f64 / BYTE_STEPS, b as f64 / BYTE_STEPS)
                    }
                }
                _ => (0.0, 0.0),
            };
            (self.tiles.get(self.classes[i] as usize & CLASS_MASK).and_then(|t| t.as_deref()), off)
        });
        let set = |cx: f64, cy: f64| {
            let h = corners.map(|(t, (ox, oy))| match t {
                Some(t) => (t.bilinear((cx + ox) * t.w as f64, (cy + oy) * t.h as f64) - 0.5) * TILE_SPAN_M,
                None => 0.0,
            });
            let r0 = h[0] * (1.0 - wx) + h[1] * wx;
            let r1 = h[2] * (1.0 - wx) + h[3] * wx;
            r0 * (1.0 - wy) + r1 * wy
        };
        let hs = sh as f64 / self.fractal_scale;
        let pole = (POLE_GAIN * d[2] * d[2] - POLE_BIAS).clamp(0.0, 1.0);
        let eq = if pole < 1.0 { set((EQUIRECT_STRETCH * hs * u).abs(), (hs * v).abs()) } else { 0.0 };
        let para = if pole > 0.0 {
            let k = if self.offsets_2d { PARABOLOID_GROW } else { 1.0 };
            let q = d[2].abs() + 1.0;
            set((hs * (d[0] / q * 0.5 + 0.5) * k).abs(), (hs * (d[1] / q * 0.5 + 0.5) * k).abs())
        } else {
            0.0
        };
        ((1.0 - pole) * eq + pole * para) * self.g_scale
    }

    /// The height above the terrain radius, metres, at the unit direction `d`.
    pub fn height(&self, d: [f64; 3]) -> f64 {
        let (u, v) = planet_uv(d);
        self.base(u, v) + self.detail(d, u, v)
    }
}

/// East and north unit vectors of the tangent plane at `a` (axis +z); at the poles east is +y.
pub fn tangent_frame(a: [f64; 3]) -> ([f64; 3], [f64; 3]) {
    let e = [-a[1], a[0], 0.0];
    let l = (e[0] * e[0] + e[1] * e[1]).sqrt();
    let e = if l < POLE_EPSILON { [0.0, 1.0, 0.0] } else { [e[0] / l, e[1] / l, 0.0] };
    let n = [a[1] * e[2] - a[2] * e[1], a[2] * e[0] - a[0] * e[2], a[0] * e[1] - a[1] * e[0]];
    (e, n)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flat(v: u16) -> R16 {
        R16 { w: 4, h: 4, v: vec![v; 16] }
    }

    fn field() -> HeightField {
        HeightField {
            elev: flat(49151),
            scale_h: 4096.0,
            negative_offset: 0.5,
            g_scale: 1.0,
            fractal_scale: 2.0,
            splat: (4, 4),
            classes: vec![0; 16],
            offsets: vec![0; 16],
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
    fn base_is_the_scaled_global_map() {
        let h = field().height([1.0, 0.0, 0.0]);
        assert!((h - (49151.0 / 65535.0 - 0.5) * 4096.0).abs() < 1e-6);
    }

    #[test]
    fn bilinear_wraps_in_both_axes() {
        let mut t = flat(0);
        t.v[3] = 65535;
        assert!((t.bilinear(3.5, 0.0) - 0.5).abs() < 1e-9);
        assert!((t.bilinear(-0.5, 0.0) - 0.5).abs() < 1e-9);
        assert!((t.bilinear(3.0, 3.5) - 0.5).abs() < 1e-9);
    }

    #[test]
    fn a_flat_tile_adds_its_scaled_height_on_both_sets() {
        let mut f = field();
        f.tiles[0] = Some(Arc::new(flat(65535)));
        f.g_scale = 0.5;
        assert!((f.detail([1.0, 0.0, 0.0], 0.1, 0.5) - 500.0).abs() < 1e-6);
        let z: f64 = 0.9;
        let dir = [(1.0 - z * z).sqrt(), 0.0, z];
        let (u, v) = planet_uv(dir);
        assert!((f.detail(dir, u, v) - 500.0).abs() < 1e-6);
    }

    #[test]
    fn a_missing_tile_adds_nothing() {
        assert_eq!(field().detail([1.0, 0.0, 0.0], 0.3, 0.5), 0.0);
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

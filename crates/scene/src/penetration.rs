//! "Which weapons reach which component": distances from a ship's hull model to its loadout components, the penetration numbers of
//! every ship gun, and what the ship's shield and armor do to a projectile.  The page evaluates them (it has the shield / armor sliders).
//!
//! Engine rules, from the SC reverse-engineering session's static analysis (2026-11-30).  Penetration (CONFIRMED, `CVehicle::OnHit`
//! 0x142b875d0, kBullet / kElectricArc): per damage type the depth is `penetrationParams.basePenetrationDistance` when that type's hit
//! damage is positive, else 0 (the amount of damage does not scale it).  The volume is a truncated cone from the entry point along the
//! shot, radius `nearRadius` at the entry to `farRadius` at that depth.  A part at depth `d` and perpendicular distance `p` (extent
//! `r`, cone radius `R`) is hit if `p < r + R`, with the damage times `1 - d / depth` (nothing from `d >= depth` on) and, when `r < p`,
//! times `1 - (p - r) / R`.  So aimed straight at a component it is reached iff `d < depth`: the radii add aim tolerance, not depth.
//! `v_enable_experimental_armor_pen` is registered 0 (CONFIRMED), so `armorPenetrationResistance` does not shorten the depth by default.
//!
//! Shields (CONFIRMED, `CSCItemShieldEmitter::ProcessHitOnShieldFaces` 0x143e37e30): a face with health passes `in * (1-R) * (1-A)`
//! per type, a face without passes `in`; A and R are lerps between two per-type arrays, A by face health / max.  INFERRED: that t = 1
//! selects `Max`, that the entries are in damage type order, that R's factor (unidentified, emitter +0x270) is 1.  No depth change
//! (CONFIRMED absent); a type passing nothing cannot penetrate.  UNKNOWN: whether a physical round is stopped at the shield surface.
//!
//! Armor with that cvar off (`CSCItemVehicleArmor` 0x143f7df10, CONFIRMED): a type is zeroed when its damage is at most
//! `armorDeflection x healthCurve(armor health)`; INFERRED: then x `damageMultiplier` while the armor has health, and that a zeroed
//! type cannot penetrate.  The health curve is unknown (the page assumes linear).
//!
//! Geometry.  "Hull" is the render and solid collision geometry of the ship record's model (doors, wings or turrets that are loadout
//! items are not part of it); a component is the render mesh of its item model at its default-loadout placement.  Items without a
//! readable model are measured to their placement point and flagged.  The minimum depth of a component ([`PenModel::entry`]) is the
//! least, over straight lines from it outwards, of the distance to the farthest hull surface crossed: what a shot along that line
//! travels after it first meets the ship.  The closest surface would be wrong, since the models hold inner walls right against the
//! components, and so would "faces visible from outside", since the render model has gaps (EMPIRICAL, Idris: an inner panel touching
//! a power plant is seen through one ray in 1024).  The collision geometry closes those gaps.

use serde_json::{json, Value};

use crate::builder::{build_scene_named, GeoSource, Options};
use crate::dynv::*;
use crate::itemstats::{comp, damage, ItemStats, CATEGORIES, DAMAGE_TYPES};
use crate::materials::MatRegistry;
use crate::ships::{Mat, Ships};
use crate::swaps::PoolItem;
use p4k::P4k;
use rayon::prelude::*;

pub type V = [f64; 3];
pub type Tri = [V; 3];

fn sub(a: V, b: V) -> V {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn add(a: V, b: V) -> V {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}
fn mul(a: V, k: f64) -> V {
    [a[0] * k, a[1] * k, a[2] * k]
}
fn dot(a: V, b: V) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn cross(a: V, b: V) -> V {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}
fn d2(a: V, b: V) -> f64 {
    let d = sub(a, b);
    dot(d, d)
}

/// Closest point of triangle `t` to `p` (Ericson, Real-Time Collision Detection 5.1.5).
pub fn closest_on_triangle(p: V, t: &Tri) -> V {
    let [a, b, c] = *t;
    let (ab, ac, ap) = (sub(b, a), sub(c, a), sub(p, a));
    let (d1, d2_) = (dot(ab, ap), dot(ac, ap));
    if d1 <= 0.0 && d2_ <= 0.0 {
        return a;
    }
    let bp = sub(p, b);
    let (d3, d4) = (dot(ab, bp), dot(ac, bp));
    if d3 >= 0.0 && d4 <= d3 {
        return b;
    }
    let vc = d1 * d4 - d3 * d2_;
    if vc <= 0.0 && d1 >= 0.0 && d3 <= 0.0 {
        return add(a, mul(ab, d1 / (d1 - d3)));
    }
    let cp = sub(p, c);
    let (d5, d6) = (dot(ab, cp), dot(ac, cp));
    if d6 >= 0.0 && d5 <= d6 {
        return c;
    }
    let vb = d5 * d2_ - d1 * d6;
    if vb <= 0.0 && d2_ >= 0.0 && d6 <= 0.0 {
        return add(a, mul(ac, d2_ / (d2_ - d6)));
    }
    let va = d3 * d6 - d5 * d4;
    if va <= 0.0 && (d4 - d3) >= 0.0 && (d5 - d6) >= 0.0 {
        return add(b, mul(sub(c, b), (d4 - d3) / ((d4 - d3) + (d5 - d6))));
    }
    let k = va + vb + vc;
    if k.abs() < 1e-30 {
        return a; // degenerate triangle
    }
    add(a, add(mul(ab, vb / k), mul(ac, vc / k)))
}

/// Closest points of the segments `p1 q1` and `p2 q2` (Ericson 5.1.9).
fn closest_segments(p1: V, q1: V, p2: V, q2: V) -> (V, V) {
    let (u, v, r) = (sub(q1, p1), sub(q2, p2), sub(p1, p2));
    let (a, e, f) = (dot(u, u), dot(v, v), dot(v, r));
    let (mut s, mut t);
    if a <= 1e-18 {
        s = 0.0;
        t = if e <= 1e-18 {
            0.0
        } else {
            (f / e).clamp(0.0, 1.0)
        };
    } else {
        let c = dot(u, r);
        if e <= 1e-18 {
            t = 0.0;
            s = (-c / a).clamp(0.0, 1.0);
        } else {
            let b = dot(u, v);
            let den = a * e - b * b;
            s = if den > 1e-18 {
                ((b * f - c * e) / den).clamp(0.0, 1.0)
            } else {
                0.0
            };
            t = (b * s + f) / e;
            if t < 0.0 {
                t = 0.0;
                s = (-c / a).clamp(0.0, 1.0);
            } else if t > 1.0 {
                t = 1.0;
                s = ((b - c) / a).clamp(0.0, 1.0);
            }
        }
    }
    (add(p1, mul(u, s)), add(p2, mul(v, t)))
}

/// Parameter `t >= 0` where the ray `o + t d` meets the triangle (either side), or None (Moller-Trumbore).
pub fn ray_triangle(o: V, d: V, t: &Tri) -> Option<f64> {
    let (e1, e2) = (sub(t[1], t[0]), sub(t[2], t[0]));
    let p = cross(d, e2);
    let det = dot(e1, p);
    if det.abs() < 1e-14 {
        return None;
    }
    let s = sub(o, t[0]);
    let u = dot(s, p) / det;
    if !(-1e-9..=1.0 + 1e-9).contains(&u) {
        return None;
    }
    let q = cross(s, e1);
    let v = dot(d, q) / det;
    if v < -1e-9 || u + v > 1.0 + 1e-9 {
        return None;
    }
    let k = dot(e2, q) / det;
    (k >= 0.0).then_some(k)
}

/// `(distance squared, point on a, point on b)` of two triangles; 0 when they intersect.
fn triangle_pair(a: &Tri, b: &Tri) -> (f64, V, V) {
    // an edge of one crossing the other
    for (x, y) in [(a, b), (b, a)] {
        for i in 0..3 {
            let (p, q) = (x[i], x[(i + 1) % 3]);
            if let Some(k) = ray_triangle(p, sub(q, p), y) {
                if k <= 1.0 {
                    let h = add(p, mul(sub(q, p), k));
                    return (0.0, h, h);
                }
            }
        }
    }
    let mut best = (f64::INFINITY, a[0], b[0]);
    let mut take = |pa: V, pb: V| {
        let d = d2(pa, pb);
        if d < best.0 {
            best = (d, pa, pb);
        }
    };
    for i in 0..3 {
        take(a[i], closest_on_triangle(a[i], b));
        take(closest_on_triangle(b[i], a), b[i]);
        for j in 0..3 {
            let (pa, pb) = closest_segments(a[i], a[(i + 1) % 3], b[j], b[(j + 1) % 3]);
            take(pa, pb);
        }
    }
    best
}

#[derive(Clone, Copy)]
struct Box3 {
    lo: V,
    hi: V,
}

impl Box3 {
    fn of(tris: &[Tri]) -> Box3 {
        let mut b = Box3 {
            lo: [f64::INFINITY; 3],
            hi: [f64::NEG_INFINITY; 3],
        };
        for p in tris.iter().flatten() {
            for k in 0..3 {
                b.lo[k] = b.lo[k].min(p[k]);
                b.hi[k] = b.hi[k].max(p[k]);
            }
        }
        b
    }
    fn size(&self) -> f64 {
        d2(self.lo, self.hi)
    }
    /// squared distance to another box (0 when they overlap)
    fn gap2(&self, o: &Box3) -> f64 {
        (0..3)
            .map(|k| {
                (o.lo[k] - self.hi[k])
                    .max(self.lo[k] - o.hi[k])
                    .max(0.0)
                    .powi(2)
            })
            .sum()
    }
    fn hit_by(&self, o: V, d: V, max: f64) -> bool {
        let (mut near, mut far) = (0.0f64, max);
        for k in 0..3 {
            if d[k].abs() < 1e-15 {
                if o[k] < self.lo[k] || o[k] > self.hi[k] {
                    return false;
                }
                continue;
            }
            let (a, b) = ((self.lo[k] - o[k]) / d[k], (self.hi[k] - o[k]) / d[k]);
            near = near.max(a.min(b));
            far = far.min(a.max(b));
        }
        near <= far + 1e-9
    }
}

struct Node {
    b: Box3,
    first: usize,
    n: usize,
    /// index of the right child (the left one follows the node); 0 = leaf
    right: usize,
}

/// A triangle soup with a bounding-volume tree: closest point, ray hit and closest pair of two soups.
pub struct Bvh {
    tris: Vec<Tri>,
    nodes: Vec<Node>,
}

const LEAF: usize = 4;
/// lines tried from each sample point of [`PenModel::entry`]
const DIRECTIONS: usize = 512;
/// points of a component's surface that [`PenModel::entry`] starts from
const SAMPLES: usize = 384;
/// of those, the best that [`PenModel::entry`] refines
const REFINED: usize = 16;

impl Bvh {
    pub fn new(mut tris: Vec<Tri>) -> Bvh {
        let mut nodes = vec![];
        if !tris.is_empty() {
            let n = tris.len();
            Self::split(&mut tris, 0, n, &mut nodes);
        }
        Bvh { tris, nodes }
    }

    fn split(tris: &mut [Tri], first: usize, n: usize, nodes: &mut Vec<Node>) {
        let slice = &mut tris[first..first + n];
        let b = Box3::of(slice);
        let at = nodes.len();
        nodes.push(Node {
            b,
            first,
            n,
            right: 0,
        });
        if n <= LEAF {
            return;
        }
        let axis = (0..3)
            .max_by(|&i, &j| (b.hi[i] - b.lo[i]).total_cmp(&(b.hi[j] - b.lo[j])))
            .unwrap_or(0);
        let mid = n / 2;
        slice.select_nth_unstable_by(mid, |x, y| {
            (x[0][axis] + x[1][axis] + x[2][axis])
                .total_cmp(&(y[0][axis] + y[1][axis] + y[2][axis]))
        });
        Self::split(tris, first, mid, nodes);
        nodes[at].right = nodes.len();
        Self::split(tris, first + mid, n - mid, nodes);
    }

    pub fn is_empty(&self) -> bool {
        self.tris.is_empty()
    }

    pub fn len(&self) -> usize {
        self.tris.len()
    }

    /// `(distance, closest point)` of the soup to `p`; None when empty.
    pub fn closest(&self, p: V) -> Option<(f64, V)> {
        let probe = Bvh::new(vec![[p, p, p]]);
        self.pair(&probe).map(|(d, a, _)| (d, a))
    }

    /// `(distance, point on self, point on other)`, the exact minimum over all triangle pairs (branch and bound); None when either
    /// soup is empty.
    pub fn pair(&self, other: &Bvh) -> Option<(f64, V, V)> {
        if self.is_empty() || other.is_empty() {
            return None;
        }
        let mut best = (f64::INFINITY, [0.0; 3], [0.0; 3]);
        let mut stack = vec![(0usize, 0usize)];
        while let Some((i, j)) = stack.pop() {
            let (x, y) = (&self.nodes[i], &other.nodes[j]);
            if x.b.gap2(&y.b) >= best.0 {
                continue;
            }
            if x.right == 0 && y.right == 0 {
                for a in &self.tris[x.first..x.first + x.n] {
                    for b in &other.tris[y.first..y.first + y.n] {
                        let r = if b[0] == b[1] && b[1] == b[2] {
                            let q = closest_on_triangle(b[0], a);
                            (d2(q, b[0]), q, b[0])
                        } else {
                            triangle_pair(a, b)
                        };
                        if r.0 < best.0 {
                            best = r;
                        }
                    }
                }
                continue;
            }
            let down_x = y.right == 0 || (x.right != 0 && x.b.size() >= y.b.size());
            let mut kids = if down_x {
                [(i + 1, j), (x.right, j)]
            } else {
                [(i, j + 1), (i, y.right)]
            };
            // the nearer pair goes on top of the stack
            if self.nodes[kids[0].0].b.gap2(&other.nodes[kids[0].1].b)
                < self.nodes[kids[1].0].b.gap2(&other.nodes[kids[1].1].b)
            {
                kids.swap(0, 1);
            }
            stack.extend(kids);
        }
        best.0.is_finite().then(|| (best.0.sqrt(), best.1, best.2))
    }

    /// Farthest `t` where the ray `o + t d` hits the soup, 0 when it hits nothing; gives up as soon as it has one `>= limit`.
    pub fn farthest(&self, o: V, d: V, limit: f64) -> f64 {
        let mut best = 0.0f64;
        let mut stack = if self.is_empty() {
            vec![]
        } else {
            vec![0usize]
        };
        while let Some(i) = stack.pop() {
            let x = &self.nodes[i];
            if !x.b.hit_by(o, d, f64::INFINITY) {
                continue;
            }
            if x.right == 0 {
                for t in &self.tris[x.first..x.first + x.n] {
                    best = ray_triangle(o, d, t).map_or(best, |k| best.max(k));
                }
                if best >= limit {
                    break;
                }
            } else {
                stack.extend([i + 1, x.right]);
            }
        }
        best
    }

    /// Nearest `t` where the ray `o + t d` hits the soup.
    pub fn raycast(&self, o: V, d: V) -> Option<f64> {
        let mut best = f64::INFINITY;
        let mut stack = if self.is_empty() {
            vec![]
        } else {
            vec![0usize]
        };
        while let Some(i) = stack.pop() {
            let x = &self.nodes[i];
            if !x.b.hit_by(o, d, best) {
                continue;
            }
            if x.right == 0 {
                for t in &self.tris[x.first..x.first + x.n] {
                    if let Some(k) = ray_triangle(o, d, t) {
                        best = best.min(k);
                    }
                }
            } else {
                stack.extend([i + 1, x.right]);
            }
        }
        best.is_finite().then_some(best)
    }
}

/// Up to `n` points of the surface of `tris` (corners and centres), spread out: each is the one farthest from those already taken.
fn spread(tris: &[Tri], n: usize) -> Vec<V> {
    let all: Vec<V> = tris
        .iter()
        .flat_map(|t| [t[0], t[1], t[2], mul(add(add(t[0], t[1]), t[2]), 1.0 / 3.0)])
        .collect();
    let mut gap = vec![f64::INFINITY; all.len()];
    let mut out = vec![];
    let mut next = 0;
    while out.len() < n && next < all.len() {
        let p = all[next];
        out.push(p);
        let mut far = 0.0;
        next = all.len();
        for (i, g) in gap.iter_mut().enumerate() {
            *g = g.min(d2(all[i], p));
            if *g > far {
                (far, next) = (*g, i);
            }
        }
    }
    out
}

/// One ship gun's ammunition penetration.
#[derive(Debug, Clone)]
pub struct PenWeapon {
    pub cls: String,
    pub name: String,
    pub size: Option<i64>,
    pub distance: f64,
    pub near: f64,
    pub far: f64,
    /// projectile damage of one pellet, in [`crate::itemstats::DAMAGE_TYPES`] order
    pub damage: [f64; 6],
}

impl PenWeapon {
    pub fn to_json(&self) -> Value {
        json!({"cls": self.cls, "name": self.name, "size": self.size, "distance": self.distance, "near": self.near, "far": self.far,
               "damage": self.damage})
    }
}

fn per_type(d: &[(&str, f64)]) -> [f64; 6] {
    DAMAGE_TYPES.map(|t| d.iter().find(|(k, _)| *k == t).map_or(0.0, |(_, v)| *v))
}

/// Every ship gun (`WeaponGun` of the swap pool) whose ammunition has penetration numbers, one row per distinct (name, size, numbers),
/// deepest first.  Missiles and bombs are explosions, not penetration, and FPS weapons are not listed.
pub fn ship_weapons(stats: &ItemStats, pool: &[PoolItem]) -> Vec<PenWeapon> {
    let mut out: Vec<PenWeapon> = vec![];
    for it in pool.iter().filter(|i| i.atype == "WeaponGun") {
        let lc = it.cls.to_lowercase();
        if lc.contains("template") || lc.contains("_test") || lc.contains("test_") {
            continue;
        }
        let Some(data) = stats.record(&it.cls, 14) else {
            continue;
        };
        let mut cont = comp(&data, "SAmmoContainerComponentParams").clone();
        if !truthy(&cont) {
            let mag = stats.rref(
                g(
                    comp(&data, "SCItemWeaponComponentParams"),
                    "ammoContainerRecord",
                ),
                6,
            );
            cont = mag.map_or(Value::Null, |m| {
                comp(&m, "SAmmoContainerComponentParams").clone()
            });
        }
        let Some(ammo) = stats.rref(g(&cont, "ammoParamsRecord"), 14) else {
            continue;
        };
        let proj = g(&ammo, "projectileParams");
        let pen = g(proj, "penetrationParams");
        let num = |k: &str| g(pen, k).as_f64().unwrap_or(0.0);
        let (distance, near, far) = (
            num("basePenetrationDistance"),
            num("nearRadius"),
            num("farRadius"),
        );
        if distance <= 0.0 {
            // nothing is damaged past the entry point
            continue;
        }
        let name = stats.identity(&it.cls)["name"]
            .as_str()
            .unwrap_or(&it.cls)
            .to_string();
        let w = PenWeapon {
            cls: it.cls.clone(),
            name,
            size: it.size,
            distance,
            near,
            far,
            damage: per_type(&damage(g(proj, "damage"))),
        };
        if w.damage.iter().all(|&d| d <= 0.0) {
            continue; // a type without hit damage has no penetration depth
        }
        if !out.iter().any(|o| {
            o.name == w.name
                && o.size == w.size
                && o.distance == w.distance
                && o.near == w.near
                && o.far == w.far
                && o.damage == w.damage
        }) {
            out.push(w);
        }
    }
    out.sort_by(|a, b| {
        b.distance
            .total_cmp(&a.distance)
            .then_with(|| a.name.cmp(&b.name))
    });
    out
}

/// First node of an annotated loadout tree ([`crate::swaps::ShipSwaps::tree`]) whose `type` is `typ` and that holds an item.
fn node<'v>(nodes: &'v [Value], typ: &str) -> Option<&'v Value> {
    nodes.iter().find_map(|n| {
        let here =
            n["type"].as_str() == Some(typ) && n["cls"].as_str().is_some_and(|c| !c.is_empty());
        here.then_some(n)
            .or_else(|| node(n["children"].as_array().map_or(&[][..], |a| a), typ))
    })
}

/// What the loadout's shield generator and armor do to a projectile (module docs): `{shield: {name, absorb: [[min, max]; 6],
/// resist: [[min, max]; 6]} | null, armor: {name, deflection: [6], mult: [6]} | null}`, arrays in damage type order.  The first shield
/// generator stands for all of them.
pub fn defence(ships: &Ships, stats: &ItemStats, tree: &[Value]) -> Value {
    let pick = |typ: &str| node(tree, typ).and_then(|n| n["cls"].as_str());
    let shield = pick("Shield").and_then(|cls| {
        let data = stats.record(cls, 8)?;
        let sc = comp(&data, "SCItemShieldGeneratorParams");
        let range = |key: &str| {
            let list = g(sc, key).as_array().cloned().unwrap_or_default();
            let num = |i: usize, k: &str| list.get(i).and_then(|e| g(e, k).as_f64()).unwrap_or(0.0);
            std::array::from_fn::<_, 6, _>(|i| [num(i, "Min"), num(i, "Max")])
        };
        truthy(sc)
            .then(|| json!({"name": stats.identity(cls)["name"], "absorb": range("ShieldAbsorption"), "resist": range("ShieldResistance")}))
    });
    let armor = pick("Armor").and_then(|cls| {
        let a = crate::hull::armor_item(ships, cls)?;
        let of = |key: &str, d: f64| DAMAGE_TYPES.map(|t| a[key][t.to_lowercase()].as_f64().unwrap_or(d));
        Some(json!({"name": stats.identity(cls)["name"], "deflection": of("deflection", 0.0), "mult": of("mult", 1.0)}))
    });
    json!({"shield": shield, "armor": armor})
}

/// A placed component to measure to.
pub struct Component {
    pub cls: String,
    pub name: String,
    pub port: String,
    pub category: String,
    pub size: Value,
    pub centre: V,
    pub mesh: Bvh,
    /// no readable model: measured to the placement point
    pub point_only: bool,
}

/// The hull and the components of one ship loadout.
pub struct PenModel {
    /// render and solid collision faces of the hull model
    pub hull: Bvh,
    pub components: Vec<Component>,
}

fn place(m: &Mat, v: V) -> V {
    [0, 1, 2].map(|r| m[4 * r] * v[0] + m[4 * r + 1] * v[1] + m[4 * r + 2] * v[2] + m[4 * r + 3])
}

/// Render triangles of a model path as written in a record, placed by `m`, with `solid` also those of its collision geometry that
/// stops things (not interaction proxies, shield volumes or no-collide parts); empty when it cannot be read.
fn model_tris(p4k: &P4k, path: &str, m: &Mat, reg: &mut MatRegistry, solid: bool) -> Vec<Tri> {
    let key = crate::ships::data_key(path);
    let ext = if key.ends_with(".cga") {
        ".cga"
    } else {
        ".cgf"
    };
    let Some(&i) = p4k.lower_index(ext).map.get(key.as_str()) else {
        return vec![];
    };
    let opts = Options {
        with_collision: solid,
        with_frames: false,
        ..Options::default()
    };
    let Ok((_, parts)) = build_scene_named(&GeoSource::new(p4k), &p4k.entries[i].name, &opts, reg)
    else {
        return vec![];
    };
    let mut out = vec![];
    let passable = |c: &Option<String>| matches!(c.as_deref(), Some("ip" | "shield" | "nocollide"));
    for part in parts
        .iter()
        .filter(|p| p.kind == "render" || (solid && !passable(&p.cls)))
    {
        for t in &part.tris {
            let v = [0, 1, 2].map(|k| part.verts.get(t[k] as usize).map(|&v| place(m, v)));
            if let [Some(a), Some(b), Some(c)] = v {
                out.push([a, b, c]);
            }
        }
    }
    out
}

impl PenModel {
    /// Builds the model of ship `cls` with loadout `swaps`.  Errors when the ship has no readable hull model.
    pub fn build(
        ships: &Ships,
        stats: &ItemStats,
        cls: &str,
        swaps: Option<&std::collections::HashMap<String, String>>,
    ) -> Result<PenModel, String> {
        let rec = ships
            .ship_record(cls)
            .ok_or_else(|| format!("no vehicle component: {cls}"))?;
        let path = rec.geometry.ok_or("the ship record names no hull model")?;
        let mut reg = MatRegistry::with_options(ships.p4k, 256, true, true);
        reg.items = Some(ships.items as &dyn crate::items::ItemMaterialSource);
        let identity = [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0];
        let hull = Bvh::new(model_tris(ships.p4k, &path, &identity, &mut reg, true));
        if hull.is_empty() {
            return Err(format!("the hull model {path} cannot be read"));
        }
        let mut unplaced = 0;
        let mut components = vec![];
        for it in ships.loadout_items(cls, &mut unplaced, swaps, None) {
            let id = stats.identity(&it.cls);
            let centre = [it.matrix[3], it.matrix[7], it.matrix[11]];
            let mut tris = model_tris(ships.p4k, &it.geo, &it.matrix, &mut reg, false);
            let point_only = tris.is_empty();
            if point_only {
                tris.push([centre; 3]);
            }
            components.push(Component {
                name: id["name"].as_str().unwrap_or(&it.cls).to_string(),
                category: id["category"].as_str().unwrap_or("other").to_string(),
                size: id["size"].clone(),
                cls: it.cls,
                port: it.port,
                centre,
                mesh: Bvh::new(tris),
                point_only,
            });
        }
        Ok(PenModel { hull, components })
    }

    /// Per component `(distance, point on the hull, point on the component)`: the minimum depth ([`PenModel::entry`]), or from `from`.
    pub fn distances(&self, from: Option<V>) -> Vec<(f64, V, V)> {
        self.distances_of(&(0..self.components.len()).collect::<Vec<_>>(), from)
    }

    /// [`PenModel::distances`] of the components `ids` (indices into `components`, all in range), in that order.
    pub fn distances_of(&self, ids: &[usize], from: Option<V>) -> Vec<(f64, V, V)> {
        let probe = from.map(|p| Bvh::new(vec![[p, p, p]]));
        ids.par_iter()
            .map(|&i| &self.components[i])
            .map(|c| {
                let found = match &probe {
                    Some(p) => c.mesh.pair(p).map(|(d, on_c, on_h)| (d, on_h, on_c)),
                    None => self.entry(&c.mesh),
                };
                found.unwrap_or((f64::INFINITY, c.centre, c.centre))
            })
            .collect()
    }

    /// The shallowest straight way into the ship to `mesh`: `(depth, entry point on the hull, point on the component)`, where depth is
    /// the distance from the component point to the farthest hull surface along the line (module docs), 0 when a line meets none.
    /// Sampled ([`SAMPLES`] points, [`DIRECTIONS`] lines each, then the best line is nudged), so it can miss a narrower way in.
    pub fn entry(&self, mesh: &Bvh) -> Option<(f64, V, V)> {
        let unit = |v: V| mul(v, 1.0 / dot(v, v).sqrt());
        // evenly spread directions (Fibonacci sphere)
        let directions: Vec<V> = (0..DIRECTIONS)
            .map(|k| {
                let z = 1.0 - (2 * k + 1) as f64 / DIRECTIONS as f64;
                let a = k as f64 * 2.399_963_229_728_653;
                let r = (1.0 - z * z).sqrt();
                [r * a.cos(), r * a.sin(), z]
            })
            .collect();
        let mut found: Vec<(f64, V, V)> = spread(&mesh.tris, SAMPLES)
            .par_iter()
            .map(|&p| {
                directions
                    .iter()
                    .fold((f64::INFINITY, p, [0.0, 0.0, 1.0]), |best, &u| {
                        let depth = self.hull.farthest(p, u, best.0);
                        if depth < best.0 {
                            (depth, p, u)
                        } else {
                            best
                        }
                    })
            })
            .collect();
        found.sort_by(|a, b| a.0.total_cmp(&b.0));
        found.truncate(REFINED);
        let (depth, p, u) = found
            .into_par_iter()
            .map(|(mut depth, p, mut u)| {
                let mut step = 0.08;
                while step > 0.002 && depth > 0.0 {
                    let side = unit(cross(
                        u,
                        if u[2].abs() < 0.9 {
                            [0.0, 0.0, 1.0]
                        } else {
                            [1.0, 0.0, 0.0]
                        },
                    ));
                    let up = cross(u, side);
                    let better = [side, mul(side, -1.0), up, mul(up, -1.0)]
                        .into_iter()
                        .find_map(|o| {
                            let v = unit(add(u, mul(o, step)));
                            let d = self.hull.farthest(p, v, depth);
                            (d < depth - 1e-6).then_some((d, v))
                        });
                    match better {
                        Some((d, v)) => (depth, u) = (d, v),
                        None => step /= 2.0,
                    }
                }
                (depth, p, u)
            })
            .min_by(|a, b| a.0.total_cmp(&b.0))?;
        Some((depth, add(p, mul(u, depth)), p))
    }

    fn describe(&self, id: usize) -> Value {
        let c = &self.components[id];
        json!({"id": id, "cls": c.cls, "name": c.name, "port": c.port, "category": c.category, "size": c.size, "approx": c.point_only})
    }

    /// What there is to measure, without measuring: `{components: [{id, cls, name, port, category, size, approx}], categories:
    /// [[id, label]]}`, the categories in the loadout tree's order.
    pub fn list(&self) -> Value {
        let categories: Vec<Value> = CATEGORIES
            .iter()
            .map(|(id, label)| json!([id, label]))
            .collect();
        json!({"components": (0..self.components.len()).map(|i| self.describe(i)).collect::<Vec<_>>(), "categories": categories})
    }

    /// The feed: `{point, components: [{<describe>, d, from, to}], weapons}` for the components `ids`.  Which weapons reach a
    /// distance is left to the page, because it depends on its shield and armor settings ([`defence`]).
    pub fn report(&self, weapons: &[PenWeapon], ids: &[usize], from: Option<V>) -> Value {
        let comps: Vec<Value> = ids
            .iter()
            .zip(self.distances_of(ids, from))
            .map(|(&i, (d, a, b))| {
                let mut o = self.describe(i);
                o["d"] = json!(d);
                o["from"] = json!(a);
                o["to"] = json!(b);
                o
            })
            .collect();
        json!({"point": from, "components": comps, "weapons": weapons.iter().map(PenWeapon::to_json).collect::<Vec<_>>()})
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const T: Tri = [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]];

    #[test]
    fn point_and_ray() {
        assert_eq!(
            closest_on_triangle([0.25, 0.25, 2.0], &T),
            [0.25, 0.25, 0.0]
        );
        assert_eq!(closest_on_triangle([-1.0, -1.0, 0.0], &T), [0.0; 3]);
        assert_eq!(
            ray_triangle([0.2, 0.2, 5.0], [0.0, 0.0, -1.0], &T),
            Some(5.0)
        );
        assert_eq!(ray_triangle([2.0, 2.0, 5.0], [0.0, 0.0, -1.0], &T), None);
    }

    #[test]
    fn pair_edge_edge_and_crossing() {
        // two thin triangles whose closest points are inside edges: no vertex query would find them
        let a = [[-1.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, -1.0]];
        let b = [[0.0, -1.0, 2.0], [0.0, 1.0, 2.0], [0.0, 0.0, 3.0]];
        assert!((triangle_pair(&a, &b).0 - 4.0).abs() < 1e-12);
        let c = [[0.2, 0.2, -1.0], [0.2, 0.2, 1.0], [0.3, 0.3, 1.0]];
        assert_eq!(triangle_pair(&T, &c).0, 0.0);
    }

    #[test]
    fn tree_matches_brute_force() {
        let tri = |x: f64, y: f64, z: f64| [[x, y, z], [x + 0.5, y, z + 0.1], [x, y + 0.5, z]];
        let a: Vec<Tri> = (0..200)
            .map(|i| tri((i % 20) as f64, (i / 20) as f64, ((i * 7) % 5) as f64 * 0.2))
            .collect();
        let b: Vec<Tri> = (0..30)
            .map(|i| {
                tri(
                    3.3 + (i % 6) as f64 * 0.4,
                    2.1 + (i / 6) as f64 * 0.3,
                    4.0 + (i % 3) as f64,
                )
            })
            .collect();
        let brute = a
            .iter()
            .flat_map(|x| b.iter().map(move |y| triangle_pair(x, y).0))
            .fold(f64::INFINITY, f64::min)
            .sqrt();
        let (ta, tb) = (Bvh::new(a), Bvh::new(b));
        assert!((ta.pair(&tb).unwrap().0 - brute).abs() < 1e-9);
        let (d, p) = ta.closest([0.1, 0.1, 10.0]).unwrap();
        assert!((d2(p, [0.1, 0.1, 10.0]).sqrt() - d).abs() < 1e-9);
        assert!(ta
            .raycast([0.1, 0.1, 10.0], [0.0, 0.0, -1.0])
            .is_some_and(|t| t > 9.0 && t < 10.0));
    }

    /// an inner box around the component and an outer one with a hole in one face: the depth is to the outer skin, and 0 only along
    /// a line that really leaves through nothing
    #[test]
    fn entry_depth_ignores_inner_walls() {
        let face = |axis: usize, at: f64, h: f64| {
            let p = |u: f64, v: f64| {
                let mut q = [0.0; 3];
                q[axis] = at;
                q[(axis + 1) % 3] = u;
                q[(axis + 2) % 3] = v;
                q
            };
            [
                [p(-h, -h), p(h, -h), p(h, h)],
                [p(-h, -h), p(h, h), p(-h, h)],
            ]
        };
        let cube =
            |h: f64| (0..3).flat_map(move |a| [-h, h].into_iter().flat_map(move |s| face(a, s, h)));
        // outer skin 3 m out, except +x which is 2 m out
        let outer = (0..3).flat_map(|a| {
            [-3.0, 3.0]
                .into_iter()
                .filter(move |&s| a != 0 || s < 0.0)
                .flat_map(move |s| face(a, s, 3.0))
        });
        let hull: Vec<Tri> = cube(1.0).chain(outer).chain(face(0, 2.0, 3.0)).collect();
        let model = PenModel {
            hull: Bvh::new(hull),
            components: vec![],
        };
        let part = Bvh::new(vec![[[0.0, 0.0, 0.0]; 3]]);
        let (d, on_hull, _) = model.entry(&part).unwrap();
        assert!(
            (d - 2.0).abs() < 1e-3 && (on_hull[0] - 2.0).abs() < 1e-3,
            "{d} {on_hull:?}"
        );
    }

    /// Real archive: the Gladius' power plant sits inside the outer hull, a mounted thruster on it, and guns have penetration numbers.
    #[test]
    fn real_archive_gladius() {
        let Ok(path) = std::env::var("P4K_PATH") else {
            return;
        };
        let Ok(p4k) = P4k::open(std::path::Path::new(&path)) else {
            return;
        };
        let Ok(items) = crate::itemmaterials::ItemMaterials::load(&p4k) else {
            return;
        };
        let stats = ItemStats::new(&items, &p4k);
        let ships = Ships::new(&items, &p4k);
        let model = PenModel::build(&ships, &stats, "AEGS_Gladius", None).unwrap();
        let weapons = ship_weapons(&stats, crate::swaps::SwapIndex::new(&items).pool());
        assert!(
            weapons.len() > 20
                && weapons
                    .iter()
                    .all(|w| w.distance > 0.0 && w.damage.iter().sum::<f64>() > 0.0)
        );
        let index = crate::swaps::SwapIndex::new(&items);
        let tree = crate::swaps::ShipSwaps::new(&items, &stats, &p4k, &index, &ships)
            .tree("AEGS_Gladius", &Default::default());
        let def = defence(&ships, &stats, &tree);
        // a shield lets part of a physical round through and (EMPIRICAL) none of an energy one; the armor has numbers
        assert!(
            def["shield"]["absorb"][0][1].as_f64().unwrap() < 1.0,
            "{def}"
        );
        assert!(def["armor"]["mult"][0].as_f64().unwrap() > 0.0, "{def}");
        let found = model.distances(None);
        let of = |port: &str| {
            found[model
                .components
                .iter()
                .position(|c| c.port == port)
                .unwrap()]
            .0
        };
        assert!(of("hardpoint_power_plant") > 0.1 && of("hardpoint_power_plant") < 1.0);
        assert!(of("hardpoint_thruster_main_left") < 0.01);
        // inner panels touch this one, and the render model alone leaks past them
        let idris = PenModel::build(&ships, &stats, "AEGS_Idris_M", None).unwrap();
        let at = idris
            .components
            .iter()
            .position(|c| c.port == "hardpoint_powerplant_01")
            .unwrap();
        let d = idris.distances_of(&[at], None)[0].0;
        assert!(d > 0.15 && d < 0.5, "{d}");
    }

    #[test]
    fn damage_by_type_and_loadout_nodes() {
        assert_eq!(
            per_type(&[("Energy", 3.0), ("Physical", 1.0)]),
            [1.0, 3.0, 0.0, 0.0, 0.0, 0.0]
        );
        let tree = [
            json!({"type": "Turret", "cls": "t", "children": [{"type": "Shield", "cls": ""}, {"type": "Shield", "cls": "s"}]}),
        ];
        assert_eq!(node(&tree, "Shield").unwrap()["cls"], "s");
        assert!(node(&tree, "Armor").is_none());
    }
}

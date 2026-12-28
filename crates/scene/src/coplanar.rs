//! Surfaces of one mesh that lie in one plane under different materials (a painted band or a plate laid on a wall as faces of its own): a
//! viewer draws them at one depth and they flicker.  The smaller material's faces are moved off the larger one's by a millimetre along their
//! own normal, so that the same one is in front from every side it is seen.

use std::collections::HashMap;
use std::ops::Range;

use p4k_formats::ivo::V3;
use rayon::prelude::*;

/// How far a face is moved off the one under it (metres).
const LIFT_M: f64 = 1e-3;
/// How far apart two planes still count as one (metres), and how near to parallel their normals are.
const PLANE_M: f64 = 5e-4;
const PARALLEL: f64 = 0.9999;
/// Twice the area below which a face is left alone (square metres): too small to be seen flickering.
const MIN_DOUBLE_AREA: f64 = 2e-4;
/// The side of a cell of the search grid in a plane (metres), and the step of the distances the planes are filed by.
const CELL_M: f64 = 2.0;
const DISTANCE_STEP_M: f64 = 2e-3;
/// How far from the middle towards each corner the other points a face is tried at lie.
const TOWARDS_CORNER: f64 = 0.7;

/// The vertices and faces of the parts of one material.
pub struct Surface<'a> {
    pub parts: Vec<(&'a mut Vec<V3>, &'a [[u32; 3]])>,
}

/// The most cells a filed face spans in each direction of its plane: a larger one is filed in cells twice as large, as often as
/// needed. Without this a mesh of large faces (an asteroid kilometres across) took gigabytes for the cells alone.
const MAX_SPAN: i64 = 2;

/// The plane a face is filed in: the axis, the distance along it and the size of its cells (`CELL_M` doubled so often).
type Plane = (usize, i64, u32);
/// A face filed in one cell of its plane: the cell, then the face's number.
type Filed = (i64, i64, u32);

/// The faces filed by plane and cell, built once: one sorted list of them all (a mesh has a plane of its own for nearly every
/// face, and a table for each took a gigabyte) and where each plane's run of it is, so that a search can run on many threads.
struct Grid {
    filed: Vec<Filed>,
    planes: HashMap<Plane, Range<usize>>,
    /// one bit for each cell size in use
    sizes: u64,
}

/// How many doublings of the cell size make the box span at most `MAX_SPAN` cells.
fn coarseness(us: [i64; 2], vs: [i64; 2]) -> u32 {
    let wide = |b: [i64; 2], by: u32| (b[1] >> by).saturating_sub(b[0] >> by) >= MAX_SPAN;
    (0..i64::BITS - 1)
        .find(|&by| !wide(us, by) && !wide(vs, by))
        .unwrap_or(i64::BITS - 1)
}

impl Grid {
    /// Files every face under its number in `faces`.
    fn new(faces: &[Option<Face>]) -> Self {
        let mut all: Vec<(Plane, Filed)> = faces
            .par_iter()
            .enumerate()
            .flat_map_iter(|(n, f)| {
                f.iter().flat_map(move |f| {
                    let (a, d, us, vs) = cells(f);
                    let by = coarseness(us, vs);
                    (us[0] >> by..=us[1] >> by).flat_map(move |u| {
                        (vs[0] >> by..=vs[1] >> by).map(move |v| ((a, d, by), (u, v, n as u32)))
                    })
                })
            })
            .collect();
        all.par_sort_unstable();
        let mut planes: HashMap<Plane, Range<usize>> = HashMap::new();
        let mut sizes = 0;
        for (at, (plane, _)) in all.iter().enumerate() {
            planes.entry(*plane).or_insert(at..at).end = at + 1;
            sizes |= 1 << plane.2;
        }
        Grid {
            filed: all.into_iter().map(|(_, filed)| filed).collect(),
            planes,
            sizes,
        }
    }

    /// Calls `with` for the number of every filed face whose plane is filed next to this one's and whose cells meet its box (some
    /// more than once). Only cells that hold something are gone through, however large the face is.
    fn near(&self, f: &Face, mut with: impl FnMut(usize)) {
        let (a, d, us, vs) = cells(f);
        for d in d.saturating_sub(1)..=d.saturating_add(1) {
            for by in (0..i64::BITS).filter(|by| self.sizes & (1 << by) != 0) {
                let Some(run) = self.planes.get(&(a, d, by)) else {
                    continue;
                };
                let run = &self.filed[run.clone()];
                let (qu, qv) = ([us[0] >> by, us[1] >> by], [vs[0] >> by, vs[1] >> by]);
                let from = run.partition_point(|&(u, v, _)| (u, v) < (qu[0], qv[0]));
                for &(u, v, n) in &run[from..] {
                    if (u, v) > (qu[1], qv[1]) {
                        break;
                    }
                    if (qv[0]..=qv[1]).contains(&v) {
                        with(n as usize);
                    }
                }
            }
        }
    }
}

struct Face {
    p: [V3; 3],
    n: V3,
    level: u32,
}

fn sub(a: V3, b: V3) -> V3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn dot(a: V3, b: V3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross(a: V3, b: V3) -> V3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

/// A face of corners `p` with its unit normal; `None` for one too small.
fn face(p: [V3; 3]) -> Option<Face> {
    let n = cross(sub(p[1], p[0]), sub(p[2], p[0]));
    let len = dot(n, n).sqrt();
    (len >= MIN_DOUBLE_AREA).then(|| Face {
        p,
        n: n.map(|x| x / len),
        level: 0,
    })
}

/// The axis a normal is closest to.
fn axis(n: V3) -> usize {
    (1..3).fold(0, |a, k| if n[k].abs() > n[a].abs() + 1e-6 { k } else { a })
}

/// The points a face is tried at: its middle and three towards its corners.
fn samples(f: &Face) -> [V3; 4] {
    let m: V3 = std::array::from_fn(|k| (f.p[0][k] + f.p[1][k] + f.p[2][k]) / 3.0);
    let towards = |c: V3| std::array::from_fn(|k| m[k] + (c[k] - m[k]) * TOWARDS_CORNER);
    [m, towards(f.p[0]), towards(f.p[1]), towards(f.p[2])]
}

fn inside(q: V3, f: &Face) -> bool {
    (0..3).all(|k| dot(cross(sub(f.p[(k + 1) % 3], f.p[k]), sub(q, f.p[k])), f.n) > 0.0)
}

fn overlap(a: &Face, b: &Face) -> bool {
    let one_plane = |q: V3| dot(sub(q, b.p[0]), b.n).abs() <= PLANE_M;
    dot(a.n, b.n).abs() >= PARALLEL
        && a.p.iter().copied().all(one_plane)
        && (samples(a).into_iter().any(|q| inside(q, b))
            || samples(b).into_iter().any(|q| inside(q, a)))
}

/// The cells a face is filed in: its normal's axis, the distance of its plane along that axis, and its box in the other two.
fn cells(f: &Face) -> (usize, i64, [i64; 2], [i64; 2]) {
    let a = axis(f.n);
    let (u, v) = ((a + 1) % 3, (a + 2) % 3);
    // where the plane crosses the axis, which does not depend on the side the face looks to
    let d = dot(f.n, f.p[0]) / f.n[a];
    let bound = |k: usize| {
        let lo = f.p.iter().map(|p| p[k]).fold(f64::MAX, f64::min);
        let hi = f.p.iter().map(|p| p[k]).fold(f64::MIN, f64::max);
        [(lo / CELL_M).floor() as i64, (hi / CELL_M).floor() as i64]
    };
    (a, (d / DISTANCE_STEP_M).floor() as i64, bound(u), bound(v))
}

/// Moves the faces that lie on another material's off it; the materials of the larger surface stay where they are.
pub fn separate(surfaces: &mut [Surface]) {
    let faces: Vec<Vec<Option<Face>>> = surfaces
        .par_iter_mut()
        .map(|s| {
            s.parts
                .iter()
                .flat_map(|(v, t)| t.iter().map(|t| face(t.map(|i| v[i as usize]))))
                .collect()
        })
        .collect();
    let area: Vec<f64> = faces
        .iter()
        .map(|l| {
            l.iter()
                .flatten()
                .map(|f| dot(cross(sub(f.p[1], f.p[0]), sub(f.p[2], f.p[0])), f.n))
                .sum()
        })
        .collect();
    let mut order: Vec<usize> = (0..surfaces.len()).collect();
    order.sort_by(|&a, &b| area[b].total_cmp(&area[a]).then(a.cmp(&b)));
    // all faces in one list, material after material in that order, so that "before this one" is a lower number
    let mut lengths: Vec<usize> = Vec::with_capacity(faces.len());
    let mut start = vec![0; surfaces.len()];
    let mut all: Vec<Option<Face>> = Vec::with_capacity(faces.iter().map(Vec::len).sum());
    let mut faces: Vec<Option<Vec<Option<Face>>>> = faces.into_iter().map(Some).collect();
    for &s in &order {
        let list = faces[s].take().unwrap_or_default();
        start[s] = all.len();
        lengths.push(list.len());
        all.extend(list);
    }
    let grid = Grid::new(&all);
    let mut done = 0;
    for length in lengths {
        // the faces of one material do not lift each other, so they are looked at side by side
        let levels: Vec<u32> = all[done..done + length]
            .par_iter()
            .map(|f| {
                let Some(f) = f else { return 0 };
                let mut level = 0;
                grid.near(f, |n| {
                    if n >= done {
                        return;
                    }
                    if let Some(under) = &all[n] {
                        if under.level >= level && overlap(f, under) {
                            level = under.level + 1;
                        }
                    }
                });
                level
            })
            .collect();
        for (f, level) in all[done..done + length].iter_mut().zip(levels) {
            if let Some(f) = f {
                f.level = level;
            }
        }
        done += length;
    }
    for (s, surface) in surfaces.iter_mut().enumerate() {
        let mut next = all[start[s]..].iter();
        for (verts, tris) in &mut surface.parts {
            // each vertex moves once, as far as the highest of its faces asks
            let mut lift: HashMap<u32, (u32, V3)> = HashMap::new();
            for t in tris.iter() {
                let Some(Some(f)) = next.next() else { continue };
                if f.level == 0 {
                    continue;
                }
                for &i in t {
                    let at = lift.entry(i).or_insert((f.level, f.n));
                    if f.level > at.0 {
                        *at = (f.level, f.n);
                    }
                }
            }
            for (i, (level, n)) in lift {
                let v = &mut verts[i as usize];
                *v = std::array::from_fn(|k| v[k] + n[k] * LIFT_M * f64::from(level));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A square of side `side` at height `z`, looking up, or down with `down`.
    fn square(x: f64, side: f64, z: f64, down: bool) -> (Vec<V3>, Vec<[u32; 3]>) {
        let v = vec![
            [x, 0.0, z],
            [x + side, 0.0, z],
            [x + side, side, z],
            [x, side, z],
        ];
        (
            v,
            if down {
                vec![[0, 2, 1], [0, 3, 2]]
            } else {
                vec![[0, 1, 2], [0, 2, 3]]
            },
        )
    }

    fn heights(mut meshes: Vec<(Vec<V3>, Vec<[u32; 3]>)>) -> Vec<f64> {
        let mut surfaces: Vec<Surface> = meshes
            .iter_mut()
            .map(|(v, t)| Surface {
                parts: vec![(v, t.as_slice())],
            })
            .collect();
        separate(&mut surfaces);
        meshes.iter().map(|(v, _)| v[0][2]).collect()
    }

    #[test]
    fn a_band_on_a_wall_is_lifted_off_it_and_one_on_the_band_further() {
        let z = heights(vec![
            square(1.0, 1.0, 0.0, false),
            square(0.0, 10.0, 0.0, false),
            square(1.2, 0.5, 0.0, false),
        ]);
        assert_eq!(z, vec![LIFT_M, 0.0, 2.0 * LIFT_M]);
    }

    #[test]
    fn a_face_back_to_back_moves_to_its_own_side() {
        let z = heights(vec![
            square(0.0, 10.0, 0.0, false),
            square(1.0, 1.0, 0.0, true),
        ]);
        assert_eq!(z, vec![0.0, -LIFT_M]);
    }

    #[test]
    fn faces_apart_or_side_by_side_stay() {
        let z = heights(vec![
            square(0.0, 10.0, 0.0, false),
            square(1.0, 1.0, 0.01, false),
            square(10.0, 1.0, 0.0, false),
        ]);
        assert_eq!(z, vec![0.0, 0.01, 0.0]);
    }

    #[test]
    fn faces_of_kilometres_are_filed_in_few_cells() {
        let meshes = [
            square(0.0, 9000.0, 0.0, false),
            square(1.0, 1.0, 0.0, false),
        ];
        let faces: Vec<Option<Face>> = meshes
            .iter()
            .flat_map(|(v, t)| t.iter().map(|t| face(t.map(|i| v[i as usize]))))
            .collect();
        let filed = Grid::new(&faces).filed.len();
        assert!(filed <= 4 * (MAX_SPAN * MAX_SPAN) as usize, "{filed}");
        // and a small face still finds the large one under it, and the large one the small one
        let z = heights(vec![
            square(0.0, 9000.0, 0.0, false),
            square(4000.0, 1.0, 0.0, false),
        ]);
        assert_eq!(z, vec![0.0, LIFT_M]);
        let small_first = heights(vec![
            square(4000.0, 1.0, 0.0, false),
            square(0.0, 9000.0, 0.0, false),
        ]);
        assert_eq!(small_first, vec![LIFT_M, 0.0]);
    }
}

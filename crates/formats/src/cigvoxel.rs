//! `.cigvoxel`: the sparse voxel density of a volumetric gas cloud (EMPIRICAL, read from the archive's files).
//!
//! A `CrCh` chunk file with one data chunk at 0x20. It holds a header (index bounds, voxel size and offset in the entity's
//! local units), then a tree of nodes spanning 128, 64 and 32 voxels (8 children each), then 16-voxel leaves, then bricks of
//! 17³ samples with the largest density of each brick in front. Every node and leaf names the brick that covers it: its own,
//! or (`up` levels up) the brick of an ancestor. The samples of a brick are fractions of its largest density, x fastest, and
//! neighbouring bricks share their faces.

use std::collections::HashMap;

use crate::error::{Error, Result};

const MAGIC: &[u8] = b"CrCh";
const CHUNK_AT: usize = 0x20;
const MIN_AT: usize = CHUNK_AT + 8;
const MAX_AT: usize = MIN_AT + 12;
const VOXEL_SIZE_AT: usize = MAX_AT + 12;
const OFFSET_AT: usize = VOXEL_SIZE_AT + 4;
const COUNTS_AT: usize = 0x50;
const NODES_AT: usize = 0x78;
/// Tree levels made of nodes with children; the leaves are the level after them.
const INNER_LEVELS: usize = 3;
const LEVELS: usize = INNER_LEVELS + 1;
const NODE_BYTES: usize = 96;
const LEAF_BYTES: usize = 32;
const ORIGIN_AT: usize = 8;
const UP_AT: usize = 20;
const BRICK_AT: usize = 24;
const CHILDREN_AT: usize = 32;
const CHILDREN: usize = 8;
/// Voxels a side of a root node; each level below spans half.
const ROOT_SPAN: i32 = 128;
/// Cells a side of a brick (one sample more than cells).
const BRICK_CELLS: i32 = 16;
const BRICK_SIDE: usize = 17;
const BRICK_SAMPLES: usize = BRICK_SIDE * BRICK_SIDE * BRICK_SIDE;
const BRICK_BYTES: usize = 4920;
const BRICK_DATA_AT: usize = 4;
/// The most voxels a side of the bounds that is taken (a sound file is far below).
const MAX_EXTENT: i32 = 1 << 14;

struct Node {
    origin: [i32; 3],
    up: u8,
    brick: usize,
    children: [Option<usize>; CHILDREN],
}

/// A parsed cloud over the file's bytes.
pub struct Voxels<'a> {
    data: &'a [u8],
    /// The index bounds (inclusive start, end).
    pub min: [i32; 3],
    pub max: [i32; 3],
    /// Local units of one voxel.
    pub voxel_size: f32,
    /// Added to `index * voxel_size` to give local coordinates.
    pub offset: [f32; 3],
    levels: [Vec<Node>; LEVELS],
    bricks_at: usize,
    roots: HashMap<[i32; 3], usize>,
}

/// A cloud resampled onto a plain grid.
#[derive(Debug, Clone, PartialEq)]
pub struct Grid {
    /// Cells along x, y and z.
    pub dims: [u32; 3],
    /// The corners of the grid's box in local units.
    pub lo: [f32; 3],
    pub hi: [f32; 3],
    /// The density of a sample of 255.
    pub peak: f32,
    /// `dims` samples, x fastest, each `sqrt(density / peak) * 255` (the square keeps faint gas in eight bits).
    pub samples: Vec<u8>,
}

fn bytes<const N: usize>(d: &[u8], at: usize) -> Result<[u8; N]> {
    at.checked_add(N)
        .and_then(|end| d.get(at..end))
        .and_then(|s| s.try_into().ok())
        .ok_or_else(|| Error::msg("cigvoxel: the file is cut short"))
}

fn i32_at(d: &[u8], at: usize) -> Result<i32> {
    bytes(d, at).map(i32::from_le_bytes)
}

fn f32_at(d: &[u8], at: usize) -> Result<f32> {
    bytes(d, at).map(f32::from_le_bytes)
}

fn u64_at(d: &[u8], at: usize) -> Result<u64> {
    bytes(d, at).map(u64::from_le_bytes)
}

fn triple<T: Copy + Default>(
    d: &[u8],
    at: usize,
    read: impl Fn(&[u8], usize) -> Result<T>,
) -> Result<[T; 3]> {
    let mut out = [T::default(); 3];
    for (k, v) in out.iter_mut().enumerate() {
        *v = read(d, at + 4 * k)?;
    }
    Ok(out)
}

impl<'a> Voxels<'a> {
    pub fn parse(data: &'a [u8]) -> Result<Voxels<'a>> {
        if data.get(..MAGIC.len()) != Some(MAGIC) {
            return Err(Error::msg("cigvoxel: not a chunk file"));
        }
        let min = triple(data, MIN_AT, i32_at)?;
        let max = triple(data, MAX_AT, i32_at)?;
        if (0..3).any(|k| max[k] <= min[k] || max[k].saturating_sub(min[k]) > MAX_EXTENT) {
            return Err(Error::msg("cigvoxel: unsound bounds"));
        }
        let voxel_size = f32_at(data, VOXEL_SIZE_AT)?;
        let offset = triple(data, OFFSET_AT, f32_at)?;
        if !(voxel_size.is_finite() && voxel_size > 0.0 && offset.iter().all(|v| v.is_finite())) {
            return Err(Error::msg("cigvoxel: unsound voxel size"));
        }
        let mut counts = [0usize; LEVELS + 1];
        for (k, c) in counts.iter_mut().enumerate() {
            *c = usize::try_from(u64_at(data, COUNTS_AT + 8 * k)?)
                .map_err(|_| Error::msg("cigvoxel: unsound count"))?;
        }
        let mut at = NODES_AT;
        let mut levels: [Vec<Node>; LEVELS] = Default::default();
        for (level, nodes) in levels.iter_mut().enumerate() {
            let stride = if level < INNER_LEVELS {
                NODE_BYTES
            } else {
                LEAF_BYTES
            };
            let end = counts[level]
                .checked_mul(stride)
                .and_then(|n| n.checked_add(at))
                .filter(|e| *e <= data.len());
            let end = end.ok_or_else(|| Error::msg("cigvoxel: the tree is cut short"))?;
            for o in (at..end).step_by(stride) {
                let mut children = [None; CHILDREN];
                if level < INNER_LEVELS {
                    for (k, c) in children.iter_mut().enumerate() {
                        let v = u64_at(data, o + CHILDREN_AT + 8 * k)?;
                        *c = usize::try_from(v).ok().filter(|i| *i < counts[level + 1]);
                    }
                }
                let brick = usize::try_from(u64_at(data, o + BRICK_AT)?)
                    .ok()
                    .filter(|b| *b < counts[LEVELS]);
                nodes.push(Node {
                    origin: triple(data, o + ORIGIN_AT, i32_at)?,
                    up: bytes::<1>(data, o + UP_AT)?[0].min(level as u8),
                    brick: brick
                        .ok_or_else(|| Error::msg("cigvoxel: a brick index is out of range"))?,
                    children,
                });
            }
            at = end;
        }
        if counts[LEVELS]
            .checked_mul(BRICK_BYTES)
            .and_then(|n| n.checked_add(at))
            .is_none_or(|e| e > data.len())
        {
            return Err(Error::msg("cigvoxel: the bricks are cut short"));
        }
        let roots = levels[0]
            .iter()
            .enumerate()
            .map(|(i, n)| (n.origin, i))
            .collect();
        Ok(Voxels {
            data,
            min,
            max,
            voxel_size,
            offset,
            levels,
            bricks_at: at,
            roots,
        })
    }

    /// The box of the voxels in local units.
    pub fn bounds(&self) -> ([f32; 3], [f32; 3]) {
        let at =
            |i: [i32; 3]| std::array::from_fn(|k| i[k] as f32 * self.voxel_size + self.offset[k]);
        (at(self.min), at(self.max))
    }

    /// The deepest node holding the voxel position, down to `depth` at most, with its level.
    fn node_at(&self, p: [f32; 3], depth: usize) -> Option<(usize, &Node)> {
        let voxel = p.map(|v| v.floor() as i32);
        let root = std::array::from_fn(|k| voxel[k].div_euclid(ROOT_SPAN) * ROOT_SPAN);
        let mut node = &self.levels[0][*self.roots.get(&root)?];
        let mut level = 0;
        while level < depth.min(INNER_LEVELS) {
            let span = ROOT_SPAN >> (level + 1);
            let child = node
                .children
                .iter()
                .flatten()
                .map(|i| &self.levels[level + 1][*i])
                .find(|c| (0..3).all(|k| voxel[k] >= c.origin[k] && voxel[k] - c.origin[k] < span));
            let Some(child) = child else { break };
            node = child;
            level += 1;
        }
        Some((level, node))
    }

    /// The density at a voxel position, from the bricks no finer than `depth`; 0 where the tree holds nothing.
    pub fn density(&self, p: [f32; 3], depth: usize) -> f32 {
        let Some((level, node)) = self.node_at(p, depth) else {
            return 0.0;
        };
        let span = (ROOT_SPAN >> level) << node.up;
        let step = span as f32 / BRICK_CELLS as f32;
        let mut cell = [0usize; 3];
        let mut part = [0f32; 3];
        for k in 0..3 {
            let origin = node.origin[k].div_euclid(span) * span;
            let t = ((p[k] - origin as f32) / step).clamp(0.0, BRICK_CELLS as f32);
            cell[k] = (t as usize).min(BRICK_CELLS as usize - 1);
            part[k] = t - cell[k] as f32;
        }
        let start = self.bricks_at + node.brick * BRICK_BYTES;
        let (Ok(peak), Some(samples)) = (
            f32_at(self.data, start),
            self.data
                .get(start + BRICK_DATA_AT..start + BRICK_DATA_AT + BRICK_SAMPLES),
        ) else {
            return 0.0;
        };
        if !(peak.is_finite() && peak > 0.0) {
            return 0.0;
        }
        let at = |x: usize, y: usize, z: usize| {
            f32::from(
                samples[(cell[0] + x) + BRICK_SIDE * ((cell[1] + y) + BRICK_SIDE * (cell[2] + z))],
            )
        };
        let mix = |a: f32, b: f32, t: f32| a + (b - a) * t;
        let line = |y: usize, z: usize| mix(at(0, y, z), at(1, y, z), part[0]);
        let face = |z: usize| mix(line(0, z), line(1, z), part[1]);
        mix(face(0), face(1), part[2]) / 255.0 * peak
    }

    /// The cloud on a grid whose longest side has `long_side` cells, the others in proportion.
    pub fn resample(&self, long_side: u32) -> Grid {
        let size: [f32; 3] = std::array::from_fn(|k| (self.max[k] - self.min[k]) as f32);
        let longest = size[0].max(size[1]).max(size[2]);
        let long_side = long_side.clamp(1, longest.ceil() as u32);
        let dims: [u32; 3] =
            std::array::from_fn(|k| ((size[k] / longest * long_side as f32).round() as u32).max(1));
        let step: [f32; 3] = std::array::from_fn(|k| size[k] / dims[k] as f32);
        // the level whose brick samples are about as far apart as the grid's cells (8, 4, 2, 1 voxels)
        let coarse = (longest / long_side as f32).max(1.0).log2().floor() as usize;
        let depth = INNER_LEVELS.saturating_sub(coarse);
        let mut values = Vec::with_capacity(dims.iter().map(|d| *d as usize).product());
        for z in 0..dims[2] {
            for y in 0..dims[1] {
                for x in 0..dims[0] {
                    let cell = [x, y, z];
                    let p = std::array::from_fn(|k| {
                        self.min[k] as f32 + (cell[k] as f32 + 0.5) * step[k]
                    });
                    values.push(self.density(p, depth));
                }
            }
        }
        let peak = values.iter().copied().fold(0.0, f32::max);
        let samples = values
            .iter()
            .map(|v| {
                if peak > 0.0 {
                    ((v / peak).sqrt() * 255.0).round() as u8
                } else {
                    0
                }
            })
            .collect();
        let (lo, hi) = self.bounds();
        Grid {
            dims,
            lo,
            hi,
            peak,
            samples,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A made-up file: one chain of nodes down to a leaf, one brick for the root and one for the leaf.
    fn file(leaf_up: u8) -> Vec<u8> {
        let mut d = vec![0u8; NODES_AT];
        d[..4].copy_from_slice(MAGIC);
        let put = |d: &mut Vec<u8>, at: usize, v: &[u8]| d[at..at + v.len()].copy_from_slice(v);
        for k in 0..3 {
            put(&mut d, MIN_AT + 4 * k, &0i32.to_le_bytes());
            put(&mut d, MAX_AT + 4 * k, &16i32.to_le_bytes());
        }
        put(&mut d, VOXEL_SIZE_AT, &0.5f32.to_le_bytes());
        put(&mut d, OFFSET_AT, &1.0f32.to_le_bytes());
        for (k, c) in [1u64, 1, 1, 1, 2].iter().enumerate() {
            put(&mut d, COUNTS_AT + 8 * k, &c.to_le_bytes());
        }
        for level in 0..LEVELS {
            let mut n = vec![
                0u8;
                if level < INNER_LEVELS {
                    NODE_BYTES
                } else {
                    LEAF_BYTES
                }
            ];
            if level == INNER_LEVELS {
                n[UP_AT] = leaf_up;
                n[BRICK_AT] = u8::from(leaf_up == 0);
            } else {
                n[CHILDREN_AT..].fill(0xFF);
                n[CHILDREN_AT..CHILDREN_AT + 8].copy_from_slice(&0u64.to_le_bytes());
            }
            d.extend(n);
        }
        for (peak, sample) in [(2.0f32, 255u8), (8.0, 255)] {
            let mut b = vec![0u8; BRICK_BYTES];
            b[..4].copy_from_slice(&peak.to_le_bytes());
            b[BRICK_DATA_AT..BRICK_DATA_AT + BRICK_SAMPLES].fill(sample);
            d.extend(b);
        }
        d
    }

    #[test]
    fn a_leaf_takes_its_own_brick_or_an_ancestors() {
        let own = file(0);
        let v = Voxels::parse(&own).unwrap();
        assert_eq!(v.bounds(), ([1.0, 0.0, 0.0], [9.0, 8.0, 8.0]));
        assert_eq!(v.density([3.0, 3.0, 3.0], INNER_LEVELS), 8.0);
        assert_eq!(v.density([3.0, 3.0, 3.0], 0), 2.0);
        assert_eq!(v.density([300.0, 3.0, 3.0], INNER_LEVELS), 0.0);
        let shared = file(3);
        assert_eq!(
            Voxels::parse(&shared)
                .unwrap()
                .density([3.0, 3.0, 3.0], INNER_LEVELS),
            2.0
        );
    }

    #[test]
    fn a_grid_keeps_the_proportions_and_the_peak() {
        let d = file(0);
        let g = Voxels::parse(&d).unwrap().resample(4);
        assert_eq!((g.dims, g.peak), ([4, 4, 4], 2.0));
        assert!(g.samples.iter().all(|s| *s == 255));
        assert_eq!(Voxels::parse(&d).unwrap().resample(1000).dims, [16, 16, 16]);
    }

    #[test]
    fn a_cut_or_foreign_file_is_an_error() {
        let d = file(0);
        for n in [0, 3, NODES_AT - 1, NODES_AT + 10, d.len() - 1] {
            assert!(Voxels::parse(&d[..n]).is_err(), "{n}");
        }
        assert!(Voxels::parse(b"nope").is_err());
    }
}

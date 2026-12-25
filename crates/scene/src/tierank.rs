//! Depth ranks for the placed pieces of a zone.  The game places pieces with their ends over each other, the faces in one plane: a viewer
//! must set one of the two back or they flicker.  Pieces whose boxes touch are given different ranks, so no such pair is left at one depth
//! (a viewer sets a piece of rank `k` back by `k` small depth steps).  The smaller piece gets the lower rank: what is laid on a larger one
//! stays in front.

use std::collections::HashMap;

/// Ranks there are.  Where a piece touches more ranks than this it takes the one fewest of its neighbours have.
pub const RANKS: u8 = 16;
/// How far apart two boxes still count as touching (metres).
const TOUCH_M: f64 = 1e-3;
/// The side of a cell of the search grid (metres).
const CELL_M: f64 = 4.0;
/// A box over more cells than this is compared with every later box instead of being entered in the grid.
const MAX_CELLS: i64 = 64;

/// The box of a piece in the zone's frame: lowest and highest corner.
pub type Box3 = [[f64; 3]; 2];

/// The box in the zone's frame of the box `local` placed by the 3x4 row-major matrix `m`.
pub fn placed_box(m: &[f64; 12], local: Box3) -> Box3 {
    let mut out = [[0.0; 3]; 2];
    for r in 0..3 {
        let (mut centre, mut half) = (m[r * 4 + 3], 0.0);
        for k in 0..3 {
            centre += m[r * 4 + k] * (local[0][k] + local[1][k]) / 2.0;
            half += (m[r * 4 + k] * (local[1][k] - local[0][k]) / 2.0).abs();
        }
        out[0][r] = centre - half;
        out[1][r] = centre + half;
    }
    out
}

fn touch(a: &Box3, b: &Box3) -> bool {
    (0..3).all(|k| a[0][k] <= b[1][k] + TOUCH_M && b[0][k] <= a[1][k] + TOUCH_M)
}

/// Half the surface of a box: the order pieces are ranked in (a flat piece has no volume to tell it by).
fn size(b: &Box3) -> f64 {
    let d = [b[1][0] - b[0][0], b[1][1] - b[0][1], b[1][2] - b[0][2]];
    d[0] * d[1] + d[1] * d[2] + d[0] * d[2]
}

/// The rank of every piece, from its box (`None`: a piece of unknown size, rank 0).
pub fn ranks(boxes: &[Option<Box3>]) -> Vec<u8> {
    let mut order: Vec<(f64, usize)> = boxes
        .iter()
        .enumerate()
        .filter_map(|(i, b)| b.as_ref().map(|b| (size(b), i)))
        .collect();
    order.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
    let mut rank = vec![0u8; boxes.len()];
    // the ranked boxes by the grid cells they cover, and those too large for the grid
    let mut grid: HashMap<[i64; 3], Vec<usize>> = HashMap::new();
    let mut large: Vec<usize> = vec![];
    let mut ranked: Vec<usize> = Vec::with_capacity(order.len());
    // the piece that last looked at each piece: a neighbour in several cells counts once
    let mut seen = vec![usize::MAX; boxes.len()];
    for &(_, i) in &order {
        let Some(b) = &boxes[i] else { continue };
        let lo = b[0].map(|v| ((v - TOUCH_M) / CELL_M).floor() as i64);
        let hi = b[1].map(|v| ((v + TOUCH_M) / CELL_M).floor() as i64);
        let cells = (0..3).fold(1i64, |n, k| {
            n.saturating_mul(hi[k].saturating_sub(lo[k]).saturating_add(1))
        });
        let mut used = [0u32; RANKS as usize];
        let mut look = |j: usize| {
            if seen[j] != i {
                seen[j] = i;
                if boxes[j].as_ref().is_some_and(|o| touch(b, o)) {
                    used[rank[j] as usize] += 1;
                }
            }
        };
        if cells > MAX_CELLS {
            ranked.iter().for_each(|&j| look(j));
            large.push(i);
        } else {
            large.iter().for_each(|&j| look(j));
            for x in lo[0]..=hi[0] {
                for y in lo[1]..=hi[1] {
                    for z in lo[2]..=hi[2] {
                        let cell = grid.entry([x, y, z]).or_default();
                        cell.iter().for_each(|&j| look(j));
                        cell.push(i);
                    }
                }
            }
        }
        // the lowest rank among those the fewest neighbours have (none, where there is a free one)
        rank[i] = (0..RANKS).min_by_key(|&k| used[k as usize]).unwrap_or(0);
        ranked.push(i);
    }
    rank
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cube(x: f64, side: f64) -> Option<Box3> {
        Some([[x, 0.0, 0.0], [x + side, side, side]])
    }

    #[test]
    fn touching_pieces_get_different_ranks_and_the_smaller_one_stays_in_front() {
        // a wall, a panel on it, and a piece far away
        let r = ranks(&[cube(0.0, 10.0), cube(1.0, 1.0), cube(50.0, 1.0), None]);
        assert_eq!(r, vec![1, 0, 0, 0]);
    }

    #[test]
    fn a_row_of_pieces_with_their_ends_over_each_other_alternates() {
        let row: Vec<_> = (0..6).map(|i| cube(i as f64 * 0.9, 1.0)).collect();
        assert_eq!(ranks(&row), vec![0, 1, 0, 1, 0, 1]);
    }

    #[test]
    fn a_piece_too_large_for_the_grid_is_still_told_apart() {
        let r = ranks(&[cube(0.0, 100.0), cube(10.0, 1.0), cube(10.5, 1.0)]);
        assert_eq!((r[1], r[2], r[0]), (0, 1, 2));
    }

    #[test]
    fn more_neighbours_than_ranks_takes_the_least_used() {
        let same: Vec<_> = (0..RANKS as usize + 2).map(|_| cube(0.0, 1.0)).collect();
        let r = ranks(&same);
        assert_eq!(&r[RANKS as usize..], &[0, 1]);
    }

    #[test]
    fn a_box_is_placed_by_its_matrix() {
        // turned a quarter about z and moved
        let m = [
            0.0, -1.0, 0.0, 10.0, 1.0, 0.0, 0.0, 20.0, 0.0, 0.0, 2.0, 30.0,
        ];
        assert_eq!(
            placed_box(&m, [[0.0, 0.0, 0.0], [1.0, 2.0, 3.0]]),
            [[8.0, 20.0, 30.0], [10.0, 21.0, 36.0]]
        );
    }
}

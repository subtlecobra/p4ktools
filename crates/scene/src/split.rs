//! A ship's hull compiled in pieces, so that a viewer can take a piece off or move it on its own.
//!
//! The game's debris names the vehicle parts it is made of by the CRC-32 of the part's node name in the hull model
//! (EMPIRICAL, read from recorded network data: the hashes of hull covers are those of their nodes). A part is its node with
//! the nodes under it, up to the next node that is a part of another group.

use std::collections::{HashMap, HashSet};

use p4k_formats::ivo::Node;

const CRC_POLYNOMIAL: u32 = 0xEDB8_8320;
/// The longest chain of nodes above a node.
const MAX_DEPTH: usize = 64;

fn crc32(bytes: &[u8]) -> u32 {
    !bytes.iter().fold(u32::MAX, |crc, b| {
        (0..8).fold(crc ^ u32::from(*b), |c, _| {
            if c & 1 != 0 {
                (c >> 1) ^ CRC_POLYNOMIAL
            } else {
                c >> 1
            }
        })
    })
}

/// The nodes of a hull by the group of parts they belong to. A group is named by its first hash.
pub struct Split {
    /// The group of every node, by node index; None for the nodes of no group.
    of_node: Vec<Option<u32>>,
    by_name: HashMap<String, usize>,
}

impl Split {
    pub fn new(nodes: &[Node], groups: &[Vec<u32>]) -> Split {
        let group_of: HashMap<u32, u32> = groups
            .iter()
            .filter_map(|g| Some((*g.first()?, g)))
            .flat_map(|(rep, g)| g.iter().map(move |h| (*h, rep)))
            .collect();
        let mut above: Vec<Option<usize>> = vec![None; nodes.len()];
        for (i, n) in nodes.iter().enumerate() {
            for &c in &n.children {
                if let Some(slot) = above.get_mut(c as usize).filter(|_| c as usize != i) {
                    *slot = Some(i);
                }
            }
        }
        let own: Vec<Option<u32>> = nodes
            .iter()
            .map(|n| {
                group_of
                    .get(&crc32(n.name.as_bytes()))
                    .or_else(|| group_of.get(&crc32(n.name.to_lowercase().as_bytes())))
                    .copied()
            })
            .collect();
        let of_node = (0..nodes.len())
            .map(|mut at| {
                for _ in 0..MAX_DEPTH {
                    match (own[at], above[at]) {
                        (Some(rep), _) => return Some(rep),
                        (None, Some(up)) => at = up,
                        (None, None) => break,
                    }
                }
                None
            })
            .collect();
        let by_name = nodes
            .iter()
            .enumerate()
            .map(|(i, n)| (n.name.to_lowercase(), i))
            .collect();
        Split { of_node, by_name }
    }

    /// The groups that have nodes, by their first hash, with those nodes.
    pub fn groups(&self) -> Vec<(u32, Vec<usize>)> {
        let mut out: HashMap<u32, Vec<usize>> = HashMap::new();
        for (i, g) in self.of_node.iter().enumerate() {
            if let Some(rep) = g {
                out.entry(*rep).or_default().push(i);
            }
        }
        let mut out: Vec<_> = out.into_iter().collect();
        out.sort_unstable_by_key(|g| g.0);
        out
    }

    /// Every node that belongs to a group.
    pub fn grouped(&self) -> Vec<usize> {
        let all: HashSet<usize> = (0..self.of_node.len())
            .filter(|i| self.of_node[*i].is_some())
            .collect();
        let mut all: Vec<usize> = all.into_iter().collect();
        all.sort_unstable();
        all
    }

    /// The group of the node of this name: where an item that hangs on it goes.
    pub fn group_at(&self, name: &str) -> Option<u32> {
        self.by_name
            .get(&name.to_lowercase())
            .and_then(|i| self.of_node[*i])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(index: usize, name: &str, children: &[u16]) -> Node {
        Node {
            index,
            name: name.to_owned(),
            props: String::new(),
            world: [0.0; 12],
            local: [0.0; 12],
            key: 0,
            ntype: 0,
            bbox: [0.0; 6],
            phys_flags: 0,
            num_tris: 0,
            num_verts: 0,
            children: children.to_vec(),
            mat_ids: Vec::new(),
        }
    }

    #[test]
    fn a_part_takes_what_hangs_under_it_up_to_the_next_part() {
        let nodes = [
            node(0, "body", &[1, 3]),
            node(1, "Wing", &[2]),
            node(2, "tip", &[]),
            node(3, "lamp", &[]),
        ];
        let split = Split::new(&nodes, &[vec![crc32(b"wing")], vec![crc32(b"tip")]]);
        let mut want = vec![(crc32(b"wing"), vec![1]), (crc32(b"tip"), vec![2])];
        want.sort();
        assert_eq!(split.groups(), want);
        assert_eq!(split.grouped(), [1, 2]);
        assert_eq!(split.group_at("WING"), Some(crc32(b"wing")));
        assert_eq!(split.group_at("lamp"), None);
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
    }
}

//! The zones of the player body and which of them a worn item hides, so skin and underwear do not show through clothes.
//!
//! * The data: `SCItemClothingParams.Chunks` of an item lists the zones it occupies (`MeshChunk`, a name) and at which `Layer`.  The
//!   body record lists its zones at layer 0, clothes and armour at layer 1 and up, so a zone an item lists above the body's layer is not
//!   drawn on the body, unless the chunk's `VisibleLayers` keeps the body's layer (short sleeves) or has a condition.
//! * The meshes: the body and the garments are stored as one subset per zone, keyed by a hash of the zone's name
//!   (`ivo::Mesh::zone_ids`).  Which hash that is is not known, so `BodyZones` pairs hashes and names from what the archive says.
//! * EMPIRICAL: the male body mesh stores its skin zones in the order of the body record's list.  Such a zone is given the name, in that
//!   order, that the garments having it in their mesh list most exactly (`align`).
//! * The body's own underwear is not skin and is stored out of that order: such a zone goes with the named zone lying nearest to it.
//! * EMPIRICAL: the order is not to be trusted for two zones that no garment mesh has apart and that lie one in front of the other (belly
//!   and back): which is which cannot be told, so one is hidden only by an item listing both.  Else an open jacket, which lists the
//!   back alone, could take the belly away.

use std::collections::hash_map::DefaultHasher;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::hash::{Hash, Hasher};

use p4k::P4k;
use p4k_formats::{ivo, mtl};
use serde_json::Value;

use crate::gearmodel::body_file;
use crate::itemmaterials::ItemMaterials;
use crate::itemstats::{comp, ItemStats};
use crate::weaponmodel::material_groups;
use crate::weapons::Weapons;

const BODY_LAYER: i64 = 0;
/// The component of a record that lists its chunks.
const CLOTHING: &str = "SCItemClothingParams";
/// Deep enough to decode a chunk's lists.
const CHUNK_DEPTH: usize = 4;
const RECORD_PREFIX: &str = "EntityClassDefinition.";
const BODY_RECORD: &str = "m_body_01";
const BODY_SEX: &str = "male";
/// What the names of the skin shaders have in common.
const SKIN_SHADER: &str = "skin";
/// How many different garment meshes the names are learned from: the pairing was the same for every sample of 60 or more tried.
const SAMPLED_MESHES: usize = 90;
/// Which zone hash of the player bodies has which name.
#[derive(Default)]
pub struct BodyZones {
    names: HashMap<u32, String>,
    /// Each zone of a front and back pair with the other one.
    unsure: HashMap<u32, u32>,
}

/// The mesh of a `.skin` file.
fn read_skin(p4k: &P4k, skin_path: &str) -> Option<Vec<u8>> {
    let stem = &skin_path[..skin_path.rfind('.').unwrap_or(skin_path.len())];
    p4k.find_path(&format!("{stem}.skinm"), ".skinm")
        .and_then(|e| p4k.read(e).ok())
}

/// A zone as a mesh draws it first.
struct Zone {
    hash: u32,
    /// The mean of its vertices.  The centre a subset states is not used: the female body's are not in the mesh's frame.
    centre: [f64; 3],
    sub_material: usize,
}

/// The zones a mesh draws, in the order of their triangles.
fn drawn_zones(data: &[u8]) -> Vec<Zone> {
    let Ok(meshes) = ivo::parse_cgfm(data) else {
        return vec![];
    };
    let Some(m) = meshes.first() else {
        return vec![];
    };
    let (Ok(positions), Ok(indices)) = (m.positions(), m.indices()) else {
        return vec![];
    };
    let mut subsets: Vec<_> = m.subsets.iter().filter(|s| s.num_indices > 0).collect();
    subsets.sort_by_key(|s| s.first_index);
    let mut zones: Vec<Zone> = vec![];
    let mut counts: Vec<f64> = vec![];
    for s in subsets {
        let Some(&hash) = m.zone_ids.get((s.mat_id >> 16) as usize) else {
            continue;
        };
        let at = zones
            .iter()
            .position(|z| z.hash == hash)
            .unwrap_or_else(|| {
                zones.push(Zone {
                    hash,
                    centre: [0.0; 3],
                    sub_material: (s.mat_id & 0xFFFF) as usize,
                });
                counts.push(0.0);
                zones.len() - 1
            });
        let from = (s.first_index as usize).min(indices.len());
        let own = &indices[from..(from + s.num_indices as usize).min(indices.len())];
        let base = ivo::subset_index_base(s, own);
        for &i in own {
            if let Some(p) = usize::try_from(base + i64::from(i))
                .ok()
                .and_then(|v| positions.get(v))
            {
                zones[at].centre = [0, 1, 2].map(|k| zones[at].centre[k] + p[k]);
                counts[at] += 1.0;
            }
        }
    }
    for (zone, n) in zones.iter_mut().zip(counts) {
        zone.centre = zone.centre.map(|x| x / n.max(1.0));
    }
    zones
}

/// The hashes of the zones a `.skin` file draws, in mesh order.
fn skin_hashes(p4k: &P4k, skin_path: &str) -> Vec<u32> {
    read_skin(p4k, skin_path)
        .map(|d| drawn_zones(&d))
        .unwrap_or_default()
        .iter()
        .map(|z| z.hash)
        .collect()
}

/// The male body's skin zones, in mesh order: what its material draws as skin.
fn body_skin_zones(p4k: &P4k) -> Vec<Zone> {
    let file = body_file(BODY_SEX);
    let skin: Vec<bool> = p4k
        .find_path(&format!("{file}.mtl"), ".mtl")
        .and_then(|e| p4k.read(e).ok())
        .and_then(|d| mtl::parse_mtl(&d).ok())
        .unwrap_or_default()
        .iter()
        .map(|s| s.shader.to_ascii_lowercase().contains(SKIN_SHADER))
        .collect();
    read_skin(p4k, &format!("{file}.skin"))
        .map(|d| drawn_zones(&d))
        .unwrap_or_default()
        .into_iter()
        .filter(|z| skin.get(z.sub_material) == Some(&true))
        .collect()
}

fn chunks(record: &Value) -> impl Iterator<Item = &Value> {
    comp(record, CLOTHING)["Chunks"]
        .as_array()
        .into_iter()
        .flatten()
}

/// The record of `cls` with its clothing parameters alone.
fn clothing(stats: &ItemStats, cls: &str) -> Option<Value> {
    stats.record_of(cls, &[CLOTHING], CHUNK_DEPTH)
}

fn chunk_names(record: &Value) -> Vec<String> {
    chunks(record)
        .filter_map(|c| c["MeshChunk"].as_str())
        .map(str::to_owned)
        .collect()
}

/// A garment: the zones its mesh is split by and the zone names its record lists.
type Garment = (HashSet<u32>, HashSet<String>);

/// Garments with different meshes, taken in an order that spreads over all kinds of them.
fn sample_garments(
    p4k: &P4k,
    items: &ItemMaterials,
    stats: &ItemStats,
    weapons: &Weapons,
) -> Vec<Garment> {
    let Some(dcb) = items.datacore() else {
        return vec![];
    };
    let mut classes: Vec<(u64, &str)> = dcb
        .record_index()
        .keys()
        .filter_map(|k| k.strip_prefix(RECORD_PREFIX))
        .map(|c| {
            let mut h = DefaultHasher::new();
            c.hash(&mut h);
            (h.finish(), c)
        })
        .collect();
    classes.sort_unstable();
    let mut models = HashSet::new();
    let mut garments = vec![];
    for (_, cls) in classes {
        if garments.len() >= SAMPLED_MESHES {
            break;
        }
        let Some(record) = clothing(stats, cls) else {
            continue;
        };
        let names: HashSet<String> = chunk_names(&record).into_iter().collect();
        if names.is_empty() {
            continue;
        }
        let Some(look) = crate::gear::look(items, stats, weapons, p4k, cls, BODY_SEX, false) else {
            continue;
        };
        let Some(model) = look["model"].as_str().filter(|m| !m.is_empty()) else {
            continue;
        };
        if !models.insert(model.to_ascii_lowercase()) {
            continue;
        }
        let zones: HashSet<u32> = skin_hashes(p4k, model).into_iter().collect();
        if !zones.is_empty() {
            garments.push((zones, names));
        }
    }
    garments
}

/// The zones of `body` next to one another in mesh order that every garment mesh has both or neither of and that differ most in depth
/// (`y`), each with the other.
fn front_and_back(body: &[Zone], garments: &[Garment]) -> HashMap<u32, u32> {
    let mut out = HashMap::new();
    for pair in body.windows(2) {
        let (a, b) = (&pair[0], &pair[1]);
        let apart = [0, 1, 2].map(|k| (a.centre[k] - b.centre[k]).abs());
        let together = garments
            .iter()
            .all(|g| g.0.contains(&a.hash) == g.0.contains(&b.hash));
        if together && apart[1] > apart[0] && apart[1] > apart[2] {
            out.insert(a.hash, b.hash);
            out.insert(b.hash, a.hash);
        }
    }
    out
}

/// Names the hashes of `body` (the body's zones in mesh order) from `names` (the record's list): the pairing that keeps both orders and
/// fits best, a pair fitting as well as the garments with the zone in their mesh and those listing the name are the same ones.
fn align(body: &[u32], names: &[String], garments: &[Garment]) -> HashMap<u32, String> {
    let having =
        |hash: u32| -> Vec<bool> { garments.iter().map(|g| g.0.contains(&hash)).collect() };
    let split: Vec<(u32, Vec<bool>)> = body
        .iter()
        .map(|&h| (h, having(h)))
        .filter(|(_, having)| having.contains(&true))
        .collect();
    if split.len() > names.len() {
        return HashMap::new();
    }
    let fit = |having: &[bool], name: &str| {
        let (mut both, mut either) = (0usize, 0usize);
        for (g, &has) in garments.iter().zip(having) {
            let listed = g.1.contains(name);
            both += usize::from(has && listed);
            either += usize::from(has || listed);
        }
        both as f64 / either.max(1) as f64
    };
    // best[i][j]: the best total for the first i zones within the first j names; every zone takes a name
    let mut best = vec![vec![f64::NEG_INFINITY; names.len() + 1]; split.len() + 1];
    let mut taken = vec![vec![false; names.len() + 1]; split.len() + 1];
    best[0] = vec![0.0; names.len() + 1];
    for i in 1..=split.len() {
        for j in i..=names.len() {
            let skip = best[i][j - 1];
            let take = best[i - 1][j - 1] + fit(&split[i - 1].1, &names[j - 1]);
            taken[i][j] = take >= skip;
            best[i][j] = take.max(skip);
        }
    }
    let mut out = HashMap::new();
    let (mut i, mut j) = (split.len(), names.len());
    while i > 0 {
        if taken[i][j] {
            out.insert(split[i - 1].0, names[j - 1].clone());
            i -= 1;
        }
        j -= 1;
    }
    out
}

impl BodyZones {
    /// Reads the names from the archive.  Parses some hundred meshes: read once and keep it.
    pub fn read(
        p4k: &P4k,
        items: &ItemMaterials,
        stats: &ItemStats,
        weapons: &Weapons,
    ) -> BodyZones {
        let body = body_skin_zones(p4k);
        let hashes: Vec<u32> = body.iter().map(|z| z.hash).collect();
        let names = stats
            .record_of(BODY_RECORD, &[CLOTHING], CHUNK_DEPTH)
            .map(|r| chunk_names(&r))
            .unwrap_or_default();
        let garments = sample_garments(p4k, items, stats, weapons);
        BodyZones {
            names: align(&hashes, &names, &garments),
            unsure: front_and_back(&body, &garments),
        }
    }

    /// The ids of the zones of the body mesh `skin_path` that wearing the item `cls` hides, as `skin_zones` gives them.
    pub fn hidden_by(
        &self,
        p4k: &P4k,
        stats: &ItemStats,
        skin_path: &str,
        cls: &str,
    ) -> BTreeSet<String> {
        let Some(record) = clothing(stats, cls) else {
            return BTreeSet::new();
        };
        let hidden = hidden_names(chunks(&record));
        if hidden.is_empty() {
            return BTreeSet::new();
        }
        let zones = read_skin(p4k, skin_path)
            .map(|d| drawn_zones(&d))
            .unwrap_or_default();
        hidden_zones(&zones, &self.names, &self.unsure, &hidden)
            .iter()
            .map(u32::to_string)
            .collect()
    }
}

/// The zones of each part `skin_parts` makes of the body mesh `skin_path`, as (zone id, triangles) in the order of the part's
/// triangles.  The ids are those `BodyZones::hidden_by` answers with.
pub fn skin_zones(p4k: &P4k, skin_path: &str) -> Vec<Vec<(String, usize)>> {
    let Some(data) = read_skin(p4k, skin_path) else {
        return vec![];
    };
    let Ok(meshes) = ivo::parse_cgfm(&data) else {
        return vec![];
    };
    let Some(m) = meshes.first() else {
        return vec![];
    };
    let id = |mat_id: u32| {
        m.zone_ids
            .get((mat_id >> 16) as usize)
            .map_or_else(String::new, u32::to_string)
    };
    material_groups(m)
        .values()
        .map(|subsets| {
            subsets
                .iter()
                .map(|s| (id(s.mat_id), s.num_indices as usize / 3))
                .collect()
        })
        .collect()
}

/// The zone names that an item with these clothing chunks hides on the body.
fn hidden_names<'a>(chunks: impl Iterator<Item = &'a Value>) -> HashSet<String> {
    let kept = |c: &Value| {
        c["VisibleLayers"]
            .as_array()
            .is_some_and(|l| l.iter().any(|x| x.as_i64() == Some(BODY_LAYER)))
    };
    let conditional = |c: &Value| {
        c["VisibilityConditions"]
            .as_array()
            .is_some_and(|l| !l.is_empty())
    };
    chunks
        .filter(|c| {
            c["Layer"].as_i64().is_some_and(|l| l > BODY_LAYER) && !kept(c) && !conditional(c)
        })
        .filter_map(|c| c["MeshChunk"].as_str())
        .map(str::to_owned)
        .collect()
}

fn distance(a: [f64; 3], b: [f64; 3]) -> f64 {
    (0..3).map(|k| (a[k] - b[k]).powi(2)).sum::<f64>()
}

/// Which of a body's zones are hidden: the named ones by their name (and, of an unsure pair, the other's too), the others with the
/// named zone nearest to them.
fn hidden_zones(
    zones: &[Zone],
    names: &HashMap<u32, String>,
    unsure: &HashMap<u32, u32>,
    hidden: &HashSet<String>,
) -> Vec<u32> {
    let listed = |hash: &u32| names.get(hash).is_some_and(|n| hidden.contains(n));
    let hides = |z: &Zone| listed(&z.hash) && unsure.get(&z.hash).is_none_or(listed);
    zones
        .iter()
        .filter(|zone| {
            if names.contains_key(&zone.hash) {
                return hides(zone);
            }
            zones
                .iter()
                .filter(|z| names.contains_key(&z.hash))
                .min_by(|a, b| {
                    distance(a.centre, zone.centre).total_cmp(&distance(b.centre, zone.centre))
                })
                .is_some_and(hides)
        })
        .map(|z| z.hash)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn garment(zones: &[u32], names: &[&str]) -> Garment {
        (
            zones.iter().copied().collect(),
            names.iter().map(|n| (*n).to_owned()).collect(),
        )
    }

    #[test]
    fn an_item_above_the_body_hides_the_zones_it_lists() {
        let chunk = |zone: &str, layer: i64, visible: &[i64], conditions: &[i64]| json!({"MeshChunk": zone, "Layer": layer, "VisibleLayers": visible, "VisibilityConditions": conditions});
        let chunks = [
            chunk("waist", 2, &[], &[]),
            chunk("chest", 0, &[], &[]),
            chunk("elbow", 1, &[0], &[]),
            chunk("core", 2, &[], &[1]),
        ];
        assert_eq!(
            hidden_names(chunks.iter()),
            HashSet::from(["waist".to_owned()])
        );
    }

    #[test]
    fn hashes_are_named_in_the_order_of_both_lists_by_the_garments_that_have_them() {
        // zone 30 is in no garment's mesh, so the name listed between the others is not taken by it
        let body = [10, 20, 30, 40];
        let names = ["chest", "pants", "waist", "knee"].map(str::to_owned);
        let garments = [
            garment(&[10], &["chest"]),
            garment(&[20, 40], &["pants", "waist", "knee"]),
            garment(&[20], &["pants", "waist"]),
            garment(&[], &["pants"]),
        ];
        assert_eq!(
            align(&body, &names, &garments),
            HashMap::from([
                (10, "chest".to_owned()),
                (20, "waist".to_owned()),
                (40, "knee".to_owned())
            ])
        );
        assert!(align(&body, &names[..1], &garments).is_empty());
    }

    #[test]
    fn of_a_front_and_back_pair_neither_is_hidden_alone() {
        let zone = |hash, y, z| Zone {
            hash,
            centre: [0.0, y, z],
            sub_material: 0,
        };
        let zones = [zone(1, 0.0, 2.0), zone(2, 0.1, 1.0), zone(3, -0.1, 1.0)];
        let garments = [garment(&[2, 3], &[])];
        let unsure = front_and_back(&zones, &garments);
        assert_eq!(unsure, HashMap::from([(2, 3), (3, 2)]));
        let names = HashMap::from([(2, "belly".to_owned()), (3, "back".to_owned())]);
        let hidden = |names_listed: &[&str]| {
            let listed = names_listed.iter().map(|n| (*n).to_owned()).collect();
            hidden_zones(&zones[1..], &names, &unsure, &listed)
        };
        assert!(hidden(&["back"]).is_empty());
        assert_eq!(hidden(&["back", "belly"]), [2, 3]);
    }

    #[test]
    fn a_zone_without_a_name_goes_with_the_nearest_one() {
        let zones = [(1, 1.0), (2, 2.0), (3, 1.1)].map(|(hash, z)| Zone {
            hash,
            centre: [0.0, 0.0, z],
            sub_material: 0,
        });
        let names = HashMap::from([(1, "waist".to_owned()), (2, "chest".to_owned())]);
        let hidden = HashSet::from(["waist".to_owned()]);
        assert_eq!(
            hidden_zones(&zones, &names, &HashMap::new(), &hidden),
            [1, 3]
        );
    }
}

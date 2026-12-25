//! The zones of the player body and of the clothes over it, and which of them a worn item covers, so that skin, underwear and
//! the garments below do not show through.
//!
//! * The data: `SCItemClothingParams.Chunks` of an item lists the zones it occupies (`MeshChunk`, a name) and at which `Layer`.  The
//!   body record lists its zones at layer 0, clothes and armour at layer 1 and up, so a zone an item lists above another's layer is not
//!   drawn on that other.  On the body it is drawn all the same when the chunk's `VisibleLayers` keeps the body's layer (short
//!   sleeves).  A chunk with a condition covers nothing.
//! * `HiddenParts` of the same component lists ports whose item is not drawn while this one is worn (INFERRED).
//! * The meshes: the body and many garments are split into one subset per zone and material, each zone keyed by a hash of its name
//!   (`ivo::Mesh::zone_ids`).  EMPIRICAL: the hash is the 32-bit FNV-1a of the name in capitals with a closing zero byte (every
//!   zone name of the records matches a hash of the meshes; a few hashes of the meshes have no name in any record).

use std::collections::{BTreeMap, BTreeSet};

use p4k::P4k;
use p4k_formats::ivo;
use serde_json::Value;

use crate::itemstats::{comp, ItemStats};
use crate::weaponmodel::material_groups;

const BODY_LAYER: i64 = 0;
/// The component of a record that lists its chunks.
const CLOTHING: &str = "SCItemClothingParams";
/// The component of a record that says what kind of item it is.
const ATTACHABLE: &str = "SAttachableComponentParams";
/// Deep enough to decode a chunk's lists.
const CHUNK_DEPTH: usize = 4;
const FNV_OFFSET: u32 = 0x811C_9DC5;
const FNV_PRIME: u32 = 0x0100_0193;

/// The id of the zone called `name`, as `skin_zones` gives it for a mesh.
pub fn zone_id(name: &str) -> String {
    name.bytes()
        .map(|b| b.to_ascii_uppercase())
        .chain([0])
        .fold(FNV_OFFSET, |h, b| {
            (h ^ u32::from(b)).wrapping_mul(FNV_PRIME)
        })
        .to_string()
}

/// What a worn item covers, by zone id, and what it takes the place of.
#[derive(Default, Debug, PartialEq)]
pub struct Covered {
    /// The zones it hides on the bare body.
    pub body: BTreeSet<String>,
    /// The zones it occupies with the layer it does so at: it hides them on what is worn at a lower layer.
    pub layers: BTreeMap<String, i64>,
    /// The ports it hides the items of, by name in lower case.
    pub ports: BTreeSet<String>,
}

impl Covered {
    /// Adds what another part of the same worn piece covers.
    pub fn add(&mut self, other: Covered) {
        self.body.extend(other.body);
        self.ports.extend(other.ports);
        for (zone, layer) in other.layers {
            self.occupy(zone, layer);
        }
    }

    fn occupy(&mut self, zone: String, layer: i64) {
        let at = self.layers.entry(zone).or_insert(layer);
        *at = (*at).max(layer);
    }
}

/// What wearing the item `cls` covers (nothing for an item without clothing data).
pub fn covered_by(stats: &ItemStats, cls: &str) -> Covered {
    stats
        .record_of(cls, &[CLOTHING], CHUNK_DEPTH)
        .map(|record| {
            let clothing = comp(&record, CLOTHING);
            let mut out = covered(clothing["Chunks"].as_array());
            out.ports = hidden_ports(clothing["HiddenParts"].as_array());
            out
        })
        .unwrap_or_default()
}

/// What the hair under `cls` turns into while it is worn: the tag of the hair's variant to draw (`Type.HairTag` of the
/// clothing data).
pub fn hair_tag(stats: &ItemStats, cls: &str) -> Option<String> {
    let record = stats.record_of(cls, &[CLOTHING], CHUNK_DEPTH)?;
    comp(&record, CLOTHING)["Type"]["HairTag"]
        .as_str()
        .filter(|tag| !tag.is_empty())
        .map(str::to_owned)
}

/// The item type (`AttachDef.Type`) of `cls`: what port it goes into.
pub fn attach_type(stats: &ItemStats, cls: &str) -> Option<String> {
    let record = stats.record_of(cls, &[ATTACHABLE], CHUNK_DEPTH)?;
    comp(&record, ATTACHABLE)["AttachDef"]["Type"]
        .as_str()
        .map(str::to_owned)
}

fn hidden_ports(parts: Option<&Vec<Value>>) -> BTreeSet<String> {
    parts
        .into_iter()
        .flatten()
        .filter_map(|p| p["PortName"].as_str())
        .filter(|name| !name.is_empty())
        .map(str::to_ascii_lowercase)
        .collect()
}

fn covered(chunks: Option<&Vec<Value>>) -> Covered {
    let listed = |c: &Value, field: &str| c[field].as_array().is_some_and(|l| !l.is_empty());
    let keeps_body = |c: &Value| {
        c["VisibleLayers"]
            .as_array()
            .is_some_and(|l| l.iter().any(|x| x.as_i64() == Some(BODY_LAYER)))
    };
    let mut out = Covered::default();
    for chunk in chunks.into_iter().flatten() {
        let (Some(name), Some(layer)) = (chunk["MeshChunk"].as_str(), chunk["Layer"].as_i64())
        else {
            continue;
        };
        if listed(chunk, "VisibilityConditions") {
            continue;
        }
        let zone = zone_id(name);
        if layer > BODY_LAYER && !keeps_body(chunk) {
            out.body.insert(zone.clone());
        }
        out.occupy(zone, layer);
    }
    out
}

/// The zones of each part `skin_parts` makes of the mesh `skin_path` (the body's or a garment's), as (zone id, triangles) in the
/// order of the part's triangles.  Empty for a file that is no skin; the ids are empty where the mesh is not split into zones.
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

/// The mesh of a `.skin` file.
fn read_skin(p4k: &P4k, skin_path: &str) -> Option<Vec<u8>> {
    let stem = &skin_path[..skin_path.rfind('.').unwrap_or(skin_path.len())];
    p4k.find_path(&format!("{stem}.skinm"), ".skinm")
        .and_then(|e| p4k.read(e).ok())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_zone_id_is_the_hash_of_the_name_in_capitals_with_its_closing_zero() {
        // FNV-1a of "A\0": (offset ^ 'A') * prime, then * prime
        let of_a = (FNV_OFFSET ^ 0x41)
            .wrapping_mul(FNV_PRIME)
            .wrapping_mul(FNV_PRIME);
        assert_eq!(zone_id("a"), of_a.to_string());
        assert_eq!(zone_id("Chest"), zone_id("CHEST"));
        assert_ne!(zone_id("chest"), zone_id("waist"));
    }

    #[test]
    fn hidden_ports_are_read_once_each_in_lower_case() {
        let parts = vec![
            json!({"PortName": "Left"}),
            json!({"PortName": "left"}),
            json!({"PortName": ""}),
        ];
        assert_eq!(
            hidden_ports(Some(&parts)),
            BTreeSet::from(["left".to_owned()])
        );
        assert!(hidden_ports(None).is_empty());
    }

    #[test]
    fn an_item_covers_what_it_lists_without_a_condition() {
        let chunk = |zone: &str, layer: i64, visible: &[i64], conditions: &[i64]| json!({"MeshChunk": zone, "Layer": layer, "VisibleLayers": visible, "VisibilityConditions": conditions});
        let chunks = vec![
            chunk("waist", 2, &[], &[]),
            chunk("chest", 0, &[], &[]),
            chunk("elbow", 1, &[0], &[]),
            chunk("core", 2, &[], &[1]),
        ];
        let mut got = covered(Some(&chunks));
        assert_eq!(got.body, BTreeSet::from([zone_id("waist")]));
        let at = |layers: &[(&str, i64)]| -> BTreeMap<String, i64> {
            layers.iter().map(|(z, l)| (zone_id(z), *l)).collect()
        };
        assert_eq!(got.layers, at(&[("waist", 2), ("chest", 0), ("elbow", 1)]));
        got.add(covered(Some(&vec![chunk("elbow", 3, &[], &[])])));
        assert_eq!(got.layers[&zone_id("elbow")], 3);
        assert!(got.body.contains(&zone_id("elbow")));
    }
}

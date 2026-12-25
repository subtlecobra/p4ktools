//! The zones of the player body and which of them a worn item hides, so skin and underwear do not show through clothes.
//!
//! * The data: `SCItemClothingParams.Chunks` of an item lists the zones it occupies (`MeshChunk`) and at which `Layer`.  The body record
//!   lists its zones at layer 0, clothes and armour at layer 1 and up, so a zone an item lists above the body's layer is not drawn on the
//!   body, unless the chunk's `VisibleLayers` keeps the body's layer (short sleeves) or has a condition (only clothes' own zones do).
//! * The mesh: the body is stored as one subset per zone (`ivo::Mesh::zone_ids`).
//! * EMPIRICAL: `ZONES` names the hashes of the player bodies' zones.  Which hash the game takes is not known; the names are read off
//!   where each zone lies on the two bodies, both of which store them in the order of the body record's list.

use std::collections::BTreeSet;

use p4k::P4k;
use p4k_formats::ivo;
use serde_json::Value;

use crate::itemstats::{comp, ItemStats};
use crate::weaponmodel::material_groups;

const BODY_LAYER: i64 = 0;
/// Deep enough to decode a chunk's lists.
const CHUNK_DEPTH: usize = 4;

const ZONES: [(u32, &str); 31] = [
    (2432608691, "torso01_zone"),
    (3955070026, "torso02_zone"),
    (3157836472, "torso03_zone"),
    (320886823, "torso04_zone"),
    (3044089349, "hips_zone"),
    (522799459, "underwear_zone"),
    (3553630895, "underwear_top_zone"),
    (1353240489, "l_shoulder_zone"),
    (3734923156, "l_arm01_zone"),
    (2158656605, "l_arm02_zone"),
    (2786327254, "l_arm03_zone"),
    (720472639, "l_arm04_zone"),
    (223569136, "l_arm05_zone"),
    (3335329176, "l_hand_zone"),
    (305801918, "l_leg01_zone"),
    (4216078907, "l_leg02_zone"),
    (3307813788, "l_leg03_zone"),
    (1310796465, "l_leg04_zone"),
    (2816120557, "l_foot_zone"),
    (1020047223, "r_shoulder_zone"),
    (1220857574, "r_arm01_zone"),
    (2495460195, "r_arm02_zone"),
    (601819236, "r_arm03_zone"),
    (1733366137, "r_arm04_zone"),
    (2977709874, "r_arm05_zone"),
    (998859158, "r_hand_zone"),
    (52402792, "r_leg01_zone"),
    (410468673, "r_leg02_zone"),
    (2526608570, "r_leg03_zone"),
    (3186933963, "r_leg04_zone"),
    (3312375675, "r_foot_zone"),
];

/// The name of a zone of a body mesh, "" for a hash the bodies do not have.
pub fn zone_name(hash: u32) -> &'static str {
    ZONES.iter().find(|z| z.0 == hash).map_or("", |z| z.1)
}

/// The zones of each part `skin_parts` makes of the body mesh `skin_path`, as (name, triangles) in the order of the part's triangles.
pub fn skin_zones(p4k: &P4k, skin_path: &str) -> Vec<Vec<(&'static str, usize)>> {
    let stem = &skin_path[..skin_path.rfind('.').unwrap_or(skin_path.len())];
    let Some(data) = p4k
        .find_path(&format!("{stem}.skinm"), ".skinm")
        .and_then(|e| p4k.read(e).ok())
    else {
        return vec![];
    };
    let Ok(meshes) = ivo::parse_cgfm(&data) else {
        return vec![];
    };
    let Some(m) = meshes.first() else {
        return vec![];
    };
    let name = |mat_id: u32| {
        m.zone_ids
            .get((mat_id >> 16) as usize)
            .map_or("", |h| zone_name(*h))
    };
    material_groups(m)
        .values()
        .map(|subsets| {
            subsets
                .iter()
                .map(|s| (name(s.mat_id), s.num_indices as usize / 3))
                .collect()
        })
        .collect()
}

/// The zones of the body that an item with these clothing chunks hides.
fn hidden_by_chunks(chunks: &Value) -> BTreeSet<String> {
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
        .as_array()
        .into_iter()
        .flatten()
        .filter(|c| {
            c["Layer"].as_i64().is_some_and(|l| l > BODY_LAYER) && !kept(c) && !conditional(c)
        })
        .filter_map(|c| c["MeshChunk"].as_str())
        .map(str::to_owned)
        .collect()
}

/// The body zones that wearing the item `cls` hides.
pub fn hidden_by(stats: &ItemStats, cls: &str) -> BTreeSet<String> {
    let Some(data) = stats.record(cls, CHUNK_DEPTH) else {
        return BTreeSet::new();
    };
    hidden_by_chunks(&comp(&data, "SCItemClothingParams")["Chunks"])
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn an_item_above_the_body_hides_the_zones_it_lists() {
        let chunk = |zone: &str, layer: i64, visible: &[i64], conditions: &[i64]| json!({"MeshChunk": zone, "Layer": layer, "VisibleLayers": visible, "VisibilityConditions": conditions});
        let chunks = json!([
            chunk("hips_zone", 2, &[], &[]),
            chunk("torso01_zone", 0, &[], &[]),
            chunk("l_arm02_zone", 1, &[0], &[]),
            chunk("omega_core_zone", 2, &[], &[1])
        ]);
        assert_eq!(
            hidden_by_chunks(&chunks),
            BTreeSet::from(["hips_zone".to_owned()])
        );
        assert!(hidden_by_chunks(&Value::Null).is_empty());
    }

    #[test]
    fn a_zone_has_one_name_and_one_hash() {
        let names: BTreeSet<_> = ZONES.iter().map(|z| z.1).collect();
        let hashes: BTreeSet<_> = ZONES.iter().map(|z| z.0).collect();
        assert_eq!((names.len(), hashes.len()), (ZONES.len(), ZONES.len()));
        assert_eq!((zone_name(522799459), zone_name(1)), ("underwear_zone", ""));
    }
}

//! A planet's rivers from the archive: the courses of its definition with the channels of the river profile file, and what their water
//! materials say (see `p4k_formats::planetriver` for the courses and the ground they carve).

use p4k::P4k;
use p4k_formats::mtl;
use p4k_formats::planetriver::{courses, Course};
use serde_json::{json, Value};

use crate::planetsky::{colour, dds_path, number};

/// The river profiles of the game's libraries.
const PROFILE_FILE: &str = "Data/Libs/riverprofiles.json";
/// The texture slots of a river's water material that hold the foam picture and the normal map of the flow.
const FOAM_SLOT: &str = "TexSlot3";
const FLOW_SLOT: &str = "TexSlot5";

/// The river courses of a body's definition; none when it has none or the profile file cannot be read.
pub fn river_courses(p4k: &P4k, def: &Value) -> Vec<Course> {
    let params = &def["data"]["riverParams"];
    if params["data"].as_array().is_none_or(Vec::is_empty) {
        return vec![];
    }
    p4k.find_path(PROFILE_FILE, ".json")
        .and_then(|e| p4k.read(e).ok())
        .and_then(|b| serde_json::from_slice(&b).ok())
        .map_or_else(Vec::new, |profiles| courses(params, &profiles))
}

/// What the water material named by a profile says: `{ deep, coast, flow, normals, foam }` (linear colours, `FlowAmount`, and the archive
/// paths of the flow's normal map and the foam picture, `null` when absent); `None` when the material cannot be read.
pub fn river_material(p4k: &P4k, path: &str) -> Option<Value> {
    let path = path.replace('\\', "/");
    let path = if path.to_lowercase().ends_with(".mtl") {
        path
    } else {
        format!("{path}.mtl")
    };
    let e = p4k.find_path(&path, ".mtl")?;
    let sm = mtl::parse_mtl(&p4k.read(e).ok()?).ok()?.into_iter().next()?;
    let slot = |name: &str| dds_path(p4k, sm.texture(name).unwrap_or(""));
    Some(json!({
        "deep": sm.diffuse, "coast": colour(&sm, "CoastTransitionColor"), "flow": number(&sm, "FlowAmount"),
        "normals": slot(FLOW_SLOT), "foam": slot(FOAM_SLOT),
    }))
}

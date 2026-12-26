//! The wheels of a ground vehicle as a rig: each wheel with what carries it, placed on the hull, and the bones a viewer turns to steer and
//! spin it.  The hull model has no wheels of its own.
//!
//! * CONFIRMED on the archive (Ursa, ROC, Cyclone, Mule, PTV): each `SubPartWheel` part of the vehicle definition names the helper node of
//!   the hull it sits at (`component`), a `.cga` of one corner (tyre, hub, arms) and the node of it that is the tyre (`geometryname`); its
//!   `canSteer` says whether it turns.  A `Modification` replaces files by the `id` of their `SubPart`, an empty name taking the part away.
//! * INFERRED: the file is placed so that the origin of its tyre node is on the helper, turned as the helper is (the rear helpers of some
//!   vehicles are turned half round and take a left wheel).  The tyre and the nodes under it spin; the nodes above it that share its origin
//!   (hub, spoke) steer with it without spinning; the rest of the file stands still.

use std::collections::{HashMap, HashSet};

use p4k::P4k;
use p4k_formats::cryxml::Element;
use p4k_formats::ivo::Node;
use p4k_formats::socpak::compose;
use p4k_formats::xmlq;

use crate::itemmaterials::ItemMaterials;
use crate::shipgear::{move_part_with_normals, push_part, rigid, GearRig};
use crate::ships::Ships;
use crate::swaps::vehicle_definition;
use crate::weaponmodel::{cgf_model_nodes, Mat, NodedModel};

const WHEEL_CLASS: &str = "SubPartWheel";
/// In the name of a node that is only shown on a damaged wheel.
const DAMAGE_WORDS: [&str; 2] = ["damage", "dmg"];
/// In the name of the tyre node of a wheel that is never seen (inside the treads of a tank).
const UNSEEN_WORDS: [&str; 2] = ["invisible", "hidden"];
/// Nodes whose origins are this near share an axle, in metres.
const SAME_ORIGIN_M: f64 = 0.02;
/// The bone of what does not move.
const STILL_BONE: usize = 0;
/// The bones of one wheel: what steers only, then what also spins.
pub const BONES_PER_WHEEL: usize = 2;
/// A vertex names its bones in a byte.
const MAX_WHEELS: usize = 127;

/// The bone of what only steers of wheel `i`; the next one is that of what also spins.
pub fn steer_bone(i: usize) -> usize {
    STILL_BONE + 1 + i * BONES_PER_WHEEL
}

/// One wheel, in the hull's space.
#[derive(Debug, Clone, PartialEq)]
pub struct Wheel {
    /// The centre of the tyre: the point it spins and steers about.
    pub center: [f64; 3],
    pub radius: f64,
    pub steers: bool,
}

/// The wheels of one vehicle.
#[derive(Debug, Clone, Default)]
pub struct WheelRig {
    /// The meshes and their bones (no movement of their own: the viewer poses them).
    pub rig: GearRig,
    pub wheels: Vec<Wheel>,
}

/// What a wheel part of the definition says.
#[derive(Debug, Clone, PartialEq)]
struct WheelDef {
    /// The hull node it sits at.
    helper: String,
    file: String,
    tyre: String,
    steers: bool,
}

/// The wheels a vehicle definition gives, with the files of the modification `modification`.
fn wheel_defs(root: &Element, modification: &str) -> Vec<WheelDef> {
    // {sub part id: the file it has instead}
    let swapped: HashMap<&str, &str> = xmlq::iter(root, "Modification")
        .into_iter()
        .filter(|m| !modification.is_empty() && xmlq::attr(m, "name") == modification)
        .flat_map(|m| xmlq::iter(m, "Elem"))
        .filter(|e| xmlq::attr(e, "name") == "filename")
        .map(|e| (xmlq::attr(e, "idRef"), xmlq::attr(e, "value")))
        .collect();
    xmlq::iter(root, "Part")
        .into_iter()
        .filter(|p| xmlq::attr(p, "class") == WHEEL_CLASS)
        .filter_map(|p| {
            let sub = p.children.iter().find(|c| c.tag == "SubPart")?;
            let file = swapped
                .get(xmlq::attr(sub, "id"))
                .copied()
                .unwrap_or_else(|| xmlq::attr(sub, "filename"));
            let tyre = xmlq::attr(sub, "geometryname");
            // the part's name is the helper: the component may name a shared one (the road wheels of a tank)
            let helper = [xmlq::attr(p, "name"), xmlq::attr(p, "component")]
                .into_iter()
                .find(|n| !n.is_empty())?;
            let steers = p
                .children
                .iter()
                .any(|c| c.tag == WHEEL_CLASS && xmlq::attr(c, "canSteer") == "1");
            let unseen = UNSEEN_WORDS
                .iter()
                .any(|w| tyre.to_ascii_lowercase().contains(w));
            (!file.is_empty() && !tyre.is_empty() && !unseen).then(|| WheelDef {
                helper: helper.to_string(),
                file: file.to_string(),
                tyre: tyre.to_string(),
                steers,
            })
        })
        .collect()
}

/// For every node of a wheel file: whether it spins, only steers, or neither (the bone offsets 1, 0 or `None`).  Damaged looks are left
/// out: they are not in the map at all.
fn node_roles(nodes: &[Node], tyre: usize) -> HashMap<usize, Option<usize>> {
    let mut parent = vec![None; nodes.len()];
    for n in nodes {
        for &c in &n.children {
            if let Some(slot) = parent.get_mut(c as usize) {
                *slot = Some(n.index);
            }
        }
    }
    let under = |top: usize| {
        let mut seen = HashSet::new();
        let mut todo = vec![top];
        while let Some(i) = todo.pop() {
            if i < nodes.len() && seen.insert(i) {
                todo.extend(nodes[i].children.iter().map(|&c| c as usize));
            }
        }
        seen
    };
    // the highest node above the tyre that shares its origin; the root of the file is none
    let origin = |i: usize| [nodes[i].world[3], nodes[i].world[7], nodes[i].world[11]];
    let mut top = tyre;
    for _ in 0..nodes.len() {
        match parent[top] {
            Some(up)
                if parent[up].is_some()
                    && (0..3).all(|k| (origin(up)[k] - origin(tyre)[k]).abs() < SAME_ORIGIN_M) =>
            {
                top = up
            }
            _ => break,
        }
    }
    let (spins, steers) = (under(tyre), under(top));
    nodes
        .iter()
        .filter(|n| {
            let name = n.name.to_ascii_lowercase();
            !DAMAGE_WORDS.iter().any(|w| name.contains(w))
        })
        .map(|n| {
            let role = if spins.contains(&n.index) {
                Some(1)
            } else {
                steers.contains(&n.index).then_some(0)
            };
            (n.index, role)
        })
        .collect()
}

/// Where a wheel file goes: its tyre node's origin on the helper, turned as the helper is.
fn placement(helper: &Mat, tyre: &Mat) -> Mat {
    let back = [
        1.0, 0.0, 0.0, -tyre[3], 0.0, 1.0, 0.0, -tyre[7], 0.0, 0.0, 1.0, -tyre[11],
    ];
    compose(helper, &back)
}

/// The wheels of a vehicle class; no wheel for one that has none.
pub fn wheel_rig(p4k: &P4k, items: &ItemMaterials, ships: &Ships, cls: &str) -> WheelRig {
    let mut out = WheelRig::default();
    let Some((xml, modification)) = vehicle_definition(p4k, items, cls) else {
        return out;
    };
    let Ok(root) = xmlq::parse_any(&xml) else {
        return out;
    };
    let Some(hull) = items.class_geometry(cls) else {
        return out;
    };
    let helpers = ships.nodes_of(&hull);
    let mut files: HashMap<String, Option<NodedModel>> = HashMap::new();
    for def in wheel_defs(&root, &modification) {
        if out.wheels.len() >= MAX_WHEELS {
            break;
        }
        let Some(helper) = helpers.get(&def.helper.to_ascii_lowercase()) else {
            continue;
        };
        let Some(file) = files
            .entry(def.file.to_ascii_lowercase())
            .or_insert_with(|| cgf_model_nodes(p4k, items, &def.file, None).ok())
        else {
            continue;
        };
        let Some(tyre) = file
            .nodes
            .iter()
            .position(|n| n.name.eq_ignore_ascii_case(&def.tyre))
        else {
            continue;
        };
        let roles = node_roles(&file.nodes, tyre);
        let at = placement(helper, &file.nodes[tyre].world);
        let first = steer_bone(out.wheels.len());
        let (mut lo, mut hi) = ([f64::MAX; 3], [f64::MIN; 3]);
        for (part, node) in file.model.parts.iter().zip(&file.part_nodes) {
            let Some(role) = usize::try_from(*node).ok().and_then(|n| roles.get(&n)) else {
                continue;
            };
            let part = move_part_with_normals(part, &at);
            if *role == Some(1) {
                for v in &part.verts {
                    for k in 0..3 {
                        lo[k] = lo[k].min(v[k]);
                        hi[k] = hi[k].max(v[k]);
                    }
                }
            }
            let bone = role.map_or(STILL_BONE, |r| first + r);
            let skin = rigid(bone as u8, part.verts.len());
            push_part(&mut out.rig, part, skin);
        }
        if lo[2] > hi[2] {
            continue;
        }
        out.wheels.push(Wheel {
            center: [0, 1, 2].map(|k| (lo[k] + hi[k]) / 2.0),
            radius: (hi[2] - lo[2]) / 2.0,
            steers: def.steers,
        });
        out.rig.bones = steer_bone(out.wheels.len());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use p4k_formats::plainxml;

    const XML: &[u8] = br#"<V><Parts>
        <Part name="w1" class="SubPartWheel" component="w1"><SubPartWheel canSteer="1"/>
          <SubPart filename="a.cga" geometryname="tyre" id="g1"/></Part>
        <Part name="w2" class="SubPartWheel" component="shared"><SubPartWheel/>
          <SubPart filename="b.cga" geometryname="tyre" id="g2"/></Part>
        <Part name="w3" class="SubPartWheel"><SubPart filename="c.cga" geometryname="wheel_hidden"/></Part>
      </Parts>
      <Modifications><Modification name="Wide"><Elems>
        <Elem idRef="g1" name="filename" value="wide.cga"/><Elem idRef="g2" name="filename" value=""/>
      </Elems></Modification></Modifications></V>"#;

    #[test]
    fn the_wheels_of_a_definition_and_of_its_modification() {
        let root = plainxml::parse(XML).unwrap();
        let got = wheel_defs(&root, "");
        let brief: Vec<_> = got
            .iter()
            .map(|w| (w.helper.as_str(), w.file.as_str(), w.steers))
            .collect();
        assert_eq!(brief, [("w1", "a.cga", true), ("w2", "b.cga", false)]);
        let wide = wheel_defs(&root, "Wide");
        assert_eq!(wide.len(), 1);
        assert_eq!(wide[0].file, "wide.cga");
    }

    fn node(index: usize, name: &str, y: f64, children: &[u16]) -> Node {
        let mut world = [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0];
        world[7] = y;
        Node {
            index,
            name: name.to_owned(),
            props: String::new(),
            world,
            local: world,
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
    fn the_tyre_spins_its_hub_steers_and_the_arm_stays() {
        let nodes = [
            node(0, "root", 1.0, &[1]),
            node(1, "arm", 0.0, &[2]),
            node(2, "hub", 1.0, &[3, 4, 5]),
            node(3, "tyre", 1.0, &[]),
            node(4, "mudguard", 2.0, &[]),
            node(5, "tyre_damage", 1.0, &[]),
        ];
        let roles = node_roles(&nodes, 3);
        assert_eq!(roles.get(&3), Some(&Some(1)));
        assert_eq!(roles.get(&2), Some(&Some(0)));
        assert_eq!(roles.get(&4), Some(&Some(0)));
        assert_eq!(roles.get(&1), Some(&None));
        assert_eq!(roles.get(&5), None);
    }

    #[test]
    fn a_file_goes_where_its_tyre_is_on_the_helper() {
        let half_round = [-1.0, 0.0, 0.0, 2.0, 0.0, -1.0, 0.0, -3.0, 0.0, 0.0, 1.0, 0.5];
        let tyre = [1.0, 0.0, 0.0, 1.0, 0.0, 1.0, 0.0, 4.0, 0.0, 0.0, 1.0, -1.0];
        let m = placement(&half_round, &tyre);
        // the tyre's origin lands on the helper
        let at: Vec<f64> = (0..3)
            .map(|r| m[4 * r] * 1.0 + m[4 * r + 1] * 4.0 - m[4 * r + 2] + m[4 * r + 3])
            .collect();
        assert_eq!(at, [2.0, -3.0, 0.5]);
        assert_eq!(steer_bone(0), 1);
        assert_eq!(steer_bone(2), 5);
    }
}

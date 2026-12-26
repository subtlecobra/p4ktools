//! Where the thrusters of a ship blow out, and how the game's own effects look there: the data a viewer needs to draw engine
//! glow without the particle system.
//!
//! * CONFIRMED  a thruster item names its effects in `SEntityComponentEffects` as tagged particle effects (`Thrust`, `Engine
//!   Trail`, ...), each attached to a node of the item's model (`boneAttachment`, seen as `exhaust`).
//! * CONFIRMED  the plume is made of additive sprites thrown along the node's Y axis: their speed times their lifetime is how far
//!   it reaches, `Size` how large its sprites are, `Color` times the first key of the colour curve the colour at the nozzle.
//! * INFERRED   the narrowest of the moving sprites is the core that is seen as the jet.
//! * INFERRED   the sign of the speed gives the way out (negative: against the node's Y axis), and the trail's override colour is
//!   the colour it is seen in.

use std::collections::HashMap;

use serde_json::Value;

use crate::fxlib;
use crate::ships::{Mat, Ships, TreeNode};
use p4k_formats::socpak::compose;

/// The tags of a thruster's effects (the GUIDs of their records; the effects' own names vary from ship to ship).
const TAG_THRUST: &str = "eb736d5b-c639-48b0-852f-f18d919e1795";
const TAG_TRAIL: &str = "380b1b8a-2872-44c9-855a-69bff8563c0d";
const EFFECTS_COMPONENT: &str = "SEntityComponentEffects";
const RECORD_DEPTH: usize = 12;
/// The item types that are thrusters.
const THRUSTER_TYPES: [&str; 2] = ["MainThruster", "ManneuverThruster"];

/// The plume at a nozzle, or the trail behind it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Look {
    pub color: [f64; 3],
    /// Metres across.
    pub width: f64,
    /// How far the plume reaches (metres); for a trail how long it lasts (seconds).
    pub reach: f64,
}

/// One nozzle, in the ship's frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Nozzle {
    pub at: [f64; 3],
    /// The way the exhaust leaves (unit).
    pub dir: [f64; 3],
    /// A main thruster, not a manoeuvring one.
    pub main: bool,
    pub plume: Look,
    pub trail: Option<Look>,
}

/// One plume of a thruster class, in the frame of the node it names.
#[derive(Clone, Debug)]
struct ClassFx {
    main: bool,
    node: String,
    offset: [f64; 3],
    /// +1 or -1: the way out along the node's Y axis.
    way: f64,
    plume: Look,
    trail: Option<Look>,
}

fn num(v: &Value, i: usize) -> f64 {
    v.get(i).and_then(Value::as_f64).unwrap_or(0.0)
}

/// An emitter's colour as it leaves: its colour times the first key of the curve over its age.
fn colour(e: &Value) -> [f64; 3] {
    let key = e.get("colorAge").and_then(|a| a.get(0));
    [0, 1, 2].map(|i| e.get("color").map_or(1.0, |c| num(c, i)) * key.map_or(1.0, |k| num(k, i + 1)))
}

/// The plume of the emitters of a thrust effect, from its additive sprites that move: the colour and reach of the one that
/// goes furthest, at the width of the narrowest (the core; the wide ones are haze around it). With none (a plume of a mesh),
/// its light's colour with no reach. The sign is the way along Y the sprites go.
fn plume_of(emitters: &[Value]) -> Option<(Look, f64)> {
    let is = |e: &Value, k: &str, v: &str| e.get(k).and_then(Value::as_str) == Some(v);
    let size = |e: &Value| e.get("size").map_or(0.0, |v| num(v, 0));
    let mut best: Option<(Look, f64)> = None;
    let mut width = f64::INFINITY;
    for e in emitters.iter().filter(|e| is(e, "role", "sprite") && is(e, "blend", "add")) {
        let speed = e.get("speed").map_or(0.0, |v| num(v, 0));
        let reach = speed.abs() * e.get("life").map_or(0.0, |v| num(v, 0));
        if reach <= 0.0 {
            continue;
        }
        width = width.min(size(e));
        if best.is_none_or(|(b, _)| reach > b.reach) {
            best = Some((Look { color: colour(e), width: 0.0, reach }, speed.signum()));
        }
    }
    if let Some((look, way)) = best {
        return Some((Look { width, ..look }, way));
    }
    let light = emitters.iter().find(|e| is(e, "role", "light"))?;
    Some((Look { color: colour(light), width: size(light), reach: 0.0 }, -1.0))
}

fn tag_effects(record: &Value) -> &[Value] {
    record
        .pointer("/entityEffects/particleEffects/tagEffects")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[])
}

/// The tags of a record that are `tag` and not switched off.
fn tagged<'v>(tags: &'v [Value], tag: &'v str) -> impl Iterator<Item = &'v Value> {
    tags.iter().filter(move |t| t.pointer("/tag/2").and_then(Value::as_str) == Some(tag) && t.get("enabled").and_then(Value::as_bool) != Some(false))
}

/// The emitters of the effect a tag names.
fn emitters_of(ships: &Ships, tag: &Value) -> Option<Vec<Value>> {
    let path = tag.pointer("/particleEffect/path")?.as_str()?;
    let (guid, lib, name) = fxlib::split_effect_path(path)?;
    fxlib::effect_emitters(ships.p4k, &lib, &guid, &name)
}

/// The trail of a tag: the generic effect's size and lifetime, in the colour the tag sets over it.
fn trail_of(ships: &Ships, tag: &Value) -> Option<Look> {
    let emitters = emitters_of(ships, tag)?;
    let e = emitters.iter().find(|e| e.get("role").and_then(Value::as_str) == Some("sprite"))?;
    let over = tag.get("propertyLinks").and_then(Value::as_array).into_iter().flatten().flat_map(|l| l.get("modifiers").and_then(Value::as_array).into_iter().flatten()).find_map(|m| m.get("overrideColor"));
    let color = over.map_or_else(|| colour(e), |c| ["r", "g", "b"].map(|k| c.get(k).and_then(Value::as_f64).unwrap_or(0.0)));
    Some(Look { color, width: e.get("size").map_or(0.0, |v| num(v, 0)), reach: e.get("life").map_or(0.0, |v| num(v, 0)) })
}

/// The plumes of a class: none for what is no thruster or has no effects.
fn class_fx(ships: &Ships, cls: &str) -> Vec<ClassFx> {
    let Some(kind) = ships.item_type(cls).filter(|k| THRUSTER_TYPES.contains(&k.as_str())) else { return vec![] };
    let Some(record) = ships.component(cls, EFFECTS_COMPONENT, RECORD_DEPTH) else { return vec![] };
    let tags = tag_effects(&record);
    // a thruster with two nozzles names a trail for each, in the order of its plumes; one trail serves all of them
    let trails: Vec<Option<Look>> = tagged(tags, TAG_TRAIL).map(|t| trail_of(ships, t)).collect();
    tagged(tags, TAG_THRUST)
        .enumerate()
        .filter_map(|(i, thrust)| {
            let (plume, way) = plume_of(&emitters_of(ships, thrust)?)?;
            let node = thrust.pointer("/attachmentSettings/boneAttachment").and_then(Value::as_str).unwrap_or("").to_lowercase();
            let at = |k: &str| thrust.pointer(&format!("/attachmentSettings/offset/Position/{k}")).and_then(Value::as_f64).unwrap_or(0.0);
            let trail = trails.get(i).or_else(|| trails.first()).copied().flatten();
            Some(ClassFx { main: kind == THRUSTER_TYPES[0], node, offset: [at("x"), at("y"), at("z")], way, plume, trail })
        })
        .collect()
}

/// The nozzle of `fx` on a thruster model placed by `m`, given the node it names (identity without it).
fn placed(fx: &ClassFx, m: &Mat, node: Option<&Mat>) -> Nozzle {
    let local = node.map_or(*m, |n| compose(m, n));
    let [x, y, z] = fx.offset;
    let at = [0, 1, 2].map(|r| local[r * 4] * x + local[r * 4 + 1] * y + local[r * 4 + 2] * z + local[r * 4 + 3]);
    let axis = [local[1], local[5], local[9]];
    let len = axis.iter().map(|v| v * v).sum::<f64>().sqrt();
    let len = if len > 0.0 { len } else { 1.0 };
    Nozzle { at, dir: axis.map(|v| v / len * fx.way), main: fx.main, plume: fx.plume, trail: fx.trail }
}

/// The nozzles of the ship `cls` with its default loadout, `swaps` ({port path: class}) replacing parts of it.
pub fn nozzles(ships: &Ships, cls: &str, swaps: Option<&HashMap<String, String>>) -> Vec<Nozzle> {
    fn walk(ships: &Ships, nodes: &[TreeNode], seen: &mut HashMap<String, Vec<ClassFx>>, out: &mut Vec<Nozzle>) {
        for n in nodes {
            if let (Some(m), Some(geo)) = (n.m, n.geo.as_deref()) {
                let fx = seen.entry(n.cls.clone()).or_insert_with(|| class_fx(ships, &n.cls));
                out.extend(fx.iter().map(|fx| placed(fx, &m, ships.nodes_of(geo).get(&fx.node))));
            }
            walk(ships, &n.children, seen, out);
        }
    }
    let mut unplaced = 0;
    let tree = ships.loadout_tree(cls, &mut unplaced, swaps, None);
    let mut out = vec![];
    walk(ships, &tree, &mut HashMap::new(), &mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn sprite(speed: f64, life: f64, size: f64, color: [f64; 3]) -> Value {
        json!({"role": "sprite", "blend": "add", "speed": [speed, 0.0], "life": [life, 0.0], "size": [size, 0.0], "colorAge": [[0.0, color[0], color[1], color[2]]]})
    }

    #[test]
    fn the_plume_goes_as_far_as_the_longest_sprite_as_wide_as_the_narrowest() {
        let emitters = vec![sprite(-10.0, 0.1, 2.0, [1.0, 0.0, 0.0]), sprite(-40.0, 0.2, 1.0, [0.0, 0.0, 1.0]), sprite(0.0, 1.0, 1000.0, [0.0, 1.0, 0.0])];
        let (look, way) = plume_of(&emitters).expect("a plume");
        assert_eq!((look.color, look.width, look.reach, way), ([0.0, 0.0, 1.0], 1.0, 8.0, -1.0));
    }

    #[test]
    fn without_a_moving_sprite_the_light_gives_the_colour() {
        let light = json!({"role": "light", "size": [1.5, 0.0], "color": [0.1, 0.2, 0.3]});
        let (look, _) = plume_of(&[light]).expect("a glow");
        assert_eq!((look.color, look.width, look.reach), ([0.1, 0.2, 0.3], 1.5, 0.0));
        assert!(plume_of(&[]).is_none());
    }

    #[test]
    fn a_nozzle_points_along_its_node_and_sits_at_its_offset() {
        let look = Look { color: [1.0; 3], width: 1.0, reach: 6.0 };
        let fx = ClassFx { main: true, node: "exhaust".into(), offset: [0.0, 0.5, 0.0], way: -1.0, plume: look, trail: None };
        // the thruster mounted 10 m back, its node 2 m further back still
        let mount = [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, -10.0, 0.0, 0.0, 1.0, 1.0];
        let node = [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, -2.0, 0.0, 0.0, 1.0, 0.0];
        let n = placed(&fx, &mount, Some(&node));
        assert_eq!((n.at, n.dir), ([0.0, -11.5, 1.0], [-0.0, -1.0, -0.0]));
    }
}

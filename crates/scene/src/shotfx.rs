//! What the game shows when a weapon fires or something explodes, gathered for one class: the particle effects (see
//! `particles`), the bolt of its ammunition, the lights and where on the model the shots leave.
//!
//! * CONFIRMED  a gun's fire actions name their effects (`fireEffects`), third and first person, and its beam effects
//!   (`beamEffects`); the ammunition names a trail (`trailParticles`), an impact (`hitEffect`, a `MaterialEffects` entry that
//!   names an effect per surface), an explosion and a bolt material (`Laser_projectile` shader parameters); a missile names its
//!   explosion in `DeathExplosionParams` and its trail in its entity effects; weapon models carry `muzzle` nodes.
//! * INFERRED   the muzzle effect is made of the effects of the first fire action that are not driven by heat, not a casing
//!   and not a vent; a beam's purpose is told by its `hitEffectName`.

use std::collections::BTreeMap;

use p4k_formats::cryxml::{self, Element};
use serde_json::{json, Map, Value};

use crate::fxlib;
use crate::itemstats::ItemStats;
use crate::particles::{self, Textures};
use crate::weaponmodel::{self, Ctx, Mat};

const WEAPON_COMPONENT: &str = "SCItemWeaponComponentParams";
const AMMO_COMPONENT: &str = "SAmmoContainerComponentParams";
const HEALTH_COMPONENT: &str = "SHealthComponentParams";
const EXPLOSION_KEY: &str = "DeathExplosionParams";
const RECORD_DEPTH: usize = 14;
const MATERIAL_EFFECTS: &str = "Data/Libs/MaterialEffects/MaterialEffects.xml";
const FX_LIBRARIES: &str = "Data/Libs/MaterialEffects/FXLibs/";
/// The source of an effect that shows heat, not a shot.
const HEAT_SOURCE: &str = "Heat";
/// The helpers of effects that are no muzzle flash hold one of these.
const NOT_MUZZLE: [&str; 3] = ["shell", "vent", "hole"];
const SHELL_HELPER: &str = "shell";
/// The surfaces whose impacts are sent: what a shot most often ends on, and a body.
const SURFACES: [&str; 4] = ["default", "metal", "concrete", "flesh_human"];
/// The node names of a muzzle, the best first.
const MUZZLE_NODES: [&str; 4] = ["muzzle_out", "muzzle_flash", "muzzle", "barrel_0"];
/// The most muzzle points of one weapon.
const MAX_MUZZLES: usize = 8;
/// What a beam is for, by what the name of its hit effect contains.
const BEAM_PURPOSES: [(&str, &str); 6] = [("tractor", "tractor"), ("salvage", "salvage"), ("repair", "salvage"), ("mining", "mining"), ("multitool", "heal"), ("med", "heal")];

fn num(v: Option<&Value>) -> f64 {
    v.and_then(Value::as_f64).unwrap_or(0.0)
}

fn effect_path<'v>(effect: &'v Value, side: &str) -> Option<&'v str> {
    effect.get(side)?.get("path")?.as_str().filter(|p| p.contains('|'))
}

fn record(ctx: &Ctx, index: usize) -> Option<Value> {
    let core = ctx.items.datacore()?;
    core.record_data(&core.record(index).ok()?, RECORD_DEPTH).ok().map(|v| v.to_json())
}

/// The record a `["ref", n, guid]` value points at.
fn follow(ctx: &Ctx, reference: Option<&Value>) -> Option<Value> {
    record(ctx, ctx.items.guid_record(reference?.get(2)?.as_str()?)?)
}

/// The record of an item class.
fn entity(ctx: &Ctx, class: &str) -> Option<Value> {
    let index = *ctx.items.datacore()?.record_index().get(&format!("{}{class}", crate::ships::RECORD))?.first()?;
    record(ctx, index)
}

struct Gather<'a, 'c> {
    ctx: &'a Ctx<'c>,
    textures: Textures,
    read: BTreeMap<String, Vec<Value>>,
}

impl Gather<'_, '_> {
    fn effect(&mut self, path: Option<&str>) -> Vec<Value> {
        let Some(path) = path else { return vec![] };
        if let Some(e) = self.read.get(path) {
            return e.clone();
        }
        let out = particles::effect(self.ctx.p4k, path, &mut self.textures);
        self.read.insert(path.to_owned(), out.clone());
        out
    }

    /// Several effects as one: the parents of the later ones are moved to their new places.
    fn joined(&mut self, paths: &[String]) -> Vec<Value> {
        let mut out: Vec<Value> = vec![];
        for path in paths {
            let base = out.len();
            for mut e in self.effect(Some(path)) {
                if let Some(p) = e.get("parent").and_then(Value::as_u64) {
                    e["parent"] = json!(p as usize + base);
                }
                out.push(e);
            }
        }
        out
    }

    /// The effects of the fire actions of a weapon component whose helper passes, third person then first person.
    fn fire_effects(&mut self, weapon: &Value, casings: bool) -> (Vec<Value>, Vec<Value>) {
        for (outer, action) in ItemStats::modes(weapon) {
            let (mut third, mut first) = (vec![], vec![]);
            for effect in [outer, action].iter().filter_map(|a| a.get("fireEffects").and_then(Value::as_array)).flatten() {
                let helper = effect.get("helper").and_then(Value::as_str).unwrap_or("").to_lowercase();
                let wanted = if casings { helper.contains(SHELL_HELPER) } else { !NOT_MUZZLE.iter().any(|n| helper.contains(n)) };
                if !wanted || effect.get("modifierSource").and_then(Value::as_str) == Some(HEAT_SOURCE) {
                    continue;
                }
                let (a, b) = (effect_path(effect, "thirdPerson"), effect_path(effect, "firstPerson"));
                for (list, path) in [(&mut third, a.or(b)), (&mut first, b.or(a))] {
                    if let Some(path) = path.filter(|p| !list.iter().any(|x: &String| x == p)) {
                        list.push(path.to_owned());
                    }
                }
            }
            if !third.is_empty() {
                return (self.joined(&third), self.joined(&first));
            }
        }
        (vec![], vec![])
    }

    /// The beam effects of a weapon by what they are for.
    fn beams(&mut self, weapon: &Value) -> Map<String, Value> {
        fn walk<'v>(v: &'v Value, out: &mut Vec<&'v Value>) {
            match v {
                Value::Object(m) => {
                    if m.contains_key("beamEffects") {
                        out.push(v);
                    }
                    m.values().for_each(|x| walk(x, out));
                }
                Value::Array(a) => a.iter().for_each(|x| walk(x, out)),
                _ => {}
            }
        }
        let mut groups = vec![];
        walk(weapon, &mut groups);
        let mut paths: BTreeMap<&str, Vec<String>> = BTreeMap::new();
        for group in groups {
            let hit = group.get("hitEffectName").and_then(Value::as_str).unwrap_or("").to_lowercase();
            let purpose = BEAM_PURPOSES.iter().find(|(word, _)| hit.contains(word)).map_or("other", |(_, p)| p);
            let list = paths.entry(purpose).or_default();
            for effect in group.get("beamEffects").and_then(Value::as_array).into_iter().flatten() {
                let path = effect_path(effect, "thirdPersonParticleEffect").or_else(|| effect_path(effect, "particleEffect"));
                if let Some(path) = path.filter(|p| !list.iter().any(|x| x == p)) {
                    list.push(path.to_owned());
                }
            }
        }
        paths.into_iter().map(|(purpose, list)| (purpose.to_owned(), Value::Array(self.joined(&list)))).filter(|(_, v)| v.as_array().is_some_and(|a| !a.is_empty())).collect()
    }

    fn xml(&self, path: &str) -> Option<Element> {
        let entry = self.ctx.p4k.get(path).or_else(|| self.ctx.p4k.find_path(path.strip_prefix("Data/").unwrap_or(path), &path[path.rfind('.')?..]))?;
        cryxml::parse(&self.ctx.p4k.read(entry).ok()?).ok()
    }

    /// The effects of a hit, per surface: the `MaterialEffects` entry of the ammunition's `hitEffect`.
    fn impacts(&mut self, name: &str) -> Map<String, Value> {
        let mut out = Map::new();
        let Some(root) = self.xml(MATERIAL_EFFECTS).filter(|_| !name.is_empty()) else { return out };
        let mut customs = vec![];
        root.iter("CustomEffect", &mut customs);
        let Some(custom) = customs.into_iter().find(|c| c.get("name") == Some(name)) else { return out };
        for surface in SURFACES {
            let Some((lib, effect)) = custom.children.iter().find(|g| g.get("name") == Some(surface)).and_then(|g| g.get("fx")?.split_once(':')) else { continue };
            let Some(library) = self.xml(&format!("{FX_LIBRARIES}{lib}.xml")) else { continue };
            let mut effects = vec![];
            library.iter("Effect", &mut effects);
            let Some(found) = effects.into_iter().find(|e| e.get("name") == Some(effect)) else { continue };
            fn named(el: &Element) -> Option<String> {
                Some(el.find("Name")?.text.trim().to_owned()).filter(|t| t.contains('|'))
            }
            let mut paths: Vec<String> = found.children.iter().filter(|c| c.tag == "Particle").filter_map(named).collect();
            // one of a random choice
            paths.extend(found.children.iter().filter(|c| c.tag == "RandEffect").filter_map(|r| r.children.iter().filter(|c| c.tag == "Particle").find_map(named)));
            paths.dedup();
            out.insert(surface.to_owned(), Value::Array(self.joined(&paths)));
        }
        out
    }

    /// The bolt of a `Laser_projectile` material.
    fn bolt(&self, visual: &Value) -> Option<Value> {
        let material = visual.pointer("/Material/path").and_then(Value::as_str).filter(|p| !p.is_empty())?;
        let root = self.xml(&format!("Data/{}", material.replace('\\', "/")))?;
        let mut found = vec![];
        root.iter("PublicParams", &mut found);
        let params = found.into_iter().find(|p| p.get("CoreColor").is_some())?;
        let number = |k: &str, d: f64| params.get(k).and_then(|v| v.parse::<f64>().ok()).unwrap_or(d);
        let colour = |k: &str| {
            let mut parts = params.get(k).unwrap_or("").split(',').map(|x| x.trim().parse::<f64>().unwrap_or(0.0));
            [0; 3].map(|_| parts.next().unwrap_or(0.0))
        };
        Some(json!({
            "core": colour("CoreColor"), "fog": colour("FogColor"), "coreIntensity": number("CoreIntensity", 1.0), "coreFalloff": number("CoreFalloff", 0.0),
            "fogIntensity": number("FogIntensity", 0.0), "fogPower": number("FogPower", 0.0), "luminance": number("Luminance", 0.5),
            "capHead": number("CapSize1", 0.2), "capTail": number("CapSize2", 0.2), "tailFade": number("TailFadeExponent", 1.0),
            "radius": num(visual.get("geometryRadius")), "length": num(visual.get("maxLength")),
        }))
    }

    fn ammo(&mut self, class: &str, weapon: &Value) -> Value {
        let named = |c: &Value| c.pointer("/ammoParamsRecord/2").and_then(Value::as_str).is_some_and(|g| !g.starts_with("00000000"));
        let container = self.ctx.ships.component(class, AMMO_COMPONENT, RECORD_DEPTH).filter(named).or_else(|| {
            let magazine = follow(self.ctx, weapon.get("ammoContainerRecord"))?;
            Some(crate::itemstats::comp(&magazine, AMMO_COMPONENT).clone())
        });
        let Some(ammo) = container.and_then(|c| follow(self.ctx, c.get("ammoParamsRecord"))) else { return Value::Null };
        let visual = ammo.pointer("/projectileParams/visualParams").cloned().unwrap_or(Value::Null);
        let light = ammo.get("lightPoolParams").map(|l| {
            let colour = ["r", "g", "b"].map(|k| num(l.pointer(&format!("/diffuseColor/{k}"))));
            json!({ "color": colour, "radius": num(l.get("radius")), "intensity": num(l.get("diffuseMultiplier")) })
        });
        let trail = ammo.pointer("/trailParticles/path").and_then(Value::as_str).filter(|p| p.contains('|')).map(str::to_owned);
        let explosion = fxlib::find_key(&ammo, "explosionParams").and_then(|x| effect_path(x, "effect")).map(str::to_owned);
        json!({
            "speed": num(ammo.get("speed")), "lifetime": num(ammo.get("lifetime")), "light": light, "bolt": self.bolt(&visual),
            "trail": self.effect(trail.as_deref()), "explosion": self.effect(explosion.as_deref()),
            "impact": self.impacts(visual.get("hitEffect").and_then(Value::as_str).unwrap_or("")),
        })
    }

    /// Where on the weapon (its own space, +Y forward) its shots leave: the muzzle nodes of its model and of what is on it.
    fn muzzles(&self, class: &str) -> Vec<[f64; 3]> {
        let ctx = self.ctx;
        let load = |cls: &str| ctx.weapons.model_path(ctx.p4k, cls).and_then(|p| weaponmodel::load_model(ctx.p4k, ctx.items, &p, None).ok());
        let mut frames: Vec<(String, Mat)> = load(class).map(|m| m.frames.into_iter().collect()).unwrap_or_default();
        if let Ok(scene) = weaponmodel::build_scene(ctx, class, &Default::default()) {
            for row in scene.rows.iter().filter(|r| !r.cls.is_empty()) {
                let (Some(at), Some(model)) = (row.m, load(&row.cls)) else { continue };
                frames.extend(model.frames.into_iter().map(|(name, m)| (name, p4k_formats::socpak::compose(&at, &m))));
            }
        }
        muzzle_points(&frames)
    }
}

/// The places of the best-named muzzle nodes, each once, in the order of their names.
fn muzzle_points(frames: &[(String, Mat)]) -> Vec<[f64; 3]> {
    for word in MUZZLE_NODES {
        let mut found: Vec<&(String, Mat)> = frames.iter().filter(|(n, _)| n.contains(word)).collect();
        if found.is_empty() {
            continue;
        }
        found.sort_by(|a, b| a.0.cmp(&b.0));
        let mut out: Vec<[f64; 3]> = vec![];
        for (_, m) in found {
            let at = [m[3], m[7], m[11]].map(|v| (v * 1000.0).round() / 1000.0);
            if !out.contains(&at) && out.len() < MAX_MUZZLES {
                out.push(at);
            }
        }
        return out;
    }
    vec![]
}

/// What `class` shows when it fires or explodes. `textures` are the archive paths the emitters' `tex` numbers name.
pub fn look(ctx: &Ctx, class: &str) -> Value {
    let mut g = Gather { ctx, textures: Textures::default(), read: BTreeMap::new() };
    let weapon = ctx.ships.component(class, WEAPON_COMPONENT, RECORD_DEPTH);
    let health = ctx.ships.component(class, HEALTH_COMPONENT, RECORD_DEPTH);
    let blast = health.as_ref().and_then(|h| fxlib::find_key(h, EXPLOSION_KEY)).and_then(|x| effect_path(x, "effect")).map(str::to_owned);
    // the effects an entity plays by itself: a missile's trail
    let trail: Vec<String> = entity(ctx, class)
        .as_ref()
        .and_then(|e| fxlib::find_key(e, "particleEffects")?.get("tagEffects")?.as_array().cloned())
        .unwrap_or_default()
        .iter()
        .filter_map(|t| effect_path(t, "particleEffect"))
        .filter(|p| p.to_lowercase().contains("trail"))
        .map(str::to_owned)
        .collect();
    let mut out = Map::new();
    if let Some(weapon) = &weapon {
        let (muzzle, muzzle1) = g.fire_effects(weapon, false);
        let (shell, _) = g.fire_effects(weapon, true);
        out.insert("muzzle".into(), Value::Array(muzzle));
        out.insert("muzzle1".into(), Value::Array(muzzle1));
        out.insert("shell".into(), Value::Array(shell));
        out.insert("beams".into(), Value::Object(g.beams(weapon)));
        out.insert("ammo".into(), g.ammo(class, weapon));
        out.insert("points".into(), json!(g.muzzles(class)));
    }
    out.insert("blast".into(), Value::Array(g.effect(blast.as_deref())));
    out.insert("trail".into(), Value::Array(g.joined(&trail)));
    out.insert("textures".into(), json!(g.textures.paths));
    Value::Object(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(x: f64, y: f64) -> Mat {
        [1.0, 0.0, 0.0, x, 0.0, 1.0, 0.0, y, 0.0, 0.0, 1.0, 0.0]
    }

    #[test]
    fn the_best_named_muzzle_nodes_are_the_muzzles() {
        let frames = [("barrel_01".to_owned(), at(9.0, 9.0)), ("muzzle_out2".to_owned(), at(2.0, 1.0)), ("muzzle_out1".to_owned(), at(1.0, 1.0)), ("muzzle_flash".to_owned(), at(5.0, 5.0))];
        assert_eq!(muzzle_points(&frames), [[1.0, 1.0, 0.0], [2.0, 1.0, 0.0]]);
        assert_eq!(muzzle_points(&frames[..1]), [[9.0, 9.0, 0.0]]);
        assert!(muzzle_points(&[]).is_empty());
    }
}

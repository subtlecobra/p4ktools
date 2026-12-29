//! What the game shows when a weapon fires or something explodes, gathered for one class: the particle effects (see
//! `particles`), the bolt of its ammunition, the lights and where on the model the shots leave.
//!
//! * CONFIRMED  a blast is an `ExplosionParams` (of the entity, its destruction or the ammunition) that names an effect or a
//!   `MaterialEffects` entry, whose effects differ by the surface; a vehicle's `Destroy` damage group names a damage effect.
//! * CONFIRMED  a gun's fire actions name their effects (`fireEffects`), third and first person, and its beam effects
//!   (`beamEffects`); the ammunition names a trail (`trailParticles`), an impact (`hitEffect`, a `MaterialEffects` entry that
//!   names an effect per surface), a bolt material (`Laser_projectile` shader parameters) and a lens flare on its light; a missile names its trail in its
//!   entity effects; weapon models carry `muzzle` nodes.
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
const VEHICLE_COMPONENT: &str = "VehicleComponentParams";
const EXPLOSION_STRUCT: &str = "ExplosionParams";
/// The parameters of the explosion of a thing that is destroyed, as against one that goes off.
const DEATH_KEY: &str = "DeathExplosionParams";
/// The damage group of a vehicle that plays as the whole of it is destroyed.
const DESTROY_GROUP: &str = "Destroy";
const RECORD_DEPTH: usize = 14;
const MATERIAL_EFFECTS: &str = "Data/Libs/MaterialEffects/MaterialEffects.xml";
const FX_LIBRARIES: &str = "Data/Libs/MaterialEffects/FXLibs/";
/// The libraries of lens flares; a flare is named `<library>.<item>`.
const FLARE_LIBRARIES: &str = "Data/Libs/Flares/";
/// The kind of flare element that is a soft disc.
const GLOW_FLARE: &str = "Glow";
/// The source of an effect that shows heat, not a shot.
const HEAT_SOURCE: &str = "Heat";
/// The helpers of effects that are no muzzle flash hold one of these.
const NOT_MUZZLE: [&str; 3] = ["shell", "vent", "hole"];
const SHELL_HELPER: &str = "shell";
/// The surface a hit takes where nothing says another; the other surfaces that play the same name it.
const DEFAULT_SURFACE: &str = "default";
/// The surfaces a blast's material effect is read for, the first it names: a built one (ships, stations) and the ground.
const HARD: [&str; 3] = ["metal", "default", "concrete"];
const GROUND: [&str; 6] = ["soil", "rock", "sand", "gravel", "default", "metal"];
/// The node names of a muzzle, the best first.
const MUZZLE_NODES: [&str; 4] = ["muzzle_out", "muzzle_flash", "muzzle", "barrel_0"];
/// The spheres of a bolt without `SINGLE_SECTION`, and the flags of its material that choose its shader.
const BOLT_SPHERES: usize = 5;
const SINGLE_SECTION: &str = "SINGLE_CYLINDER_MID_SECTION";
const SMOOTH_CURVE: &str = "SMOOTH_CURVE";
const CONTROL_POINT_SCALE: &str = "CONTROL_POINT_SCALE";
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

    /// The effect a `MaterialEffects` entry names for a surface.
    fn surface_effect(&self, root: &Element, name: &str, surface: &str) -> Option<Element> {
        let mut customs = vec![];
        root.iter("CustomEffect", &mut customs);
        let custom = customs.into_iter().find(|c| c.get("name") == Some(name))?;
        let (lib, effect) = custom.children.iter().find(|g| g.get("name") == Some(surface)).and_then(|g| g.get("fx")?.split_once(':'))?;
        let library = self.xml(&format!("{FX_LIBRARIES}{lib}.xml"))?;
        let mut effects = vec![];
        library.iter("Effect", &mut effects);
        effects.into_iter().find(|e| e.get("name") == Some(effect)).cloned()
    }

    /// One effect of a blast as the page takes it, with how large the data says it is.
    fn part(&mut self, path: &str, size: &Map<String, Value>) -> Option<Value> {
        let fx = self.effect(Some(path));
        if fx.is_empty() {
            return None;
        }
        let mut out = size.clone();
        out.insert("fx".into(), Value::Array(fx));
        Some(Value::Object(out))
    }

    /// What a blast plays on the first of `surfaces` its material effect names: parts that play together, each a list to
    /// pick one of.
    fn material(&mut self, name: &str, surfaces: &[&str]) -> Vec<Value> {
        let Some(root) = self.xml(MATERIAL_EFFECTS).filter(|_| !name.is_empty()) else { return vec![] };
        let Some(found) = surfaces.iter().find_map(|s| self.surface_effect(&root, name, s)) else { return vec![] };
        self.parts(&found, false)
    }

    /// The particle parts of one effect of a library. With `blanks` an entry of a random choice that names nothing is kept,
    /// as an effect of no emitters: the pick may fall on it (INFERRED from the lists, which hold such entries beside the
    /// named ones).
    fn parts(&mut self, found: &Element, blanks: bool) -> Vec<Value> {
        let mut out = vec![];
        for child in &found.children {
            let among: Vec<&Element> = match child.tag.as_str() {
                "Particle" => vec![child],
                "RandEffect" => child.children.iter().filter(|c| c.tag == "Particle").collect(),
                _ => continue,
            };
            let choice: Vec<Value> = among
                .into_iter()
                .filter_map(|p| {
                    let named = p.find("Name")?;
                    let number = |k: &str| named.get(k).and_then(|v| v.parse::<f64>().ok());
                    let mut size = Map::new();
                    if let Some(s) = number("scale") {
                        size.insert("scale".into(), json!(s));
                    }
                    if let (Some(min), Some(max)) = (number("minscale"), number("maxscale")) {
                        size.insert("far".into(), json!([min, max, number("maxscaledist").unwrap_or(0.0)]));
                    }
                    let path = named.text.trim();
                    if blanks && path.is_empty() {
                        return Some(json!({ "fx": [] }));
                    }
                    self.part(path, &size).filter(|_| path.contains('|'))
                })
                .collect();
            if choice.iter().any(|c| c["fx"].as_array().is_some_and(|a| !a.is_empty())) {
                out.push(Value::Array(choice));
            }
        }
        out
    }

    /// A blast by an `ExplosionParams`: the effect it names itself and those of its material effect, for both kinds of surface.
    fn explosion(&mut self, params: &Value, death: bool) -> Option<Value> {
        let mut direct = vec![];
        if let Some(path) = effect_path(params, "effect").map(str::to_owned) {
            let mut size = Map::new();
            size.insert("scale".into(), json!(params.get("effectScale").and_then(Value::as_f64).unwrap_or(1.0)));
            if params.get("useRandomScale").and_then(Value::as_bool) == Some(true) {
                size.insert("random".into(), json!([num(params.get("effectScaleMin")), num(params.get("effectScaleMax"))]));
            }
            direct.extend(self.part(&path, &size).map(|p| json!([p])));
        }
        let custom = params.get("customMaterialEffect").and_then(Value::as_str).unwrap_or("").to_owned();
        let [hard, ground] = [&HARD[..], &GROUND[..]].map(|surfaces| [direct.clone(), self.material(&custom, surfaces)].concat());
        (!hard.is_empty() || !ground.is_empty()).then(|| json!({ "radius": num(params.get("maxRadius")), "death": death, "hard": hard, "ground": ground }))
    }

    /// The blasts of every `ExplosionParams` of a record.
    fn explosions(&mut self, record: &Value) -> Vec<Value> {
        let mut found = vec![];
        explosion_params(record, false, &mut found);
        let mut out: Vec<Value> = vec![];
        for (params, death) in found {
            if let Some(blast) = self.explosion(params, death).filter(|b| !out.contains(b)) {
                out.push(blast);
            }
        }
        out
    }

    /// What plays as a vehicle is destroyed: the damage effect its `Destroy` group names, and the radius of its explosion.
    fn wreck(&mut self, class: &str) -> Option<Value> {
        let vehicle = self.ctx.ships.component(class, VEHICLE_COMPONENT, 1)?;
        let definition = vehicle.get("vehicleDefinition").and_then(Value::as_str).filter(|p| !p.is_empty())?;
        let root = self.xml(&format!("Data/{definition}"))?;
        let (name, radius) = destroy_group(&root)?;
        let mut effects = vec![];
        root.iter("DamageEffect", &mut effects);
        let damage = effects.into_iter().find(|e| e.get("name") == Some(name.as_str()))?;
        let mut size = Map::new();
        if let Some(s) = damage.get("scaleMax").and_then(|v| v.parse::<f64>().ok()) {
            size.insert("scale".into(), json!(s));
        }
        // some vehicles name the effect without its identifier
        let named = damage.get("effect")?;
        let path = if named.contains('|') { named.to_owned() } else { format!("|{named}") };
        let part = json!([[self.part(&path, &size)?]]);
        Some(json!({ "radius": radius, "death": true, "hard": part, "ground": part }))
    }

    /// The effects of a hit, per surface: the `MaterialEffects` entry of the ammunition's `hitEffect`. Each surface has the
    /// parts that play together, each a list of emitter lists to pick one of; one that plays the same as another is that
    /// one's name instead.
    /// With them, the audio trigger each surface's effect names, under the same surface names.
    fn impacts(&mut self, name: &str) -> (Map<String, Value>, Map<String, Value>) {
        let mut out = Map::new();
        let mut sounds = Map::new();
        let Some(root) = self.xml(MATERIAL_EFFECTS).filter(|_| !name.is_empty()) else { return (out, sounds) };
        let mut sent: BTreeMap<String, String> = BTreeMap::new();
        for (surface, fx) in impact_surfaces(&root, name) {
            if let Some(first) = sent.get(&fx) {
                if let Some(sound) = sounds.get(first).cloned() {
                    sounds.insert(surface.clone(), sound);
                }
                out.insert(surface, json!(first));
                continue;
            }
            let Some(found) = self.surface_effect(&root, name, &surface) else { continue };
            let parts: Vec<Value> = self.parts(&found, true).iter().map(|choice| choice.as_array().into_iter().flatten().map(|c| c["fx"].clone()).collect()).collect();
            out.insert(surface.clone(), Value::Array(parts));
            if let Some(trigger) = audio_trigger(&found) {
                sounds.insert(surface.clone(), json!(trigger));
            }
            sent.insert(fx, surface);
        }
        (out, sounds)
    }

    /// The bolt of a `Laser_projectile` material: the light of its core and halo, and the chain of spheres its shader shapes it by.
    fn bolt(&self, visual: &Value) -> Option<Value> {
        let material = visual.pointer("/Material/path").and_then(Value::as_str).filter(|p| !p.is_empty())?;
        let root = self.xml(&format!("Data/{}", material.replace('\\', "/")))?;
        let mut materials = vec![];
        root.iter("Material", &mut materials);
        materials.push(&root);
        let (params, flags) = materials.into_iter().find_map(|m| {
            let params = m.children.iter().find(|c| c.tag == "PublicParams" && c.get("CoreColor").is_some())?;
            Some((params, m.get("StringGenMask").unwrap_or("")))
        })?;
        let mut out = bolt_shape(params, flags);
        out.insert("radius".into(), json!(num(visual.get("geometryRadius"))));
        out.insert("length".into(), json!(num(visual.get("maxLength"))));
        Some(Value::Object(out))
    }

    /// The glows of the lens flare a projectile's light carries, if it has one that shows.
    fn flare(&self, light: &Value) -> Option<Value> {
        let scale = num(light.get("flareScale"));
        let (library, item) = light.get("flareName")?.as_str()?.split_once('.').filter(|_| scale > 0.0)?;
        flare_glows(&self.xml(&format!("{FLARE_LIBRARIES}{library}.xml"))?, item, scale)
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
            json!({ "color": colour, "radius": num(l.get("radius")), "intensity": num(l.get("diffuseMultiplier")), "flare": self.flare(l) })
        });
        let (impact, impact_sounds) = self.impacts(visual.get("hitEffect").and_then(Value::as_str).unwrap_or(""));
        let trail = ammo.pointer("/trailParticles/path").and_then(Value::as_str).filter(|p| p.contains('|')).map(str::to_owned);
        json!({
            "speed": num(ammo.get("speed")), "lifetime": num(ammo.get("lifetime")), "light": light, "bolt": self.bolt(&visual),
            "trail": self.effect(trail.as_deref()), "blasts": self.explosions(&ammo),
            "impact": impact, "impactSounds": impact_sounds,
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

/// The soft discs of the flare `item` of a library, `scale` times as large: `alpha` is that of the flare's tint (0 to 1), `glows`
/// `[size, brightness]` of each. Its other elements (streaks) are left out.
fn flare_glows(root: &Element, item: &str, scale: f64) -> Option<Value> {
    fn common(e: &Element) -> Option<&Element> {
        e.find("Params")?.find("Common")
    }
    let number = |e: &Element, k: &str| e.get(k).and_then(|v| v.parse::<f64>().ok());
    let mut items = vec![];
    root.iter("FlareItem", &mut items);
    let flare = items.into_iter().find(|i| i.get("Name") == Some(item))?;
    let alpha = common(flare).and_then(|c| number(c, "Tint.alpha")).map_or(1.0, |a| a / f64::from(u8::MAX));
    let mut parts = vec![];
    flare.iter("FlareItem", &mut parts);
    let glows: Vec<[f64; 2]> = parts
        .into_iter()
        .filter(|p| p.get("Type") == Some(GLOW_FLARE) && p.get("Enable") != Some("0"))
        .filter_map(|p| common(p).and_then(|c| Some([number(c, "Size")? * scale, number(c, "Brightness")?])))
        .collect();
    (!glows.is_empty()).then(|| json!({ "alpha": alpha, "glows": glows }))
}

/// The audio trigger one effect of a library plays beside its particles.
fn audio_trigger(effect: &Element) -> Option<&str> {
    effect.find("Audio")?.get("trigger").filter(|t| !t.is_empty())
}

/// The surfaces a `MaterialEffects` entry names effects for, with the effect of each, the default one first.
fn impact_surfaces(root: &Element, name: &str) -> Vec<(String, String)> {
    let mut customs = vec![];
    root.iter("CustomEffect", &mut customs);
    let Some(entry) = customs.into_iter().find(|c| c.get("name") == Some(name)) else { return vec![] };
    let mut out: Vec<(String, String)> = entry.children.iter().filter_map(|g| Some((g.get("name")?.to_owned(), g.get("fx")?.to_owned()))).collect();
    out.sort_by_key(|(surface, _)| surface != DEFAULT_SURFACE);
    out
}

/// The parameters of a bolt material as the page draws them. `points` are `[y, radius]` of the spheres along the bolt, the head first,
/// in the shader's units (of the projectile's radius across and of its length along).
fn bolt_shape(params: &Element, flags: &str) -> Map<String, Value> {
    let number = |k: &str, d: f64| params.get(k).and_then(|v| v.parse::<f64>().ok()).unwrap_or(d);
    let colour = |k: &str| {
        let mut parts = params.get(k).unwrap_or("").split(',').map(|x| x.trim().parse::<f64>().unwrap_or(0.0));
        [0; 3].map(|_| parts.next().unwrap_or(0.0))
    };
    let flag = |name: &str| flags.split('%').any(|f| f == name);
    // from the tail at `OffsetPos`: each length leads to the next sphere toward the head, whose radius is `CapSize1`
    let count = if flag(SINGLE_SECTION) { 2 } else { BOLT_SPHERES };
    let mut y = number("OffsetPos", 0.0);
    let mut points = vec![[y, number(&format!("CapSize{count}"), 0.0)]];
    for i in (1..count).rev() {
        y += number(&format!("Length{i}"), 0.0);
        points.push([y, number(&format!("CapSize{i}"), 0.0)]);
    }
    points.reverse();
    let out = json!({
        "core": colour("CoreColor"), "fog": colour("FogColor"), "coreIntensity": number("CoreIntensity", 1.0), "coreFalloff": number("CoreFalloff", 0.0),
        "fogIntensity": number("FogIntensity", 0.0), "fogPower": number("FogPower", 0.0), "luminance": number("Luminance", 0.5),
        "tailFade": number("TailFadeExponent", 1.0), "tailFadeOffset": number("TailFadeOffset", 1.0), "minPixels": number("AAMinSize", 0.0),
        "points": points, "smooth": flag(SMOOTH_CURVE), "worldCaps": flag(CONTROL_POINT_SCALE),
    });
    out.as_object().cloned().unwrap_or_default()
}

/// Every `ExplosionParams` under `v`, with whether it is that of a destruction.
fn explosion_params<'v>(v: &'v Value, death: bool, out: &mut Vec<(&'v Value, bool)>) {
    match v {
        Value::Object(m) if m.get("__struct__").and_then(Value::as_str) == Some(EXPLOSION_STRUCT) => out.push((v, death)),
        Value::Object(m) => m.iter().for_each(|(k, x)| explosion_params(x, death || k == DEATH_KEY, out)),
        Value::Array(a) => a.iter().for_each(|x| explosion_params(x, death, out)),
        _ => {}
    }
}

/// The name of the effect a vehicle's `Destroy` damage group plays, and the radius of the explosion it makes.
fn destroy_group(root: &Element) -> Option<(String, f64)> {
    let mut groups = vec![];
    root.iter("DamagesGroup", &mut groups);
    for group in groups.into_iter().filter(|g| g.get("name") == Some(DESTROY_GROUP)) {
        let (mut effects, mut blasts) = (vec![], vec![]);
        group.iter("Effect", &mut effects);
        group.iter("Explosion", &mut blasts);
        if let Some(name) = effects.iter().find_map(|e| e.get("effect")) {
            let radius = blasts.iter().find_map(|b| b.get("radius")?.parse().ok()).unwrap_or(0.0);
            return Some((name.to_owned(), radius));
        }
    }
    None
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

/// The meshes of debris the game's effects library has, for a page that throws pieces about an explosion: of sheet metal and of what a bomb
/// breaks into, and of the ground's rock and snow. Which explosion throws which is not said by the data.
const CHUNK_MESHES: [(&str, &[&str]); 4] = [
    ("metal", &["objects/vfx/debris/metal/debris_geo_metal.cgf"]),
    ("bomb", &["objects/vfx/debris/metal/bombs/vfx_debris_s3_collection_1.cgf", "objects/vfx/debris/metal/bombs/vfx_debris_s10_collection_1.cgf"]),
    ("rock", &["objects/vfx/debris/rocks/mpfx_small_rocks_1.cgf"]),
    ("snow", &["objects/vfx/debris/snow/vfx_snow_debris_collection_01.cgf"]),
];

/// The numbers of `CHUNK_MESHES` among `textures`, by what they are of.
fn chunk_meshes(textures: &mut Textures) -> Value {
    Value::Object(CHUNK_MESHES.iter().map(|(of, paths)| ((*of).to_owned(), json!(paths.iter().filter_map(|p| textures.index(p)).collect::<Vec<_>>()))).collect())
}

/// What `class` shows when it fires or explodes. `textures` are the archive paths the emitters' `tex` numbers name.
pub fn look(ctx: &Ctx, class: &str) -> Value {
    let mut g = Gather { ctx, textures: Textures::default(), read: BTreeMap::new() };
    let weapon = ctx.ships.component(class, WEAPON_COMPONENT, RECORD_DEPTH);
    let record = entity(ctx, class);
    // the effects an entity plays by itself: a missile's trail
    let trail: Vec<String> = record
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
    let mut blasts = record.as_ref().map(|r| g.explosions(r)).unwrap_or_default();
    blasts.extend(g.wreck(class));
    let explodes = !blasts.is_empty() || out.get("ammo").and_then(|a| a.get("blasts")).and_then(Value::as_array).is_some_and(|b| !b.is_empty());
    out.insert("blasts".into(), Value::Array(blasts));
    if explodes {
        out.insert("chunks".into(), chunk_meshes(&mut g.textures));
    }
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
    fn an_effect_names_the_sound_it_plays_beside_its_particles() {
        let element = |tag: &str, attrs: &[(&str, &str)], children| Element { tag: tag.into(), attrs: attrs.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect(), children, text: String::new() };
        let hit = element("Effect", &[], vec![element("Audio", &[("trigger", "Play_Made_Up_Impact")], vec![])]);
        assert_eq!(audio_trigger(&hit), Some("Play_Made_Up_Impact"));
        assert_eq!(audio_trigger(&element("Effect", &[], vec![element("Audio", &[("trigger", "")], vec![])])), None);
    }

    #[test]
    fn the_debris_meshes_are_numbered_among_the_textures() {
        let mut textures = Textures::default();
        textures.index("made/up.dds");
        let chunks = chunk_meshes(&mut textures);
        assert_eq!((&chunks["metal"], &chunks["bomb"], &chunks["rock"], &chunks["snow"]), (&json!([1]), &json!([2, 3]), &json!([4]), &json!([5])));
        assert!(textures.paths[1..].iter().all(|p| p.ends_with(".cgf")));
    }

    #[test]
    fn explosion_parameters_are_found_and_told_apart() {
        let record = json!({ "Components": [{ "explosionParams": { "__struct__": "ExplosionParams", "maxRadius": 5 } }, { "DeathExplosionParams": { "__struct__": "ExplosionParams" } }] });
        let mut found = vec![];
        explosion_params(&record, false, &mut found);
        assert_eq!(found.iter().map(|(_, death)| *death).collect::<Vec<_>>(), [false, true]);
    }

    #[test]
    fn the_surfaces_of_an_impact_are_listed_the_default_first() {
        let element = |tag: &str, attrs: &[(&str, &str)], children| Element { tag: tag.into(), attrs: attrs.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect(), children, text: String::new() };
        let ground = vec![element("g", &[("name", "wood"), ("fx", "lib:wood")], vec![]), element("g", &[("name", "default"), ("fx", "lib:metal")], vec![])];
        let root = element("MaterialEffects", &[], vec![element("CustomEffect", &[("name", "ammo_a")], ground)]);
        assert_eq!(impact_surfaces(&root, "ammo_a"), [("default".to_owned(), "lib:metal".to_owned()), ("wood".to_owned(), "lib:wood".to_owned())]);
        assert!(impact_surfaces(&root, "ammo_b").is_empty());
    }

    #[test]
    fn a_bolt_is_its_chain_of_spheres_head_first() {
        let params = |attrs: &[(&str, &str)]| Element { tag: "PublicParams".into(), attrs: attrs.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect(), children: vec![], text: String::new() };
        let one = params(&[("OffsetPos", "-1"), ("Length1", "0.5"), ("CapSize1", "0.2"), ("CapSize2", "0.1")]);
        let shape = bolt_shape(&one, "%SMOOTH_CURVE%SINGLE_CYLINDER_MID_SECTION");
        assert_eq!((&shape["points"], &shape["smooth"], &shape["worldCaps"]), (&json!([[-0.5, 0.2], [-1.0, 0.1]]), &json!(true), &json!(false)));
        let five = params(&[("OffsetPos", "-1"), ("Length4", "0.25"), ("Length1", "0.5"), ("CapSize5", "0.5"), ("CapSize1", "0.1")]);
        let shape = bolt_shape(&five, "%CONTROL_POINT_SCALE");
        assert_eq!(shape["points"], json!([[-0.25, 0.1], [-0.75, 0.0], [-0.75, 0.0], [-0.75, 0.0], [-1.0, 0.5]]));
        assert_eq!(shape["worldCaps"], json!(true));
    }

    #[test]
    fn a_flare_is_the_glows_of_its_item() {
        let element = |tag: &str, attrs: &[(&str, &str)], children| Element { tag: tag.into(), attrs: attrs.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect(), children, text: String::new() };
        let params = |attrs: &[(&str, &str)]| element("Params", &[], vec![element("Common", attrs, vec![])]);
        let part = |kind: &str, on: &str| element("FlareItem", &[("Type", kind), ("Enable", on)], vec![params(&[("Size", "3"), ("Brightness", "0.5")])]);
        let flare = element("FlareItem", &[("Name", "a"), ("Type", "Root")], vec![params(&[("Tint.alpha", "51")]), part("Glow", "1"), part("Streaks", "1"), part("Glow", "0")]);
        let root = element("LensFlareLibrary", &[], vec![flare]);
        assert_eq!(flare_glows(&root, "a", 2.0), Some(json!({ "alpha": 0.2, "glows": [[6.0, 0.5]] })));
        assert_eq!(flare_glows(&root, "b", 1.0), None);
    }

    #[test]
    fn the_best_named_muzzle_nodes_are_the_muzzles() {
        let frames = [("barrel_01".to_owned(), at(9.0, 9.0)), ("muzzle_out2".to_owned(), at(2.0, 1.0)), ("muzzle_out1".to_owned(), at(1.0, 1.0)), ("muzzle_flash".to_owned(), at(5.0, 5.0))];
        assert_eq!(muzzle_points(&frames), [[1.0, 1.0, 0.0], [2.0, 1.0, 0.0]]);
        assert_eq!(muzzle_points(&frames[..1]), [[9.0, 9.0, 0.0]]);
        assert!(muzzle_points(&[]).is_empty());
    }
}

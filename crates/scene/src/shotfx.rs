//! How the game's own effects of a weapon, a missile or a tool look, flattened to the few layers a viewer can draw without the
//! particle system: the muzzle flash of a gun, its tracer, its beam and the explosion of what flies.
//!
//! * CONFIRMED  a gun's fire actions name their effects (`fireEffects`), third and first person; a missile or bomb names its
//!   explosion in `DeathExplosionParams`; the ammunition has a light of its own (`lightPoolParams`), a geometry radius and
//!   the length of its tracer mesh (`visualParams`).
//! * INFERRED   the muzzle effect is the first effect of a fire action that is not driven by heat, not a casing and not a
//!   vent; the colour of an additive sprite is its hue at full brightness (the engine adds an emissive strength that is not
//!   read); the light of the ammunition is the colour of its tracer.

use serde_json::{json, Value};

use crate::fxlib;
use crate::itemstats::ItemStats;
use crate::ships::Ships;

const WEAPON_COMPONENT: &str = "SCItemWeaponComponentParams";
const AMMO_COMPONENT: &str = "SAmmoContainerComponentParams";
const HEALTH_COMPONENT: &str = "SHealthComponentParams";
const EXPLOSION_KEY: &str = "DeathExplosionParams";
const RECORD_DEPTH: usize = 14;
/// The source of an effect that shows heat, not a shot.
const HEAT_SOURCE: &str = "Heat";
/// The helpers of effects that are no muzzle flash hold one of these.
const NOT_MUZZLE: [&str; 3] = ["shell", "vent", "hole"];
/// A sprite smaller than this (metres) that moves is a spark.
const SPARK_SIZE_M: f64 = 0.06;
/// The most layers of one effect.
const MAX_LAYERS: usize = 10;

pub const LIGHT: &str = "light";
pub const GLOW: &str = "glow";
pub const SMOKE: &str = "smoke";
pub const SPARK: &str = "spark";

fn num(v: &Value, key: &str) -> f64 {
    v.get(key).and_then(|x| x.get(0).or(Some(x))).and_then(Value::as_f64).unwrap_or(0.0)
}

/// An emitter's colour as it leaves: its colour times the first key of the curve over its age.
fn colour(e: &Value) -> [f64; 3] {
    let key = e.get("colorAge").and_then(|a| a.get(0));
    [0, 1, 2].map(|i| e.pointer(&format!("/color/{i}")).and_then(Value::as_f64).unwrap_or(1.0) * key.and_then(|k| k.get(i + 1)).and_then(Value::as_f64).unwrap_or(1.0))
}

/// The hue of a colour at full brightness.
fn bright(c: [f64; 3]) -> [f64; 3] {
    let top = c[0].max(c[1]).max(c[2]);
    if top > 0.0 {
        c.map(|v| v / top)
    } else {
        c
    }
}

fn round(x: f64) -> f64 {
    (x * 1000.0).round() / 1000.0
}

/// One emitter of `fxlib` as a layer; none for what shows nothing (a casing, a trail laid by distance, an empty parent).
fn layer(e: &Value) -> Option<Value> {
    let role = e.get("role").and_then(Value::as_str)?;
    if role == "shell" || e.get("perDist").is_some_and(|v| !v.is_null()) {
        return None;
    }
    let life = num(e, "life");
    let (count, speed) = (num(e, "count"), num(e, "speed").abs());
    let (size, alpha) = (num(e, "size"), num(e, "alpha").min(1.0));
    let textured = e.get("tex").and_then(Value::as_str).is_some_and(|t| !t.is_empty());
    let (kind, size, color) = if role == "light" {
        let radius = e.pointer("/light/radius").and_then(Value::as_f64)?;
        (LIGHT, radius, bright(colour(e)))
    } else if !textured {
        return None;
    } else if e.get("blend").and_then(Value::as_str) != Some("add") {
        (SMOKE, size, colour(e))
    } else if size < SPARK_SIZE_M && speed > 0.0 {
        (SPARK, size, bright(colour(e)))
    } else {
        (GLOW, size, bright(colour(e)))
    };
    if life <= 0.0 || count <= 0.0 || size <= 0.0 || alpha <= 0.0 {
        return None;
    }
    let grow = e.pointer("/sizeAge/0/1").and_then(Value::as_f64).unwrap_or(1.0).clamp(0.0, 1.0);
    Some(json!({
        "kind": kind, "color": color.map(round), "size": round(size), "life": round(life), "count": round(count), "speed": round(speed),
        "drag": round(num(e, "drag")), "gravity": round(num(e, "gravity")), "alpha": round(alpha), "grow": round(grow),
    }))
}

/// The layers of an effect path (`guid|lib.name`): lights first, then the largest.
fn layers(ships: &Ships, path: &str) -> Vec<Value> {
    let Some((guid, lib, name)) = fxlib::split_effect_path(path) else { return vec![] };
    let mut out: Vec<Value> = fxlib::effect_emitters(ships.p4k, &lib, &guid, &name).unwrap_or_default().iter().filter_map(layer).collect();
    let rank = |l: &Value| (l["kind"] != LIGHT, -l["size"].as_f64().unwrap_or(0.0));
    out.sort_by(|a, b| {
        let (a, b) = (rank(a), rank(b));
        a.0.cmp(&b.0).then(a.1.total_cmp(&b.1))
    });
    out.truncate(MAX_LAYERS);
    out
}

fn effect_path<'v>(effect: &'v Value, side: &str) -> Option<&'v str> {
    effect.get(side)?.get("path")?.as_str().filter(|p| p.contains('|'))
}

/// The muzzle flash of a weapon component: the first effect of its fire actions that is one.
fn muzzle(ships: &Ships, weapon: &Value) -> Vec<Value> {
    for (outer, action) in ItemStats::modes(weapon) {
        for effect in [outer, action].iter().filter_map(|a| a.get("fireEffects").and_then(Value::as_array)).flatten() {
            let helper = effect.get("helper").and_then(Value::as_str).unwrap_or("").to_lowercase();
            if effect.get("modifierSource").and_then(Value::as_str) == Some(HEAT_SOURCE) || NOT_MUZZLE.iter().any(|n| helper.contains(n)) {
                continue;
            }
            let Some(path) = effect_path(effect, "thirdPerson").or_else(|| effect_path(effect, "firstPerson")) else { continue };
            let found = layers(ships, path);
            if found.iter().any(|l| l["kind"] == LIGHT || l["kind"] == GLOW) {
                return found;
            }
        }
    }
    vec![]
}

/// The record a `["ref", n, guid]` value points at.
fn follow(ships: &Ships, reference: Option<&Value>) -> Option<Value> {
    let index = ships.items.guid_record(reference?.get(2)?.as_str()?)?;
    let core = ships.items.datacore()?;
    core.record_data(&core.record(index).ok()?, RECORD_DEPTH).ok().map(|v| v.to_json())
}

/// The ammunition of a weapon: its own container, else its default magazine's.
fn ammo_of(ships: &Ships, class: &str, weapon: &Value) -> Option<Value> {
    let own = ships.component(class, AMMO_COMPONENT, RECORD_DEPTH);
    let container = own.or_else(|| {
        let magazine = follow(ships, weapon.get("ammoContainerRecord"))?;
        Some(crate::itemstats::comp(&magazine, AMMO_COMPONENT).clone())
    })?;
    follow(ships, container.get("ammoParamsRecord"))
}

/// The tracer of an ammunition: the colour of its light, how thick and how long its mesh is (length 0 when it gives none).
fn tracer(ammo: &Value) -> Option<Value> {
    let rgb = ammo.pointer("/lightPoolParams/diffuseColor")?;
    let color = ["r", "g", "b"].map(|k| rgb.get(k).and_then(Value::as_f64).unwrap_or(0.0));
    if color.iter().all(|c| *c <= 0.0) {
        return None;
    }
    let visual = ammo.pointer("/projectileParams/visualParams");
    let size = |k: &str| visual.and_then(|v| v.get(k)).and_then(Value::as_f64).unwrap_or(0.0);
    Some(json!({ "color": bright(color).map(round), "width": round(size("geometryRadius") * 2.0), "length": round(size("maxLength")) }))
}

/// The colour of the beam a weapon component's fire actions show.
fn beam(ships: &Ships, weapon: &Value) -> Option<Value> {
    let (_, path) = fxlib::beam_effect_paths(weapon).into_iter().next()?;
    let found = layers(ships, &path);
    let of = |kind: &str| found.iter().find(|l| l["kind"] == kind);
    Some(of(GLOW).or_else(|| of(SPARK)).or_else(|| of(LIGHT))?["color"].clone())
}

/// What `class` shows when it fires or explodes: `{ tracer, muzzle, beam, blast }`; empty or null where the data has nothing.
pub fn look(ships: &Ships, class: &str) -> Value {
    let weapon = ships.component(class, WEAPON_COMPONENT, RECORD_DEPTH);
    let health = ships.component(class, HEALTH_COMPONENT, RECORD_DEPTH);
    let explosion = health.as_ref().and_then(|h| fxlib::find_key(h, EXPLOSION_KEY)).and_then(|x| effect_path(x, "effect"));
    json!({
        "tracer": weapon.as_ref().and_then(|w| ammo_of(ships, class, w)).as_ref().and_then(tracer),
        "muzzle": weapon.as_ref().map_or_else(Vec::new, |w| muzzle(ships, w)),
        "beam": weapon.as_ref().and_then(|w| beam(ships, w)),
        "blast": explosion.map_or_else(Vec::new, |p| layers(ships, p)),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sprite(blend: &str, size: f64, speed: f64) -> Value {
        json!({"role": "sprite", "blend": blend, "tex": "t", "life": [0.5, 0.0], "count": [3.0, 0.0], "speed": [speed, 0.0],
               "size": [size, 0.0], "alpha": [2.0, 0.0], "color": [0.2, 0.1, 0.0], "colorAge": [], "sizeAge": [[0.0, 0.25], [1.0, 1.0]]})
    }

    #[test]
    fn an_emitter_is_a_spark_a_glow_or_smoke_by_its_blend_and_size() {
        let kind = |e: &Value| layer(e).map(|l| l["kind"].as_str().unwrap_or("").to_owned());
        assert_eq!(kind(&sprite("add", 0.01, 3.0)).as_deref(), Some(SPARK));
        assert_eq!(kind(&sprite("add", 0.5, 3.0)).as_deref(), Some(GLOW));
        assert_eq!(kind(&sprite("alpha", 0.5, 0.0)).as_deref(), Some(SMOKE));
        assert_eq!(kind(&sprite("add", 0.0, 0.0)), None);
        // an additive sprite is its hue at full brightness, smoke keeps its grey
        let glow = layer(&sprite("add", 0.5, 0.0)).unwrap_or_default();
        assert_eq!((glow["color"].clone(), glow["alpha"].clone(), glow["grow"].clone()), (json!([1.0, 0.5, 0.0]), json!(1.0), json!(0.25)));
        assert_eq!(layer(&sprite("alpha", 0.5, 0.0)).unwrap_or_default()["color"], json!([0.2, 0.1, 0.0]));
    }

    #[test]
    fn a_tracer_is_the_ammunitions_own_light() {
        let ammo = json!({"lightPoolParams": {"diffuseColor": {"r": 0.2, "g": 0.4, "b": 0.8}}, "projectileParams": {"visualParams": {"geometryRadius": 0.4, "maxLength": 15.0}}});
        assert_eq!(tracer(&ammo), Some(json!({"color": [0.25, 0.5, 1.0], "width": 0.8, "length": 15.0})));
        assert_eq!(tracer(&json!({"lightPoolParams": {"diffuseColor": {"r": 0.0, "g": 0.0, "b": 0.0}}})), None);
    }
}

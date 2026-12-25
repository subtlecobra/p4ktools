//! The weather a planet or a moon can have, as the game's data describes it.  Nothing here says what the weather was at any
//! time: the game decides that while it runs.
//!
//! Evidence (EMPIRICAL, live archive 2026-12; how the engine uses any of it is not checked):
//! * The body's `pivot.entxml` names an `AtmosphereBehavior` record (`EntityComponentAtmosphereContainer/@behavior`; a body without
//!   one takes the entity class's default, which has no rain or snow), an `ElectricalBehavior` record on a room extension where the
//!   body has lightning (Pyro I and Nyx I), and the `PlanetWeatherParams` (`Weather/@maximumWindSpeed`, metres a second INFERRED).
//! * An `AtmosphereBehavior` lists `weather.effects`; `WeatherEffects_Atmosphere_PlanetRain` / `_PlanetSnow` name a particle effect
//!   of `Libs/Particles/master/planetary/weather_specific.xml`.
//! * The definition's `groundFogParams.General.Enabled` says whether the body has ground fog, and
//!   `volCloudParams.Climate.Temperature.GroundWindSpeed` is the wind at the ground (metres a second INFERRED; absent on bodies without
//!   volumetric cloud parameters).
//! * No `AtmosphereBehavior` names a dust or sand storm (a `Bespoke.SandStorm` effect is in the planet editor's desert library only).

use p4k::P4k;
use p4k_formats::cryxml::{self, Element};
use p4k_formats::dcb::{Dcb, Value};
use p4k_formats::socpak::SocZip;
use serde_json::{json, Value as Json};
use std::collections::HashMap;

use crate::planet::{read_parameters, BodyFiles};

const DATABASE: &str = "Data/Game2.dcb";
const PARTICLES: &str = "Data/Libs/Particles/master/planetary/weather_specific.xml";
const ATMOSPHERE_STRUCT: &str = "AtmosphereBehavior";
const ELECTRICAL_STRUCT: &str = "ElectricalBehavior";
const RAIN_STRUCT: &str = "WeatherEffects_Atmosphere_PlanetRain";
const SNOW_STRUCT: &str = "WeatherEffects_Atmosphere_PlanetSnow";
/// How far a record is read: the lightning's numbers sit six structs deep.
const DEPTH: usize = 8;

/// What the records of the database say, by record GUID: enough to drop the database after reading it.
#[derive(Debug, Default)]
pub struct Behaviors {
    atmosphere: HashMap<String, Precipitation>,
    electrical: HashMap<String, Json>,
    particles: HashMap<String, Json>,
}

/// The particle effects a behaviour names for rain and for snow.
#[derive(Debug, Default, PartialEq)]
struct Precipitation {
    rain: Option<String>,
    snow: Option<String>,
}

/// The first number of a particle parameter (`8000,EmitterStrength=(...)` is 8000); a parameter that starts with a name has none.
fn lead(e: &Element, key: &str) -> Option<f64> {
    e.get(key)?.split(',').next()?.trim().parse().ok()
}

/// The drawn layers of a particle effect: itself and its children that have a picture, without the splashes on the ground.
fn layers(e: &Element, out: &mut Vec<Json>) {
    let visible = |p: &Element| {
        p.get("Texture").is_some_and(|t| !t.is_empty())
            && p.get("Facing").is_none()
            && lead(p, "Alpha") != Some(0.0)
            && lead(p, "Size").is_some()
    };
    if let Some(p) = e.find("Params").filter(|p| visible(p)) {
        out.push(json!({
            "count": lead(p, "Count"), "fall_mps": lead(p, "Speed").map(f64::abs), "size_m": lead(p, "Size"),
            "stretch_s": lead(p, "VelocityStretch"), "reach_m": lead(p, "CameraMaxDistance"), "near_m": lead(p, "CameraMinDistance"),
            "width_m": p.get("Size").and_then(|v| v.split("SizeY=").nth(1)).and_then(|v| v.split([',', ')']).next()).and_then(|v| v.parse::<f64>().ok()),
        }));
    }
    for child in e.find("Childs").into_iter().flat_map(|c| &c.children) {
        layers(child, out);
    }
}

/// The effects of the particle library by their name, each as its layers.
fn particle_effects(library: &Element) -> HashMap<String, Json> {
    library
        .children
        .iter()
        .filter_map(|e| {
            let mut out = Vec::new();
            layers(e, &mut out);
            (!out.is_empty()).then(|| {
                (
                    e.get("Name").unwrap_or_default().to_owned(),
                    Json::Array(out),
                )
            })
        })
        .collect()
}

/// The effect's name from a resource path: `<guid>|master/planetary/weather_specific.rain.rain_default` is `rain.rain_default`.
fn effect_name(path: &str) -> Option<String> {
    path.split_once("weather_specific.")
        .map(|(_, n)| n.to_owned())
}

fn objects<'a>(v: &'a Value, structure: &str, out: &mut Vec<&'a Value>) {
    match v {
        Value::Obj(o) => {
            if o.struct_name == structure {
                out.push(v);
            }
            for (_, x) in &o.fields {
                objects(x, structure, out);
            }
        }
        Value::List(l) => {
            for x in l {
                objects(x, structure, out);
            }
        }
        _ => {}
    }
}

fn precipitation(record: &Value) -> Precipitation {
    let named = |structure: &str| {
        let mut found = Vec::new();
        objects(record, structure, &mut found);
        found
            .first()
            .and_then(|e| {
                e.as_obj()?
                    .get("spaceLoopEffect")?
                    .as_obj()?
                    .get("effect")?
                    .as_obj()?
                    .get("path")?
                    .as_str()
            })
            .and_then(effect_name)
    };
    Precipitation {
        rain: named(RAIN_STRUCT),
        snow: named(SNOW_STRUCT),
    }
}

/// The strikes of an electrical behaviour over a planet: how often and how far.
fn strikes(record: &Value) -> Option<Json> {
    let mut found = Vec::new();
    objects(record, "LightningTargetMode_InternalPlanet", &mut found);
    let mode = found.first()?.as_obj()?;
    let range = |key: &str| {
        let r = mode.get(key)?.as_obj()?;
        Some([r.get("minimum")?.as_f64()?, r.get("maximum")?.as_f64()?])
    };
    Some(json!({
        "min_interval_s": mode.get("minimumInterval")?.as_f64()?, "interval_s": mode.get("referenceInterval")?.as_f64()?,
        "length_m": range("length")?, "distance_m": range("distanceRange")?,
    }))
}

/// Reads the weather behaviours and the particle effects; the database is dropped on return.
pub fn behaviors(p4k: &P4k) -> Result<Behaviors, String> {
    let bytes = |name: &str| {
        p4k.get(name)
            .ok_or_else(|| format!("{name} is not in the archive"))
            .and_then(|e| p4k.read(e).map_err(|e| e.to_string()))
    };
    let mut out = Behaviors::default();
    let library = cryxml::parse(&bytes(PARTICLES)?).map_err(|e| e.to_string())?;
    out.particles = particle_effects(&library);
    let dcb = Dcb::open(bytes(DATABASE)?).map_err(|e| e.to_string())?;
    for i in 0.. {
        let Ok(record) = dcb.record(i) else { break };
        let atmosphere = record.struct_name == ATMOSPHERE_STRUCT;
        if !atmosphere && record.struct_name != ELECTRICAL_STRUCT {
            continue;
        }
        let Ok(value) = dcb
            .record_root(i)
            .and_then(|(s, n)| dcb.read_instance(s, n, 0, DEPTH))
        else {
            continue;
        };
        if atmosphere {
            out.atmosphere.insert(record.guid, precipitation(&value));
        } else if let Some(s) = strikes(&value) {
            out.electrical.insert(record.guid, s);
        }
    }
    Ok(out)
}

/// What the body's pivot entity names: the atmosphere behaviour, the other behaviours of its rooms and the wind.
#[derive(Debug, Default, PartialEq)]
struct Pivot {
    atmosphere: Option<String>,
    rooms: Vec<String>,
    wind_max_mps: Option<f64>,
}

fn pivot(root: &Element) -> Pivot {
    let all = |tag: &str| {
        let mut out = Vec::new();
        root.iter(tag, &mut out);
        out
    };
    let behavior = |e: &&Element| e.get("behavior").map(str::to_owned);
    Pivot {
        atmosphere: all("EntityComponentAtmosphereContainer")
            .iter()
            .find_map(behavior),
        rooms: all("RoomExtension").iter().filter_map(behavior).collect(),
        wind_max_mps: all("Weather")
            .iter()
            .find_map(|e| e.get("maximumWindSpeed")?.parse().ok()),
    }
}

/// What the body's definition says of its ground: whether fog lies on it and how fast the wind is there.
#[derive(Debug, Default, PartialEq)]
struct Ground {
    fog: bool,
    wind_mps: Option<f64>,
}

fn ground(definition: &Json) -> Ground {
    let data = &definition["data"];
    Ground {
        fog: data["groundFogParams"]["General"]["Enabled"]
            .as_bool()
            .unwrap_or(false),
        wind_mps: data["volCloudParams"]["Climate"]["Temperature"]["GroundWindSpeed"].as_f64(),
    }
}

fn combine(known: &Behaviors, pivot: &Pivot, ground: &Ground) -> Json {
    let effects = pivot
        .atmosphere
        .as_ref()
        .and_then(|g| known.atmosphere.get(g));
    let layers = |name: Option<&String>| name.and_then(|n| known.particles.get(n)).cloned();
    json!({
        "rain": layers(effects.and_then(|e| e.rain.as_ref())),
        "snow": layers(effects.and_then(|e| e.snow.as_ref())),
        "fog": ground.fog,
        "lightning": pivot.rooms.iter().find_map(|g| known.electrical.get(g)).cloned(),
        "wind_max_mps": pivot.wind_max_mps,
        "wind_ground_mps": ground.wind_mps,
    })
}

/// `{ rain, snow, fog, lightning, wind_max_mps, wind_ground_mps }` of a body: `rain` and `snow` are the particle layers or null, `lightning` the
/// strikes' numbers or null.
pub fn body_weather(p4k: &P4k, known: &Behaviors, b: &BodyFiles) -> Result<Json, String> {
    let name = b.container();
    let data = p4k
        .read(
            p4k.get(&name)
                .ok_or_else(|| format!("{name} is not in the archive"))?,
        )
        .map_err(|e| e.to_string())?;
    let z = SocZip::open(&data).map_err(|e| e.to_string())?;
    let member = z
        .namelist()
        .find(|n| n.to_lowercase().ends_with("pivot.entxml"))
        .map(String::from)
        .ok_or("the container has no pivot entity")?;
    let root =
        cryxml::parse(&z.read(&member).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    Ok(combine(
        known,
        &pivot(&root),
        &ground(&read_parameters(p4k, b)?),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn element(tag: &str, attrs: &[(&str, &str)], children: Vec<Element>) -> Element {
        Element {
            tag: tag.into(),
            attrs: attrs
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
            text: String::new(),
            children,
        }
    }

    fn particle(name: &str, params: &[(&str, &str)], children: Vec<Element>) -> Element {
        element(
            "Particles",
            &[("Name", name)],
            vec![
                element("Params", params, vec![]),
                element("Childs", &[], children),
            ],
        )
    }

    #[test]
    fn an_effect_has_the_layers_that_are_seen() {
        let drop = particle(
            "drop",
            &[
                ("Texture", "a.tif"),
                ("Count", "8,Strength=(t=1)"),
                ("Speed", "-50,Random=1"),
                ("Size", "1.5,SizeY=0.04"),
            ],
            vec![],
        );
        let splash = particle(
            "splash",
            &[("Texture", "b.tif"), ("Size", "1"), ("Facing", "CameraY")],
            vec![],
        );
        let hidden = particle(
            "hidden",
            &[("Texture", ""), ("Size", "1"), ("Alpha", "0")],
            vec![],
        );
        let library = element(
            "ParticleLibrary",
            &[],
            vec![particle(
                "rain.a",
                &[("Alpha", "0"), ("Size", "9")],
                vec![drop, splash, hidden],
            )],
        );
        let found = particle_effects(&library);
        let rain = found["rain.a"].as_array().unwrap();
        assert_eq!(rain.len(), 1);
        assert_eq!(
            (
                rain[0]["count"].as_f64(),
                rain[0]["fall_mps"].as_f64(),
                rain[0]["width_m"].as_f64()
            ),
            (Some(8.0), Some(50.0), Some(0.04))
        );
        assert_eq!(
            effect_name("g|master/planetary/weather_specific.rain.a").as_deref(),
            Some("rain.a")
        );
    }

    #[test]
    fn a_body_takes_what_its_pivot_names() {
        let root = element(
            "Entity",
            &[],
            vec![
                element(
                    "EntityComponentAtmosphereContainer",
                    &[("behavior", "wet")],
                    vec![],
                ),
                element("RoomExtension", &[("behavior", "storm")], vec![]),
                element("Weather", &[("maximumWindSpeed", "60")], vec![]),
            ],
        );
        let mut known = Behaviors::default();
        known.atmosphere.insert(
            "wet".into(),
            Precipitation {
                rain: Some("rain.a".into()),
                snow: None,
            },
        );
        known.particles.insert("rain.a".into(), json!([1]));
        known
            .electrical
            .insert("storm".into(), json!({"interval_s": 3.0}));
        let definition = json!({"data": {"groundFogParams": {"General": {"Enabled": true}}, "volCloudParams": {"Climate": {"Temperature": {"GroundWindSpeed": 5.0}}}}});
        let out = combine(&known, &pivot(&root), &ground(&definition));
        assert_eq!(
            out,
            json!({"rain": [1], "snow": null, "fog": true, "lightning": {"interval_s": 3.0}, "wind_max_mps": 60.0, "wind_ground_mps": 5.0})
        );
        assert_eq!(
            combine(
                &Behaviors::default(),
                &Pivot::default(),
                &ground(&Json::Null)
            )["rain"],
            Json::Null
        );
    }
}

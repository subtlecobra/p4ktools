//! The game's particle effects (`Data/Libs/Particles/*.xml`), read emitter by emitter for a viewer that plays them.
//!
//! * CONFIRMED (read in the libraries) an effect is a `<Particles>` element with `<Params>` attributes and nested `<Childs>`;
//!   values are `base[,Random=r][,EmitterStrength=(keys)][,ParticleAge=(keys)][,DistanceLOD=(keys)]`; a curve key is
//!   `t=..,v=..` and a part left out of a key is zero; `Inheritance="Parent"` emitters give only what differs from their parent;
//!   `ExternalRefPath` names another effect.
//! * INFERRED a component left out of a colour or vector is the one inherited (1 for a colour, 0 for an offset); a value with
//!   no base is 1 when it carries a random part or a curve.
//! * CONFIRMED a refraction emitter (`Refraction="true,Strength=(..)"`, or a refraction material) shows nothing of its own but
//!   displaces what is behind it; `TriggerScreenEffectOnSpawn` emitters shake the camera (`CamShake*`) and flash the view
//!   (`Brightness*`, `BrightDistance`).
//! * CONFIRMED (the DDS headers) a heat gradient is BC6H, its light far past white, and a sheet's picture may be linear or sRGB:
//!   see `picture` for how a viewer is given both.
//! * CONFIRMED (the particle pixel shader) a heat gradient is read at the sheet's heat times a scale plus an offset; INFERRED that these are
//!   `HeatMax - HeatMin` and `HeatMin` where the second is below the first (what the game makes of one above it is not known).
//! * NOT READ: specular maps, sound, blur, wind, what a collision plays, decal materials, the emission volume's distribution and velocity
//!   skew, and the exposure boost of glowing particles (a value the engine sets as it runs).

use std::collections::BTreeMap;

use p4k::P4k;
use p4k_formats::bc6h;
use p4k_formats::cryxml::{self, Element};
use p4k_formats::png::png_rgba;
use serde_json::{json, Map, Value};

use crate::builder::{self, Options};
use crate::fxlib::{find_effect, parse_node, split_effect_path, split_top, Node};
use crate::materials::MatRegistry;
use p4k_formats::mtl;
use crate::skybox::{diffuse_texture, sub_material, MatFiles};
use crate::planetsurface::srgb_byte;
use crate::textures::{decode_rgba, DdsTexture};

/// The most emitters one effect is read as (the big beam and explosion effects have a few dozen).
const MAX_EMITTERS: usize = 64;
/// External references are followed this deep.
const MAX_REFS: usize = 3;

/// The textures the effects of one answer use, each given once: a page asks for them by their place in this list.
#[derive(Default)]
pub struct Textures {
    pub paths: Vec<String>,
}

impl Textures {
    pub fn index(&mut self, path: &str) -> Option<usize> {
        let path = path.trim().replace('\\', "/").to_lowercase();
        if path.is_empty() {
            return None;
        }
        Some(self.paths.iter().position(|p| *p == path).unwrap_or_else(|| {
            self.paths.push(path);
            self.paths.len() - 1
        }))
    }
}

fn round(x: f64) -> f64 {
    (x * 100_000.0).round() / 100_000.0
}

fn unwrap_parens(s: &str) -> &str {
    let s = s.trim();
    s.strip_prefix('(').and_then(|x| x.strip_suffix(')')).unwrap_or(s)
}

/// The value of `key` among the top-level `key=value` items of a list.
fn item<'a>(s: &'a str, key: &str) -> Option<&'a str> {
    split_top(unwrap_parens(s), ',').into_iter().find_map(|i| i.trim().strip_prefix(key)?.trim_start().strip_prefix('='))
}

/// The first item of a list that has no name: the base of a value.
fn bare(s: &str) -> Option<&str> {
    split_top(s, ',').first().copied().filter(|i| !i.contains('=') && !i.trim().is_empty())
}

fn number(s: &str) -> Option<f64> {
    s.trim().parse().ok()
}

/// The keys `(t, v...)` of a curve. A part left out of a key is zero; `dim` is 1 or 3.
fn curve(s: &str, dim: usize) -> Vec<Vec<f64>> {
    split_top(unwrap_parens(s), ';')
        .into_iter()
        .map(|key| {
            let t = item(key, "t").and_then(number).unwrap_or(0.0);
            let v = item(key, "v");
            let mut out = vec![round(t)];
            if dim == 1 {
                out.push(round(v.and_then(number).unwrap_or(0.0)));
            } else {
                for axis in ["x", "y", "z"] {
                    out.push(round(v.and_then(|v| item(v, axis)).and_then(number).unwrap_or(0.0)));
                }
            }
            out
        })
        .collect()
}

/// A value: `{v: base, r: random, s: emitter strength curve, a: particle age curve, d: distance curve}`, parts left out
/// when the text has none. `default` is the base when nothing is said at all.
fn value(text: Option<&str>, default: f64) -> Value {
    let Some(text) = text else { return json!({ "v": default }) };
    let curved = ["Random", "EmitterStrength", "ParticleAge", "DistanceLOD"].iter().any(|k| item(text, k).is_some());
    let mut out = Map::new();
    out.insert("v".into(), json!(round(bare(text).and_then(number).unwrap_or(if curved { 1.0 } else { default }))));
    if let Some(r) = item(text, "Random").and_then(number) {
        out.insert("r".into(), json!(round(r)));
    }
    for (key, name) in [("EmitterStrength", "s"), ("ParticleAge", "a"), ("DistanceLOD", "d")] {
        if let Some(c) = item(text, key) {
            out.insert(name.into(), json!(curve(c, 1)));
        }
    }
    Value::Object(out)
}

/// `x=..,y=..,z=..` with a part left out taken from `default`.
fn vector(text: Option<&str>, default: [f64; 3]) -> [f64; 3] {
    let Some(text) = text else { return default };
    // the base comes first, as parts or as a group of them; curves (with their own x, y and z) and tints after it
    let head = split_top(text, ',').into_iter().take_while(|i| i.trim_start().starts_with('(') || ["x=", "y=", "z="].iter().any(|a| i.trim_start().starts_with(a))).collect::<Vec<_>>().join(",");
    let head = unwrap_parens(&head).to_owned();
    ["x", "y", "z"].iter().enumerate().map(|(i, a)| item(&head, a).and_then(number).map_or(default[i], round)).collect::<Vec<_>>().try_into().unwrap_or(default)
}

/// The vector `key` of a setting's list, a component left out taken as `default`.
fn named_vector(text: &str, key: &str, default: f64) -> [f64; 3] {
    vector(item(text, key), [default; 3])
}

/// A spiral the game turns each particle in about its way (`VortexTurbulence`): three circles of `amp` metres, run through at `freq`, the pattern
/// travelling by `anim` of the effect's time and each particle's own start and pace off by at most `randPhase` and `randFreq`. CONFIRMED (the
/// particle vertex shader); INFERRED that a part left out is 1 and what is not said is 0.
fn vortex(text: &str) -> Option<Value> {
    let strength = value(Some(text), 1.0);
    let part = |k: &str| item(text, k).and_then(bare).and_then(number).unwrap_or(0.0);
    (text != "false" && strength["v"] != json!(0.0)).then(|| json!({ "strength": strength, "freq": named_vector(text, "Frequency", 1.0), "amp": named_vector(text, "Amplitude", 1.0),
        "anim": part("PhaseAnimation"), "phase": part("PhaseOffset"), "randPhase": part("RandomPhase"), "randFreq": part("RandomFrequency") }))
}

/// Noise whose swirls push the particles (`CurlNoise`): `amp` m/s² over waves `freq` to the metre that change `time` times a second, each particle
/// reading them off by at most `seed`; of the `Wind` type it is the air moving at `amp` m/s. CONFIRMED (the particle update shader); INFERRED
/// that what is not said of the noise is 1 and of its seeds 0.
fn curl_noise(text: &str) -> Option<Value> {
    let strength = value(Some(text), 1.0);
    let time = item(text, "TemporalFrequency").and_then(bare).and_then(number).unwrap_or(1.0);
    let seed_time = item(text, "TemporalSeedRange").and_then(bare).and_then(number).unwrap_or(0.0);
    (text != "false" && strength["v"] != json!(0.0)).then(|| json!({ "strength": strength, "amp": named_vector(text, "Amplitude", 1.0), "freq": named_vector(text, "SpatialFrequency", 1.0),
        "time": time, "seed": named_vector(text, "SpatialSeedRange", 0.0), "timeSeed": seed_time, "wind": item(text, "Type") == Some("Wind") }))
}

/// How an emitter's particles meet what is in their way, or None for what goes through: the GPU system tests them against the depth picture
/// (`ZBuffer`), the older one against the terrain and objects. CONFIRMED (the particle update shader, for the GPU system): a hit turns the way
/// about the surface and scales the speed by the elasticity; at or below `StopSpeed` the particle slides, stops or, as `Behaviour` says, is
/// gone. INFERRED that `ZBuffer` is what turns the test on.
fn collision(p: &Params) -> Option<Value> {
    let get = |k: &str| p.get(k).map(String::as_str);
    let yes = |k: &str| get(k).is_some_and(|v| v != "false" && !v.is_empty());
    let gpu = get("ParticleSystem").is_some_and(|v| v.starts_with("RParticle"));
    let meets = if gpu { yes("ZBuffer") } else { yes("CollideTerrain") || yes("CollideStaticObjects") };
    let behaviour = get("Behaviour").unwrap_or(if gpu { "" } else { "Slide" });
    meets.then(|| {
        json!({
            "elasticity": value(get("Elasticity"), 0.0),
            "friction": value(get(if gpu { "Friction" } else { "DynamicFriction" }), 0.0),
            "keep": value(get("SlideTransFrac"), 0.0),
            "stop": value(get("StopSpeed"), 0.0),
            "slide": behaviour == "Slide",
            "kill": behaviour == "Kill",
        })
    })
}

/// `Scale=(Min=..,Max=..)` of an `AlphaClip`.
fn range(text: &str, key: &str, default: [f64; 2]) -> [f64; 2] {
    let Some(r) = item(text, key) else { return default };
    // a part left out is the one of the default
    [item(r, "Min").and_then(number).unwrap_or(default[0]), item(r, "Max").and_then(number).unwrap_or(default[1])]
}

/// The attributes of an emitter after inheritance.
type Params = BTreeMap<String, String>;

fn params_of(el: &Element) -> Params {
    el.find("Params").map(|p| p.attrs.iter().cloned().collect()).unwrap_or_default()
}

/// The parameters of an emitter that is drawn with a material: what the emitter leaves out is the material's. A material that refracts makes heat
/// haze of it; its first picture is the emitter's and its second the normals.
fn with_material(p: &mut Params, m: &mtl::SubMaterial) {
    if m.gen_mask.contains("%REFRACTION") {
        p.entry("Refraction".into()).or_insert_with(|| "true".into());
    }
    for (param, slot) in [("Texture", "TexSlot1"), ("NormalTexture", "TexSlot2")] {
        let named = p.get(param).is_some_and(|v| !v.trim().is_empty());
        if let Some((_, file)) = m.textures.iter().find(|(k, _)| k == slot).filter(|_| !named) {
            p.insert(param.into(), file.clone());
        }
    }
}

/// One emitter as the page plays it, or None for what shows nothing of its own (no sprite, light or mesh).
fn drawn(p: &Params, textures: &mut Textures) -> Map<String, Value> {
    let get = |k: &str| p.get(k).map(String::as_str);
    let yes = |k: &str| get(k).is_some_and(|v| v == "true" || v.starts_with("true,"));
    let val = |k: &str, d: f64| value(get(k), d);
    let mut out = Map::new();
    let mut put = |k: &str, v: Value| {
        out.insert(k.to_owned(), v);
    };

    let texture = get("Texture").unwrap_or("").trim();
    let refraction = get("Refraction").is_some() || get("Material").is_some_and(|m| m.to_lowercase().contains("refraction"));
    if !texture.is_empty() && !refraction {
        put("tex", json!(textures.index(texture)));
    }
    if let Some(g) = get("Geometry").filter(|g| !g.is_empty() && !refraction) {
        put("geometry", json!(g.to_lowercase()));
        // a mesh the viewer can ask for by its place among the textures (see `mesh`)
        if g.to_lowercase().ends_with(".cgf") {
            if let Some(n) = textures.index(g) {
                put("mesh", json!(n));
            }
        }
    }
    put("blend", json!(match get("BlendType") {
        Some("Additive") => "add",
        Some("Opaque") => "opaque",
        _ => "alpha",
    }));
    put("continuous", json!(get("Continuous") != Some("false")));
    put("count", val("Count", 1.0));
    put("life", val("ParticleLifeTime", 1.0));
    put("emitterLife", val("EmitterLifeTime", 0.0));
    put("delay", val("SpawnDelay", 0.0));
    put("pulse", val("PulsePeriod", 0.0));
    put("prob", val("SpawnProbability", 1.0));
    put("perDist", val("EmitPerDistance", 0.0));
    if let Some(s) = get("Spawn") {
        put("spawn", json!(match s {
            "AtParentDeath" => "death",
            "AtParentCollide" => "collide",
            _ => "birth",
        }));
    }
    put("size", val("Size", 1.0));
    put("aspect", val("Aspect", 1.0));
    // how long a particle is drawn along its way, in seconds of it: the older system calls it `Stretch`
    put("stretch", value(get("VelocityStretch").or_else(|| get("Stretch")), 0.0));
    put("alpha", val("Alpha", 1.0));
    put("speed", val("Speed", 0.0));
    let drag = get("Drag").or_else(|| get("AirResistance"));
    put("drag", value(drag, 0.0));
    put("gravity", val("GravityScale", 0.0));
    put("inherit", val("InheritVelocity", 0.0));
    if let Some(v) = get("VortexTurbulence").and_then(vortex) {
        put("vortex", v);
    }
    if let Some(c) = get("CurlNoise").and_then(curl_noise) {
        put("curl", c);
    }
    put("accel", json!(vector(get("Acceleration"), [0.0; 3])));
    put("offset", json!(vector(get("PositionOffset"), [0.0; 3])));
    put("emission", json!(vector(get("EmissionSize"), [0.0; 3])));
    // a rounded emission volume, and particles that leave from the middle of it
    put("round", json!(get("EmissionRoundness").and_then(bare).and_then(number).unwrap_or(0.0)));
    put("outward", json!(yes("EmitOffsetDir") || yes("VelDirFromShape")));
    put("angle", val("EmitAngle", 0.0));
    // the way particles leave, turned from the emitter's own (degrees); libraries spell it two ways
    let turn = vector(get("EmissionRotation").or_else(|| get("EmissionAngle")), [0.0; 3]);
    if turn != [0.0; 3] {
        put("turn", json!(turn));
    }
    // the middle of the cone, tilted off the emitter's own way and spun about it: the older system calls the two `FocusAngle` and
    // `FocusAzimuth`, the GPU system `VerticalRotation` and `HorizontalRotation` (CONFIRMED, the particle spawn shader and the engine's source)
    for (key, older, gpu) in [("focus", "FocusAngle", "VerticalRotation"), ("azimuth", "FocusAzimuth", "HorizontalRotation")] {
        if let Some(v) = get(older).or_else(|| get(gpu)) {
            put(key, value(Some(v), 0.0));
        }
    }
    if yes("FocusGravityDir") {
        put("focusUp", json!(true));
    }
    if let Some(v) = get("HorizontalSpread") {
        put("around", value(Some(v), 360.0));
    }
    let [size, speed, jitter] = ["TurbulenceSize", "TurbulenceSpeed", "Turbulence3DSpeed"].map(get);
    if (size.is_some() && speed.is_some()) || jitter.is_some() {
        put("turbulence", json!({ "size": value(size, 0.0), "speed": value(speed, 0.0), "jitter": value(jitter, 0.0) }));
    }
    if let Some(v) = collision(p) {
        put("collide", v);
    }
    if get("PivotX").is_some() || get("PivotY").is_some() {
        put("pivot", json!([val("PivotX", 0.0), val("PivotY", 0.0)]));
    }
    put("angles", json!(vector(get("InitAngles"), [0.0; 3])));
    put("randomAngles", json!(vector(get("RandomAngles"), [0.0; 3])));
    put("spin", json!(vector(get("RotationRate"), [0.0; 3])));
    put("randomSpin", json!(vector(get("RandomRotationRate"), [0.0; 3])));

    let colour = get("Color");
    put("color", json!(vector(colour, [1.0; 3])));
    // tints over the particle's age and over the emitter's strength, which multiply
    for (key, name) in [("ParticleAge", "colorAge"), ("EmitterStrength", "colorStrength")] {
        if let Some(c) = colour.and_then(|c| item(c, key)) {
            put(name, json!(curve(c, 3)));
        }
    }
    put("emissive", val("EmissiveLighting", 0.0));
    put("diffuse", val("DiffuseLighting", 1.0));
    if yes("ReceiveShadows") {
        put("receive", json!(true));
    }

    let facing = match get("Facing") {
        Some("Free") => "free",
        Some("Velocity") => "velocity",
        Some("CameraX") => "x",
        Some("CameraY") => "y",
        Some("CameraZ") => "z",
        Some("Decal") => "decal",
        _ => "camera",
    };
    put("facing", json!(facing));
    put("orient", json!(yes("OrientToVelocity") || yes("OrientToInitialVelocity")));
    if let Some(c) = get("FacingSetup").and_then(|f| item(f, "SideSpriteCutAngle")).and_then(number) {
        put("cut", json!(c));
    }
    put("moves", json!(yes("MoveRelativeEmitter")));
    put("flipU", json!(yes("RandomFlipU")));
    put("flipV", json!(yes("RandomFlipV")));

    // two spellings of a flipbook: `TextureAnimation` and `TextureTiling`
    let anim = get("TextureAnimation").map(parse_node).unwrap_or_default();
    let tiling = get("TextureTiling").map(parse_node).unwrap_or_default();
    let num = |n: &Node, k: &str| n.get(k).and_then(Node::num);
    let flag = |n: &Node, k: &str| n.get(k).and_then(Node::text) == Some("true");
    let grid = [num(&anim, "NumFramesU").or_else(|| num(&tiling, "TilesX")).unwrap_or(1.0).max(1.0), num(&anim, "NumFramesV").or_else(|| num(&tiling, "TilesY")).unwrap_or(1.0).max(1.0)];
    put("grid", json!(grid));
    let frames = num(&tiling, "AnimFramesCount").unwrap_or(if anim.get("NumFramesU").is_some() { grid[0] * grid[1] } else { 1.0 });
    put("frames", json!(frames.min(grid[0] * grid[1]).max(1.0)));
    put("frameBlend", json!(flag(&anim, "FrameBlend") || flag(&tiling, "AnimBlend")));
    put("loop", json!(flag(&anim, "Loop")));
    put("animRate", json!(if anim.get("LifetimeRate").and_then(Node::text) == Some("false") { num(&anim, "AnimRate").unwrap_or(0.0) } else { 0.0 }));
    put("lifeRate", json!(anim.get("LifetimeRate").and_then(Node::text) != Some("false")));
    // where the animation starts: a random frame of this many from the first
    put("firstFrames", json!(num(&anim, "FirstFrameIntervalEnd").unwrap_or(0.0)));
    let variants = num(&tiling, "VariantCount").unwrap_or(0.0);
    put("variants", json!(variants));

    if let Some(c) = get("AlphaClip") {
        put("clip", json!({ "scale": range(c, "Scale", [1.0, 1.0]), "min": range(c, "SourceMin", [0.0, 0.0]), "width": range(c, "SourceWidth", [1.0, 1.0]) }));
    }
    if get("AlphaErosion").is_some() {
        put("erosion", val("AlphaErosion", 0.0));
        if let Some(h) = get("AlphaErosion").and_then(|e| item(e, "EdgeHardness")).and_then(number) {
            put("hardness", json!(h));
        }
    }
    if let Some(h) = get("HeatGradientTexture").filter(|h| !h.is_empty()) {
        // a fire sheet's red shades its smoke and its green is the heat that glows
        put("heat", json!({ "tex": textures.index(h), "max": value(get("HeatMax"), 1.0), "min": value(get("HeatMin"), 0.0), "ao": yes("AOHeatMap") }));
    }
    for (key, name) in [("CameraMinDistance", "camMin"), ("CameraMaxDistance", "camMax"), ("MinPixels", "minPx"), ("MaxPixels", "maxPx"), ("MaxDistanceLOD", "lod")] {
        if let Some(v) = get(key).and_then(bare).and_then(number) {
            put(name, json!(v));
        }
    }
    if let Some(l) = get("LightSource") {
        if let Some(radius) = item(l, "Radius") {
            put("light", json!({ "radius": value(Some(unwrap_parens(radius)), 0.0), "intensity": value(item(l, "Intensity").map(unwrap_parens), 1.0) }));
        }
    }
    // a fog volume of the engine: how thick it is and how flattened (`FogScale` stretches its ball along each axis)
    if get("FogDensity").is_some_and(|d| !d.is_empty()) {
        put("fog", json!({ "density": val("FogDensity", 0.0), "scale": vector(get("FogScale"), [1.0; 3]) }));
    }
    if let Some(s) = get("SplineGuided") {
        let noise = item(s, "SplineNoise");
        let amp = noise.and_then(|n| item(n, "Amplitude")).map(|a| vector(Some(unwrap_parens(a)), [0.0; 3]));
        let wave = noise.and_then(|n| item(n, "SpatialWavelength")).map(|a| vector(Some(unwrap_parens(a)), [0.0; 3]));
        if !s.starts_with("false") {
            put("spline", json!({ "amp": amp, "wave": wave }));
        }
    }
    // a particle's trail: of the GPU system the places it has been (`TrailFade` thins it out along itself, on that power), of the other a tail
    // of `TailLength` seconds of them, in `TailSteps` pieces (INFERRED: eight where it names none)
    let tail = get("TailLength").filter(|t| value(Some(*t), 0.0)["v"].as_f64().unwrap_or(0.0) > 0.0);
    let segments = match tail {
        Some(t) => json!({ "v": item(t, "TailSteps").and_then(number).unwrap_or(8.0) }),
        None => value(get("NumTrailSegments"), 0.0),
    };
    if tail.is_some() || segments["v"].as_f64().unwrap_or(0.0) > 1.0 || yes("Connection") || yes("Ribbon") {
        let time = value(tail.or_else(|| get("TrailTime")), 0.0);
        let fade = get("TrailFade").and_then(bare).and_then(number);
        put("trail", json!({ "segments": segments, "time": time, "fade": fade, "connected": yes("Connection") || yes("Ribbon") }));
    }
    // what its pixel shader takes besides the picture: the normals it is lit by, the motion between its frames, how much light comes
    // through it from behind and how softly it meets what it cuts
    if !refraction {
        if let Some(n) = get("NormalTexture").and_then(|t| textures.index(t)) {
            put("normal", json!(n));
        }
    }
    if let Some(t) = get("FlowTexture").and_then(|t| textures.index(t)) {
        put("flow", json!({ "tex": t, "strength": value(get("FlowMapIntensity"), 0.0) }));
    }
    put("backlight", val("DiffuseBacklighting", 0.0));
    if let Some(s) = get("SoftParticle").filter(|_| yes("SoftParticle")) {
        put("soft", json!(item(s, "Softness").and_then(number).unwrap_or(1.0)));
    }
    // the GPU system shades by rules of its own: it fades over a share of its own size, and lights what it throws back and what comes through
    // (INFERRED: an emitter that does not say throws back half, as most that say do)
    if get("ParticleSystem").is_some_and(|v| v.starts_with("RParticle")) {
        let part = |k: &str, name: &str, d: f64| get(k).and_then(|s| item(s, name)).and_then(number).unwrap_or(d);
        let soft = yes("SoftParticleV2") || yes("SoftParticle");
        // and by its own distance from the eye: it comes in from the nearest it shows at and goes before the farthest, on a curve (INFERRED: the
        // two "fraction" settings are the metres each takes; some are far more than a share)
        let plain = |k: &str, d: f64| get(k).and_then(bare).and_then(number).unwrap_or(d);
        let far = plain("CameraMaxDistance", 0.0);
        let fade = (far > 0.0).then(|| json!({ "near": plain("CameraMinDistance", 0.0), "nearFade": plain("CameraMinDistanceFraction", 0.0),
            "far": far, "farFade": plain("CameraMaxDistanceFraction", 0.0), "curve": plain("CameraFadeController", 1.0) }));
        put("gpu", json!({
            "fade": fade,
            // what the drag is taken against (CONFIRMED, the particle update shader: its rate is the drag over the mass)
            "mass": val("Mass", 1.0),
            "thickness": if soft { part("SoftParticleV2", "FadeThickness", 1.0) } else { 0.0 },
            "offset": part("SoftParticleV2", "DepthOffset", 0.0),
            "reflect": val("Reflectiveness", 0.5),
            "scatter": part("Scattering", "OmniScattering", 0.0),
            "translucency": part("Scattering", "Translucency", 0.0),
        }));
    }
    put("curvature", val(if get("Curvature").is_some() { "Curvature" } else { "CurvatureV2" }, 0.0));
    if refraction {
        // where it displaces (the picture's alpha), which way (a normal map; neither for a refraction material) and how much
        let strength = get("Refraction").and_then(|r| item(r, "Strength")).map(unwrap_parens);
        let mask = (!texture.is_empty()).then(|| textures.index(texture)).flatten();
        let normal = get("NormalTexture").and_then(|t| textures.index(t));
        put("haze", json!({ "tex": mask, "normal": normal, "strength": value(strength, 1.0) }));
    }
    if yes("TriggerScreenEffectOnSpawn") {
        let number = |k: &str| get(k).and_then(bare).and_then(number).unwrap_or(0.0);
        let mut screen = Map::new();
        if number("CamShakeTime") > 0.0 {
            screen.insert("shake".into(), json!({ "distance": number("CamShakeDistance"), "time": number("CamShakeTime"), "freq": number("CamShakeFreq"),
                "rot": vector(get("CamShakeRot"), [0.0; 3]), "shift": vector(get("CamShakeShift"), [0.0; 3]) }));
        }
        if number("BrightnessTime") > 0.0 {
            screen.insert("flash".into(), json!({ "distance": number("BrightDistance"), "time": number("BrightnessTime"), "strength": number("BrightnessStrength") }));
        }
        if !screen.is_empty() {
            put("screen", Value::Object(screen));
        }
    }
    if let Some(f) = get("Flare").filter(|f| !f.is_empty()) {
        put("flare", json!(f));
    }
    out
}

struct Reader<'a, 'b> {
    p4k: &'a P4k,
    textures: &'b mut Textures,
    libraries: BTreeMap<String, Option<Element>>,
    materials: MatFiles,
    out: Vec<Value>,
}

impl Reader<'_, '_> {
    fn library(&mut self, lib: &str) -> Option<&Element> {
        if !self.libraries.contains_key(lib) {
            let rel = format!("Libs/Particles/{lib}.xml");
            let read = self.p4k.get(&format!("Data/{rel}")).or_else(|| self.p4k.find_path(&rel, ".xml")).and_then(|e| cryxml::parse(&self.p4k.read(e).ok()?).ok());
            self.libraries.insert(lib.to_owned(), read);
        }
        self.libraries.get(lib)?.as_ref()
    }

    /// The emitter `el` and everything under it; `parent` is its place in the list.
    fn walk(&mut self, el: &Element, inherited: &Params, parent: Option<usize>, refs: usize) {
        if self.out.len() >= MAX_EMITTERS {
            return;
        }
        let own = params_of(el);
        // a disabled emitter shows nothing. INFERRED: the effect the data names is not itself nothing for that, so under a
        // disabled root its children play.
        let disabled = own.get("Enabled").is_some_and(|e| e == "false");
        if disabled && !(parent.is_none() && refs == 0 && el.find("Childs").is_some()) {
            return;
        }
        let mut params = if own.get("Inheritance").is_some_and(|i| i == "Parent") { inherited.clone() } else { Params::new() };
        // an effect that is another one by name: that one's parameters under its own, and its children
        let external = own.get("ExternalRefPath").filter(|_| refs < MAX_REFS).and_then(|p| split_effect_path(p));
        let mut other = None;
        if let Some((guid, lib, name)) = external {
            if let Some(found) = self.library(&lib).and_then(|root| find_effect(root, &guid, &name)).cloned() {
                params.extend(params_of(&found));
                other = Some(found);
            }
        }
        // what a parent is spawned by is its own, not its children's
        if own.get("Inheritance").is_some_and(|i| i == "Parent") {
            params.remove("Spawn");
        }
        params.extend(own);
        // an emitter with no parameters of its own only groups
        let at = if el.find("Params").is_some() && !disabled {
            let mut given = params.clone();
            if let Some(name) = given.get("Material").filter(|m| !m.is_empty()).cloned() {
                if let Some(m) = sub_material(self.p4k, &(name, 0), &mut self.materials) {
                    with_material(&mut given, m);
                }
            }
            let mut e = drawn(&given, self.textures);
            e.insert("name".into(), json!(el.get("Name").unwrap_or("")));
            if let Some(parent) = parent {
                e.insert("parent".into(), json!(parent));
            }
            self.out.push(Value::Object(e));
            Some(self.out.len() - 1)
        } else {
            parent
        };
        let children = |el: &Element| el.find("Childs").map(|c| c.children.iter().filter(|c| c.tag == "Particles").cloned().collect::<Vec<_>>()).unwrap_or_default();
        for child in children(el) {
            self.walk(&child, &params, at, refs);
        }
        for child in other.as_ref().map(children).unwrap_or_default() {
            self.walk(&child, &params, at, refs + 1);
        }
    }
}

/// The emitters of an effect (`guid|Dir/Lib.name`), parents before children; empty when it cannot be read.
pub fn effect(p4k: &P4k, path: &str, textures: &mut Textures) -> Vec<Value> {
    let Some((guid, lib, name)) = split_effect_path(path) else { return vec![] };
    let mut reader = Reader { p4k, textures, libraries: BTreeMap::new(), materials: MatFiles::new(), out: vec![] };
    let Some(root) = reader.library(&lib).and_then(|l| find_effect(l, &guid, &name)).cloned() else { return vec![] };
    reader.walk(&root, &Params::new(), None, 0);
    reader.out
}

/// The side of the square pictures `picture` gives, so a viewer can hold them as the layers of one texture array. A
/// flipbook sheet keeps its grid: the frames are told by shares of the picture.
pub const PICTURE_SIDE: usize = 512;

/// The widest mip `sheet` gives: a flipbook of eight frames across then has 512 pixels a frame, as the largest of them holds.
const SHEET_MAX: usize = 4096;
/// The block formats `sheet` hands over as the archive holds them: the name `DdsTexture` has for it, the number told to the viewer and the bytes
/// of a block of four pixels square.
const SHEET_FORMATS: [(&str, u32, usize); 2] = [("bc3", 3, 16), ("bc7", 7, 16)];
const BLOCK_SIDE: usize = 4;

/// A heat gradient's light `x` is given as `log2(1 + x) / HEAT_STOPS`: up to 2^14, which the hottest of them stays within.
pub const HEAT_STOPS: f32 = 14.0;

/// How a heat gradient's light is held in a picture's byte.
fn heat_byte(x: f32) -> u8 {
    srgb_byte(f64::from((1.0 + x.max(0.0)).log2() / HEAT_STOPS))
}

/// The top mip of a BC6H texture no larger than `cap`, its light held by `heat_byte`.
fn heat_rgba(tex: &DdsTexture, cap: usize) -> Option<(usize, usize, Vec<u8>)> {
    let level = (0..tex.mips).find(|&i| tex.dims[i].0.max(tex.dims[i].1) <= cap && tex.available(i))?;
    let data = tex.level(level)?;
    let (w, h) = tex.dims[level];
    let mut out = vec![0u8; w * h * 4];
    for (i, block) in data.as_chunks::<16>().0.iter().enumerate() {
        let mut half = [[0u16; 3]; 16];
        bc6h::decode_block_half(block, tex.format.name == "bc6hs", &mut half);
        let (bx, by) = (i % w.div_ceil(4) * 4, i / w.div_ceil(4) * 4);
        for (k, p) in half.iter().enumerate() {
            let (x, y) = (bx + k % 4, by + k / 4);
            if x < w && y < h {
                let c = p.map(|v| heat_byte(bc6h::half_to_f32(v)));
                out[(y * w + x) * 4..(y * w + x) * 4 + 4].copy_from_slice(&[c[0], c[1], c[2], 255]);
            }
        }
    }
    Some((w, h, out))
}

/// Pixels of a picture that is linear, re-held so that an sRGB sampler gives the values the game's sampler gives.
fn as_srgb(mut rgba: Vec<u8>) -> Vec<u8> {
    for p in rgba.as_chunks_mut::<4>().0 {
        for c in &mut p[..3] {
            *c = srgb_byte(f64::from(*c) / 255.0);
        }
    }
    rgba
}

/// A square picture resampled to `side` pixels (bilinear), from `w` by `h` pixels of RGBA.
fn resampled(rgba: &[u8], w: usize, h: usize, side: usize) -> Vec<u8> {
    let at = |x: usize, y: usize, c: usize| f32::from(rgba[(y * w + x) * 4 + c]);
    // where a pixel of the new picture falls among the old ones
    let place = |i: usize, from: usize| {
        let p = ((i as f32 + 0.5) * from as f32 / side as f32 - 0.5).clamp(0.0, (from - 1) as f32);
        (p.floor() as usize, (p.floor() as usize + 1).min(from - 1), p.fract())
    };
    let mut out = vec![0; side * side * 4];
    for y in 0..side {
        let (y0, y1, fy) = place(y, h);
        for x in 0..side {
            let (x0, x1, fx) = place(x, w);
            for c in 0..4 {
                let top = at(x0, y0, c) * (1.0 - fx) + at(x1, y0, c) * fx;
                let low = at(x0, y1, c) * (1.0 - fx) + at(x1, y1, c) * fx;
                out[(y * side + x) * 4 + c] = (top * (1.0 - fy) + low * fy).round() as u8;
            }
        }
    }
    out
}

/// The most triangles of a particle's mesh.
const MAX_MESH_TRIS: usize = 20_000;

/// The mesh of particles that are of geometry: its pieces (a node of the file each, in its own frame), each of one or more groups of triangles
/// by material. Little-endian: the number of groups; per group u32 piece, u32 number of vertices, u32 `number` of its diffuse texture (all ones
/// for none) and the material's diffuse colour as three f32; then the vertices of the triangles of all groups, x, y, z, u, v as f32.
pub fn mesh(p4k: &P4k, path: &str, number: &mut dyn FnMut(&str) -> u32) -> Option<Vec<u8>> {
    let entry = p4k.find_path(path, ".cgf")?;
    let opts = Options { with_render: true, with_collision: false, max_render_tris: Some(MAX_MESH_TRIS), mtl_override: None, with_frames: false };
    let mut registry = MatRegistry::new(p4k);
    let (_info, parts) = builder::build_scene(p4k, entry, &opts, &mut registry).ok()?;
    let mut vertices: BTreeMap<(i64, Option<i64>), Vec<MeshVertex>> = BTreeMap::new();
    for part in parts.iter().filter(|p| p.kind == "render") {
        let corner = |i: u32| {
            let v = part.verts.get(i as usize)?;
            let uv = part.uv.get(i as usize).copied().unwrap_or([0.0, 0.0]);
            Some([v[0] as f32, v[1] as f32, v[2] as f32, uv[0] as f32, uv[1] as f32])
        };
        vertices.entry((part.node, part.mat)).or_default().extend(part.tris.iter().flat_map(|t| t.iter().filter_map(|&i| corner(i))));
    }
    vertices.retain(|_, v| !v.is_empty());
    let (keys, mut files) = (registry.mat_keys(), MatFiles::new());
    let mut nodes: Vec<i64> = vertices.keys().map(|k| k.0).collect();
    nodes.dedup();
    let groups: Vec<MeshGroup> = vertices
        .into_iter()
        .map(|((node, mat), vertices)| {
            let material = mat.and_then(|m| keys.get(&m)).and_then(|k| sub_material(p4k, k, &mut files));
            MeshGroup {
                piece: nodes.partition_point(|&n| n < node),
                texture: material.and_then(diffuse_texture).map_or(u32::MAX, |t| number(&t)),
                colour: material.map_or([1.0; 3], |m| m.diffuse),
                vertices,
            }
        })
        .collect();
    (!groups.is_empty()).then(|| packed_mesh(&groups))
}

/// x, y, z, u, v.
type MeshVertex = [f32; 5];

/// The triangles of a piece of a mesh that one material draws.
struct MeshGroup {
    piece: usize,
    texture: u32,
    colour: [f64; 3],
    vertices: Vec<MeshVertex>,
}

/// The answer of `mesh` for these groups.
fn packed_mesh(groups: &[MeshGroup]) -> Vec<u8> {
    let word = |n: usize| (n as u32).to_le_bytes();
    let mut out = word(groups.len()).to_vec();
    for g in groups {
        out.extend([word(g.piece), word(g.vertices.len()), g.texture.to_le_bytes()].concat());
        out.extend(g.colour.iter().flat_map(|&c| (c as f32).to_le_bytes()));
    }
    out.extend(groups.iter().flat_map(|g| g.vertices.iter().flatten()).flat_map(|x| x.to_le_bytes()));
    out
}

/// A colour picture of an effect larger than `PICTURE_SIDE`, as the game holds it: its block-compressed mips untouched, for a viewer to hand to
/// the graphics card. A flipbook of eight by four frames in `PICTURE_SIDE` pixels keeps 64 by 128 of each; the game samples 512 by 512. None for
/// what `picture` already gives whole, for heat gradients and for other formats. Little-endian: u32 width, height, format (`SHEET_FORMATS`),
/// 1 for sRGB values else 0, number of mips; then each mip's blocks, the largest first.
pub fn sheet(p4k: &P4k, path: &str) -> Option<Vec<u8>> {
    let base = path.strip_suffix(".tif").or_else(|| path.strip_suffix(".dds")).unwrap_or(path);
    let entry = p4k.find_path(&format!("{base}.dds"), ".dds")?;
    let texture = DdsTexture::new(p4k, entry, false).ok()?;
    let &(_, format, block) = SHEET_FORMATS.iter().find(|f| f.0 == texture.format.name)?;
    let (width, height) = (texture.width, texture.height);
    if width.max(height) <= PICTURE_SIDE || texture.faces > 1 || texture.depth > 1 || !width.is_power_of_two() || !height.is_power_of_two() {
        return None;
    }
    let first = (0..texture.mips).find(|&i| texture.dims[i].0.max(texture.dims[i].1) <= SHEET_MAX && texture.available(i))?;
    let levels = (first..texture.mips)
        .map(|i| {
            let (w, h) = texture.dims[i];
            let bytes = w.div_ceil(BLOCK_SIDE) * h.div_ceil(BLOCK_SIDE) * block;
            texture.level(i).filter(|d| d.len() >= bytes).map(|mut d| {
                d.truncate(bytes);
                d
            })
        })
        .collect::<Option<Vec<_>>>()?;
    Some(packed_sheet(texture.dims[first], format, texture.format.srgb, &levels))
}

/// The answer of `sheet` for these mips.
fn packed_sheet((width, height): (usize, usize), format: u32, srgb: bool, levels: &[Vec<u8>]) -> Vec<u8> {
    let head = [width as u32, height as u32, format, u32::from(srgb), levels.len() as u32];
    head.iter().flat_map(|w| w.to_le_bytes()).chain(levels.iter().flatten().copied()).collect()
}

/// A texture of an effect (its archive path as `Textures` holds it) as a PNG of `PICTURE_SIDE` pixels a side.
pub fn picture(p4k: &P4k, path: &str) -> Option<Vec<u8>> {
    let base = path.strip_suffix(".tif").or_else(|| path.strip_suffix(".dds")).unwrap_or(path);
    let entry = p4k.find_path(&format!("{base}.dds"), ".dds")?;
    let texture = DdsTexture::new(p4k, entry, false).ok()?;
    let heat = texture.format.name.starts_with("bc6h");
    let decode = |cap| if heat { heat_rgba(&texture, cap) } else { decode_rgba(&texture, cap) };
    // the mip of that size, or the smallest one there is above it
    let (w, h, mut rgba) = decode(PICTURE_SIDE).or_else(|| decode(usize::MAX))?;
    if !heat && !texture.format.srgb {
        rgba = as_srgb(rgba);
    }
    if w == 0 || h == 0 || rgba.len() < w * h * 4 {
        return None;
    }
    Some(png_rgba(PICTURE_SIDE as u32, PICTURE_SIDE as u32, &resampled(&rgba, w, h, PICTURE_SIDE)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sheet_is_its_head_and_its_mips_in_order() {
        let out = packed_sheet((8, 4), 7, true, &[vec![1, 2], vec![3]]);
        let head: Vec<u32> = out[..20].chunks(4).map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect();
        assert_eq!((head, &out[20..]), (vec![8, 4, 7, 1, 2], &[1, 2, 3][..]));
    }

    #[test]
    fn a_picture_is_resampled_to_the_side_asked_for() {
        let out = resampled(&[0, 0, 0, 0, 200, 0, 0, 255], 2, 1, 4);
        assert_eq!(out.len(), 64);
        assert_eq!(&out[..4], [0, 0, 0, 0]);
        assert_eq!(&out[12..16], [200, 0, 0, 255]);
        assert_eq!(&out[4..8], [50, 0, 0, 64]);
    }

    #[test]
    fn a_mesh_gives_its_groups_and_then_their_triangles() {
        let group = |piece, texture, n| MeshGroup { piece, texture, colour: [0.5, 1.0, 1.0], vertices: vec![[1.0, 2.0, 3.0, 0.25, 0.75]; n] };
        let out = packed_mesh(&[group(0, 4, 3), group(1, u32::MAX, 6)]);
        assert_eq!(out.len(), 4 + 2 * 24 + 9 * 20);
        assert_eq!(out[..16], [2, 0, 0, 0, 0, 0, 0, 0, 3, 0, 0, 0, 4, 0, 0, 0]);
        assert_eq!(out[16..20], 0.5f32.to_le_bytes());
        assert_eq!(out[52..56], 1.0f32.to_le_bytes());
    }

    #[test]
    fn a_fog_volume_is_read_with_its_density_and_shape() {
        let p: Params = [("FogDensity", "4"), ("FogScale", "x=1,y=1,z=0.5")].into_iter().map(|(k, v)| (k.to_owned(), v.to_owned())).collect();
        let e = drawn(&p, &mut Textures::default());
        assert_eq!((&e["fog"]["density"]["v"], &e["fog"]["scale"]), (&json!(4.0), &json!([1.0, 1.0, 0.5])));
        assert!(drawn(&Params::default(), &mut Textures::default()).get("fog").is_none());
    }

    #[test]
    fn what_moves_a_particle_about_is_read() {
        let p: Params = [("ParticleSystem", "RParticleGPU"), ("Mass", "2"), ("Stretch", "0.5"), ("VortexTurbulence", "2,Frequency=(x=1,y=4,z=2),Amplitude=(x=45,y=50),PhaseAnimation=0.8,RandomPhase=0.25"), ("CurlNoise", "true,Type=Wind,Amplitude=(x=150),SpatialFrequency=(y=0,z=0),TemporalFrequency=0")]
            .into_iter()
            .map(|(k, v)| (k.to_owned(), v.to_owned()))
            .collect();
        let e = drawn(&p, &mut Textures::default());
        assert_eq!((&e["gpu"]["mass"]["v"], &e["stretch"]["v"]), (&json!(2.0), &json!(0.5)));
        let v = &e["vortex"];
        assert_eq!((&v["strength"]["v"], &v["freq"], &v["amp"], &v["anim"], &v["randPhase"], &v["randFreq"]), (&json!(2.0), &json!([1.0, 4.0, 2.0]), &json!([45.0, 50.0, 1.0]), &json!(0.8), &json!(0.25), &json!(0.0)));
        let c = &e["curl"];
        assert_eq!((&c["amp"], &c["freq"], &c["time"], &c["wind"]), (&json!([150.0, 1.0, 1.0]), &json!([1.0, 0.0, 0.0]), &json!(0.0), &json!(true)));
        let none = drawn(&[("VortexTurbulence".to_owned(), "false".to_owned())].into_iter().collect(), &mut Textures::default());
        assert!(!none.contains_key("vortex") && !none.contains_key("curl"));
    }

    #[test]
    fn what_shapes_a_burst_and_what_it_bounces_off_is_read() {
        let of = |pairs: &[(&str, &str)]| drawn(&pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(), &mut Textures::default());
        let gpu = of(&[("ParticleSystem", "RParticleGPU"), ("ZBuffer", "true,DepthThreshold=5"), ("Elasticity", "0.5"), ("Behaviour", "Kill"), ("StopSpeed", "2"), ("VerticalRotation", "90"), ("HorizontalRotation", "360,Random=2"), ("PivotY", "0.5"), ("AlphaErosion", "1,EdgeHardness=0.25")]);
        let c = &gpu["collide"];
        assert_eq!((&c["elasticity"]["v"], &c["stop"]["v"], &c["kill"], &c["slide"]), (&json!(0.5), &json!(2.0), &json!(true), &json!(false)));
        assert_eq!((&gpu["focus"]["v"], &gpu["azimuth"]["r"], &gpu["pivot"][1]["v"], &gpu["hardness"]), (&json!(90.0), &json!(2.0), &json!(0.5), &json!(0.25)));
        let older = of(&[("CollideTerrain", "true"), ("DynamicFriction", "6"), ("FocusAngle", "45"), ("Turbulence3DSpeed", "5")]);
        assert_eq!((&older["collide"]["friction"]["v"], &older["collide"]["slide"], &older["focus"]["v"], &older["turbulence"]["jitter"]["v"]), (&json!(6.0), &json!(true), &json!(45.0), &json!(5.0)));
        let free = of(&[("ParticleSystem", "RParticleGPU"), ("Elasticity", "0.5"), ("ZBuffer", "false")]);
        assert!(!free.contains_key("collide") && !free.contains_key("focus") && !free.contains_key("turbulence"));
    }

    #[test]
    fn a_picture_holds_what_the_game_samples() {
        // a linear middle grey is what an sRGB sampler turns back into itself
        assert_eq!(as_srgb(vec![128, 0, 255, 7]), [188, 0, 255, 7]);
        assert_eq!((heat_byte(0.0), heat_byte(16383.0), heat_byte(-1.0)), (0, 255, 0));
    }

    #[test]
    fn a_part_left_out_of_a_curve_key_is_zero() {
        assert_eq!(curve("(;t=0.5,v=1;t=1)", 1), vec![vec![0.0, 0.0], vec![0.5, 1.0], vec![1.0, 0.0]]);
        assert_eq!(curve("(t=0.25,v=(x=1,z=0.5);t=1)", 3), vec![vec![0.25, 1.0, 0.0, 0.5], vec![1.0, 0.0, 0.0, 0.0]]);
    }

    #[test]
    fn a_value_has_its_base_random_part_and_curves() {
        let v = value(Some("0.5,Random=0.2,ParticleAge=(v=1;t=1),DistanceLOD=(v=1;t=1,v=0.3)"), 0.0);
        assert_eq!((v["v"].clone(), v["r"].clone(), v["a"].clone(), v["d"][1][1].clone()), (json!(0.5), json!(0.2), json!([[0.0, 1.0], [1.0, 0.0]]), json!(0.3)));
        // no base: 1 where there is something to scale, else what the caller says
        assert_eq!(value(Some("Random=0.4"), 0.0)["v"], json!(1.0));
        assert_eq!(value(Some(""), 0.0)["v"], json!(0.0));
    }

    #[test]
    fn a_colour_takes_the_parts_it_leaves_out_from_the_default() {
        assert_eq!(vector(Some("(y=0.5,z=0.25),ParticleAge=(t=0.1,v=(x=0.2,y=1,z=1))"), [1.0; 3]), [1.0, 0.5, 0.25]);
        assert_eq!(vector(Some("y=-0.1"), [0.0; 3]), [0.0, -0.1, 0.0]);
        assert_eq!(vector(Some("(x=0.4,y=0.4,z=0.4),ExternalTinting=(0.3,Random=0.2)"), [1.0; 3]), [0.4; 3]);
        assert_eq!(vector(Some("ParticleAge=(t=0.1,v=(x=0.2,y=1,z=1))"), [1.0; 3]), [1.0; 3]);
    }

    #[test]
    fn an_emitter_says_whether_it_takes_shadows() {
        let says = |v: &str| drawn(&[("ReceiveShadows".to_owned(), v.to_owned())].into_iter().collect(), &mut Textures::default()).get("receive").cloned();
        assert_eq!((says("true"), says("false")), (Some(json!(true)), None));
    }

    #[test]
    fn an_emitters_turn_is_given_by_either_name() {
        let turn = |k: &str| drawn(&[(k.to_owned(), "x=-180,y=9.5".to_owned())].into_iter().collect(), &mut Textures::default()).get("turn").cloned();
        assert_eq!((turn("EmissionRotation"), turn("EmissionAngle"), turn("InitAngles")), (Some(json!([-180.0, 9.5, 0.0])), Some(json!([-180.0, 9.5, 0.0])), None));
    }

    #[test]
    fn a_colour_is_tinted_over_age_and_over_the_emitters_strength() {
        let p: Params = [("Color".to_owned(), "EmitterStrength=(t=0.5,v=(x=1,y=0,z=0)),ParticleAge=(t=0,v=(x=0.5,y=0.5,z=0.5))".to_owned())].into_iter().collect();
        let e = drawn(&p, &mut Textures::default());
        assert_eq!((&e["color"], &e["colorStrength"], &e["colorAge"]), (&json!([1.0, 1.0, 1.0]), &json!([[0.5, 1.0, 0.0, 0.0]]), &json!([[0.0, 0.5, 0.5, 0.5]])));
    }

    #[test]
    fn a_material_gives_an_emitter_what_it_leaves_out() {
        let slots = [("TexSlot1", "A/M.tif"), ("TexSlot2", "A/M_ddn.tif")].map(|(k, v)| (k.to_owned(), v.to_owned()));
        let material = mtl::SubMaterial { gen_mask: "%REFRACTION%NORMAL_MAP".into(), textures: slots.to_vec(), ..Default::default() };
        let mut p: Params = [("NormalTexture".to_owned(), "A/Own_ddn.tif".to_owned())].into_iter().collect();
        with_material(&mut p, &material);
        assert_eq!((p["Texture"].as_str(), p["NormalTexture"].as_str(), p["Refraction"].as_str()), ("A/M.tif", "A/Own_ddn.tif", "true"));
    }

    #[test]
    fn a_refraction_emitter_is_heat_haze_and_a_screen_emitter_shakes_and_flashes() {
        let p: Params = [("Texture", "A/Ring.tif"), ("NormalTexture", "A/Swirl_ddn.tif"), ("Refraction", "true,Strength=(0.5,ParticleAge=(v=1;t=1))"), ("TriggerScreenEffectOnSpawn", "true"), ("CamShakeTime", "2"), ("CamShakeDistance", "100"), ("CamShakeRot", "(x=1,y=2,z=3)"), ("BrightnessTime", "0.5"), ("BrightnessStrength", "3")]
            .into_iter()
            .map(|(k, v)| (k.to_owned(), v.to_owned()))
            .collect();
        let mut textures = Textures::default();
        let e = drawn(&p, &mut textures);
        assert!(!e.contains_key("tex"));
        assert_eq!((e["haze"]["tex"].clone(), e["haze"]["normal"].clone(), e["haze"]["strength"]["v"].clone()), (json!(0), json!(1), json!(0.5)));
        assert_eq!((e["screen"]["shake"]["rot"].clone(), e["screen"]["shake"]["time"].clone(), e["screen"]["flash"]["strength"].clone()), (json!([1.0, 2.0, 3.0]), json!(2.0), json!(3.0)));
    }

    #[test]
    fn what_the_pixel_shader_takes_is_given() {
        let p: Params = [("Texture", "A/B.tif"), ("NormalTexture", "A/B_ddn.tif"), ("FlowTexture", "A/B_flow.tif"), ("FlowMapIntensity", "0.0625"), ("DiffuseBacklighting", "0.2"), ("SoftParticle", "true,Softness=1.5"), ("CurvatureV2", "0.8")]
            .into_iter()
            .map(|(k, v)| (k.to_owned(), v.to_owned()))
            .collect();
        let mut textures = Textures::default();
        let e = drawn(&p, &mut textures);
        assert_eq!((e["normal"].clone(), e["flow"]["tex"].clone(), e["flow"]["strength"]["v"].clone()), (json!(1), json!(2), json!(0.0625)));
        assert_eq!((e["backlight"]["v"].clone(), e["soft"].clone(), e["curvature"]["v"].clone()), (json!(0.2), json!(1.5), json!(0.8)));
    }

    #[test]
    fn a_tail_and_a_trail_are_both_trails() {
        let of = |pairs: &[(&str, &str)]| {
            let p: Params = pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
            drawn(&p, &mut Textures::default())["trail"].clone()
        };
        let tail = of(&[("TailLength", "0.5,TailSteps=4")]);
        assert_eq!((tail["segments"]["v"].clone(), tail["time"]["v"].clone(), tail["connected"].clone()), (json!(4.0), json!(0.5), json!(false)));
        let trail = of(&[("NumTrailSegments", "3"), ("TrailTime", "0.1"), ("TrailFade", "0.6")]);
        assert_eq!((trail["time"]["v"].clone(), trail["fade"].clone()), (json!(0.1), json!(0.6)));
    }

    #[test]
    fn a_gpu_emitter_says_how_that_system_shades_it() {
        let p: Params = [("ParticleSystem", "RParticleGPU"), ("Texture", "A/B.tif"), ("SoftParticleV2", "true,FadeThickness=1.5,DepthOffset=0.25"), ("Reflectiveness", "0.5"), ("Scattering", "LightingModel=Dice,OmniScattering=0.4,Translucency=0.1"), ("CameraMinDistance", "6"), ("CameraMinDistanceFraction", "3"), ("CameraMaxDistance", "100")]
            .into_iter()
            .map(|(k, v)| (k.to_owned(), v.to_owned()))
            .collect();
        let e = drawn(&p, &mut Textures::default());
        assert_eq!((e["gpu"]["thickness"].clone(), e["gpu"]["offset"].clone(), e["gpu"]["reflect"]["v"].clone()), (json!(1.5), json!(0.25), json!(0.5)));
        assert_eq!((e["gpu"]["scatter"].clone(), e["gpu"]["translucency"].clone()), (json!(0.4), json!(0.1)));
        assert!(!e.contains_key("soft"));
        assert_eq!(e["gpu"]["fade"], json!({ "near": 6.0, "nearFade": 3.0, "far": 100.0, "farFade": 0.0, "curve": 1.0 }));
    }

    #[test]
    fn an_emitter_is_read_with_its_flipbook_and_light() {
        let p: Params = [("Texture", "A/B.tif"), ("Continuous", "false"), ("BlendType", "Additive"), ("TextureAnimation", "NumFramesU=5,NumFramesV=4,FrameBlend=true"), ("LightSource", "Radius=(6,Random=0.25),Intensity=(0.1,ParticleAge=(v=1;t=1))")]
            .into_iter()
            .map(|(k, v)| (k.to_owned(), v.to_owned()))
            .collect();
        let mut textures = Textures::default();
        let e = drawn(&p, &mut textures);
        assert_eq!((e["tex"].clone(), e["grid"].clone(), e["frames"].clone()), (json!(0), json!([5.0, 4.0]), json!(20.0)));
        assert_eq!((e["blend"].clone(), e["continuous"].clone(), e["frameBlend"].clone()), (json!("add"), json!(false), json!(true)));
        assert_eq!((e["light"]["radius"]["v"].clone(), e["light"]["intensity"]["v"].clone()), (json!(6.0), json!(0.1)));
        assert_eq!(textures.paths, ["a/b.tif"]);
    }
}

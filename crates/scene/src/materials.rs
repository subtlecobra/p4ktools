//! Materials and textures used by a scene.
//!
//! Evidence (checked on real assets, not against the engine loader):
//!   * a .cgf stores its material as a path string without extension in chunk 0x83353333; the file is `<path>.mtl`;
//!   * mesh subsets pick a sub-material with the LOW 16 bits of Subset.mat_id (the high 16 bits are the node index);
//!   * material colours are "r,g,b" floats taken as linear and shown through a 1/2.2 gamma; TexSlot1 is the diffuse map; its File
//!     ends in .tif but the archive stores .dds;
//!   * DDS: the base file holds the header and the smallest mips, the larger mips live in `<name>.dds.N` (see `textures`).
//!
//! The registry produces the `materials` / `textures` arrays of the viewer's scene JSON as `serde_json::Value`s with the same
//! keys, key order and values the viewer was written against; floats are rounded
//! to the nearest decimal, ties to even.  The docs below mark each statement CONFIRMED (checked against the engine), EMPIRICAL (counted
//! over the archive) or INFERRED.
//!
//! Two registry modes: the default embeds the textures as base64 (`with_textures`, the single-asset page: decoded
//! BC1/2/3 as PNG, BC7 raw), `lazy_textures` lists `{path, chan}` descriptions instead (the zone / item pages fetch them through
//! `texserve`).  The Game2.dcb item-record lookup (`items`) is an optional trait object.

use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;

use base64::Engine;
use p4k::P4k;
use p4k_formats::mtl::{self, float_text, Layer, SubMaterial, TexMod};
use p4k_formats::surfacetypes::{self, Surface};
use rayon::prelude::*;
use serde_json::{json, Map, Value};

use crate::mfd;
use crate::planetsurface::PlanetColours;
use crate::textures::{self, texture_base, DdsTexture};

pub const SURFACE_TYPES_FILE: &str = "Data/Libs/MaterialEffects/SurfaceTypes.xml";

/// `{surface name (lower case): {coll, flags}}` of the archive's SurfaceTypes.xml ({} if missing or unreadable).
pub fn surface_table(p4k: &P4k) -> HashMap<String, Surface> {
    p4k.find_path(SURFACE_TYPES_FILE, ".xml")
        .and_then(|e| p4k.read(e).ok())
        .and_then(|d| surfacetypes::parse_surface_types(&d).ok())
        .unwrap_or_default()
}

/// `{surface name (lower case): its effect group}` of the archive's SurfaceTypes.xml ({} if missing or unreadable).
pub fn surface_fx_groups(p4k: &P4k) -> HashMap<String, String> {
    p4k.find_path(SURFACE_TYPES_FILE, ".xml")
        .and_then(|e| p4k.read(e).ok())
        .and_then(|d| p4k_formats::cryxml::parse(&d).ok())
        .map(|root| surfacetypes::fx_groups(&root))
        .unwrap_or_default()
}

/// The effect group that is taken where a material says nothing.
const DEFAULT_SURFACE_GROUP: &str = "default";

pub use crate::items::ItemMaterialSource;

// ---------------------------------------------------------------------------------------------------------------------------
// small numeric helpers

/// Rounds to `nd` decimals: the float nearest the correctly rounded decimal (ties to even on the exact binary value).
pub fn rnd(x: f64, nd: usize) -> f64 {
    if !x.is_finite() {
        return x;
    }
    // Without the text round trip when the answer is certain.  With y = x * 10^nd (|y| < 1e9, so its rounding error is below 1e-7)
    // and k the integer nearest to y: if y is more than 0.01 away from a half, the exact product rounds to k too, so the decimal
    // text is k / 10^nd, and parsing it gives the double nearest to that quotient, which is what the division of the two exactly
    // representable numbers gives.  The sign of a negative value that rounds to zero is kept by both.  Everything else (ties,
    // large values, many digits) takes the text path.  It matters: lights, volumes and matrices go through here by the thousand
    // (EMPIRICAL: 3% of an Idris M compile was `format!` in this function for the lights alone).
    const P10: [f64; 10] = [1.0, 1e1, 1e2, 1e3, 1e4, 1e5, 1e6, 1e7, 1e8, 1e9];
    if nd < P10.len() {
        let y = x * P10[nd];
        if y.abs() < 1e9 {
            let k = y.round();
            if (y - k).abs() < 0.49 {
                return k / P10[nd];
            }
        }
    }
    rnd_text(x, nd)
}

/// `rnd` through the decimal text: `{:.nd}` rounds the exact value (half to even on an exact tie), parsing gives the nearest double.
fn rnd_text(x: f64, nd: usize) -> f64 {
    format!("{:.*}", nd, x).parse().unwrap_or(x)
}

fn cl(x: f64, lo: f64, hi: f64) -> f64 {
    x.max(lo).min(hi)
}

fn gamma1(x: f64) -> f64 {
    cl(x, 0.0, 1.0).powf(1.0 / 2.2)
}

/// `[round(x, 4) for x in _gamma(c)]`
fn g4(c: &[f64]) -> Value {
    Value::Array(c.iter().map(|&x| json!(rnd(gamma1(x), 4))).collect())
}

/// `[x ...]` rounded to 4 digits without the gamma
fn r4s(c: &[f64]) -> Value {
    Value::Array(c.iter().map(|&x| json!(rnd(x, 4))).collect())
}

/// The `chan` the diffuse map of `s` is asked with: the tint table's row for a `%LUT_TINTING` material, else the map as it is.
fn tint_channel(s: &Sub) -> String {
    let row = if gen_has(&s.gen_mask, "LUT_TINTING") {
        param(&s.params, "GradientIndex").and_then(|v| v.parse::<u16>().ok())
    } else {
        None
    };
    row.map_or(String::new(), |r| {
        format!("{}{}", textures::TINT_CHANNEL, r)
    })
}

fn param<'a>(params: &'a [(String, String)], k: &str) -> Option<&'a str> {
    params
        .iter()
        .find(|(pk, _)| pk == k)
        .map(|(_, v)| v.as_str())
}

/// The shader of a water volume's material, its picture of what floats on the water and the flag that turns it on.
const WATER_VOLUME_SHADER: &str = "WaterVolume";
const WATER_SCUM_SLOT: &str = "TexSlot3";
const WATER_SCUM_FLAG: &str = "%DECAL_MAP";
/// The wave map that stands in for the engine's simulated one.
const WATER_WAVES_PICTURE: &str = "EngineAssets/Textures/oceanwaves_ddn.tif";
/// The flag of a water volume's material whose surface foams.
const WATER_FOAM_FLAG: &str = "%FOAM";
/// The pictures the engine hands the foam: the noise that breaks it up, the foam and its bubbles (INFERRED from their names: the shader's
/// `PerlinNoiseTex`, `FoamMap` and `FoamBubblesTex`).
const WATER_FOAM_PICTURES: [(&str, &str); 3] = [
    ("noise", "EngineAssets/Textures/perlinNoise2d.tif"),
    ("map", "EngineAssets/Textures/water_foam.tif"),
    ("bubble_map", "EngineAssets/Textures/foam_bubbles.tif"),
];

/// The numbers of a water volume's foam, with `%FOAM` (CONFIRMED: WaterVolume WaterPS).
fn water_foam_numbers(s: &Sub) -> Option<Value> {
    if s.shader != WATER_VOLUME_SHADER || !s.gen_mask.contains(WATER_FOAM_FLAG) {
        return None;
    }
    let n = |k: &str, d: f64| num_param(&s.params, k, d);
    Some(json!({"amount": n("FoamAmount", 1.0), "contact": n("ContactFoamAmount", 0.0), "ambient": n("foamAmbientAmount", 0.0),
        "tiling": n("FoamTiling", 1.0), "bubbles": n("FoamBubbleTiling", 1.0), "whiteness": n("FoamWhiteness", 0.0)}))
}

/// The numbers `water_look` gives of a water volume's material, and with scum its picture's path and numbers.
#[allow(clippy::type_complexity)]
fn water_numbers(s: &Sub) -> Option<(Value, Option<(&str, Value)>)> {
    if s.shader != WATER_VOLUME_SHADER {
        return None;
    }
    let p = &s.params;
    let look = json!({"tiling": num_param(p, "Tilling", 1.0), "wave": num_param(p, "WaveScale", 0.0)});
    let scum = s.texture(WATER_SCUM_SLOT).filter(|_| s.gen_mask.contains(WATER_SCUM_FLAG)).map(|picture| {
        let n = json!({"tiling": num_param(p, "DecalTilling", 1.0), "strength": num_param(p, "DecalStrength", 1.0),
            "falloff": num_param(p, "DecalFalloff", 1.0)});
        (picture, n)
    });
    Some((look, scum))
}

/// `float(params.get(k, d))` with a default for a missing or malformed value.
pub fn num_param(params: &[(String, String)], k: &str, d: f64) -> f64 {
    param(params, k).and_then(float_text).unwrap_or(d)
}

/// `float(params.get(k) or d)`: an empty or missing value gives `d`; a malformed one is an Err.
fn por(params: &[(String, String)], k: &str, d: f64) -> Result<f64, ()> {
    match param(params, k) {
        None | Some("") => Ok(d),
        Some(v) => float_text(v).ok_or(()),
    }
}

/// `"r,g,b"` as exactly three floats, else None.
pub(crate) fn vec3(params: &[(String, String)], k: &str) -> Option<[f64; 3]> {
    let v: Option<Vec<f64>> = param(params, k)?.split(',').map(float_text).collect();
    let v = v?;
    if v.len() == 3 {
        Some([v[0], v[1], v[2]])
    } else {
        None
    }
}

pub(crate) fn gen_has(gen_mask: &str, tok: &str) -> bool {
    gen_mask.split('%').any(|t| t == tok)
}

/// File-name suffix of a texture path ('ddna' of '.../x_ddna.tif'), lower case; "" for placeholders.
fn suffix(path: &str) -> String {
    if path.is_empty() || path.starts_with('$') {
        return String::new();
    }
    let p = path.replace('\\', "/");
    let name = p.rsplit('/').next().unwrap_or("");
    let stem = name.rsplit_once('.').map_or(name, |x| x.0);
    stem.rsplit('_').next().unwrap_or("").to_lowercase()
}

/// The last '_'-separated part of a texture name, lower-cased and without extension (the slot-name test).
fn name_tail(n: &str) -> String {
    let l = n.to_lowercase();
    let last = l.rsplit('_').next().unwrap_or("");
    last.split('.').next().unwrap_or("").to_string()
}

/// The gloss of a material's own surface (`maps.gloss`), which its normal map's gloss multiplies: CONFIRMED against the Illum and MeshDecal pixel shaders,
/// whose smoothness is the map times `MatSpecColor.w`, the material's Shininess / 255.  Left out when the file says none.
fn insert_gloss(maps: &mut Map<String, Value>, s: &Sub) {
    if s.shininess > 0.0 {
        maps.insert("gloss".into(), json!(rnd(s.shininess / SHININESS_MAX, 4)));
    }
}

/// The specular colour and gloss of a surface, which the material says with or without any map.
fn insert_surface(maps: &mut Map<String, Value>, s: &Sub) {
    maps.insert("specColor".into(), g4(&s.specular));
    insert_gloss(maps, s);
}

/// What a DisplayScreen is beside its picture, added to `mfx` (CONFIRMED, DisplayScreenPS GL1009 / GL4008 (RT0), decompiled 2026-12-27): the picture lies
/// `th` under the surface (parallax, along the ray refracted by the specular colour `f0`; absorbed by the diffuse colour `tint`), over the diffuse colour `bc`
/// (BackColour) lit like any surface; the glare is that surface's reflection (`f0`, gloss `gl`, the glass normal map `n` tiled `gt`; GlareStrength and
/// GlareWidth are not read by the shader). With %EMISSIVE_REFLECTION the picture is seen at `ed` of the depth and its reflection, weak by Fresnel, at the
/// full depth, only there with the pixel grid; `ed` is 0 without. Colours are linear, as the .mtl writes them.
fn display_surface(s: &Sub, mfx: &mut Value) {
    let p = &s.params;
    let back: Vec<f64> = param(p, "BackColour")
        .map(|v| v.split(',').filter_map(float_text).collect())
        .unwrap_or_default();
    mfx["bc"] = if back.len() >= 3 {
        r4s(&back[..3])
    } else {
        r4s(&[0.0; 3])
    };
    mfx["f0"] = r4s(&s.specular);
    mfx["tint"] = r4s(&s.diffuse);
    mfx["gl"] = json!(rnd(s.shininess / SHININESS_MAX, 4));
    mfx["th"] = json!(rnd(num_param(p, "Thickness", 0.0), 5));
    mfx["ed"] = json!(if gen_has(&s.gen_mask, "EMISSIVE_REFLECTION") {
        rnd(num_param(p, "EmissiveDepth", 0.0), 4)
    } else {
        0.0
    });
    let glass = num_param(p, "GlassTiling", 1.0);
    mfx["gt"] = r4s(&[glass, glass * num_param(p, "GlassVStretch", 1.0)]);
}

/// What a GlassPBR sub-material with %REFRACTION needs to show the scene behind it offset and blurred: {dist: RefractionDist,
/// gloss: RefractionGloss, min: RefractionMinPixels, th: Thickness, curv: Curvature, glare: GlareStrength, width: GlareWidth,
/// shine: Shininess as 0..1 (the pane's gloss, times the normal map's smoothness)}, or None.
/// EMPIRICAL: the PublicParams carry the names of the shader's material constants.
fn glass_refraction(s: &Sub) -> Option<Value> {
    if !gen_has(&s.gen_mask, "REFRACTION") {
        return None;
    }
    let p = &s.params;
    Some(
        json!({"dist": num_param(p, "RefractionDist", REFRACTION_DIST), "gloss": num_param(p, "RefractionGloss", 1.0),
                "min": num_param(p, "RefractionMinPixels", 0.0), "th": num_param(p, "Thickness", 0.0), "curv": num_param(p, "Curvature", 0.0),
                "glare": num_param(p, "GlareStrength", 0.0), "width": num_param(p, "GlareWidth", 0.0), "shine": rnd(cl(s.shininess / SHININESS_MAX, 0.0, 1.0), 4)}),
    )
}

/// The wear of a GlassPBR pane, which dulls (frosts, smudges) it: the wear smoothness map and {tile, base, mask, fall}, or None.
///
/// CONFIRMED (GlassPBR_PS): `w = clamp((clamp(base + (1-base)*amount) - COLOR0.a*mask) / fall)`, the gloss is multiplied by
/// `lerp(1, smoothness(uv0 * tile).r, w^2)`; `amount` is the instance's wear.  EMPIRICAL: the map is TexSlot6.  None where a
/// pane with no instance wear and a white vertex shows none (`base <= mask`).
fn glass_wear(s: &Sub) -> Option<(&str, Value)> {
    let map = s.texture("TexSlot6")?;
    let p = &s.params;
    let (base, mask) = (
        num_param(p, "WearBlendBase", 0.0),
        num_param(p, "WearBlendMask", 1.0),
    );
    (base > mask).then(|| {
        (
            map,
            json!({"tile": num_param(p, "WearTiling", 1.0), "base": base, "mask": mask, "fall": num_param(p, "WearBlendFalloff", 1.0)}),
        )
    })
}

/// The %DECAL layer of a GlassPBR pane (labels, patterns painted on it): the decal map and {tile, smooth, f0}, or None.
///
/// CONFIRMED (GlassPBR_PS with %DECAL): the decal at uv0 * DecalTiling covers the pane as far as its alpha: it takes that share of
/// what passes, is lit as a matte colour, and its reflectance and smoothness replace the pane's.  EMPIRICAL: the map is TexSlot13.
fn glass_decal(s: &Sub) -> Option<(&str, Value)> {
    if !gen_has(&s.gen_mask, "DECAL") {
        return None;
    }
    let p = &s.params;
    Some((
        s.texture("TexSlot13")?,
        json!({"tile": num_param(p, "DecalTiling", 1.0), "smooth": num_param(p, "DecalSmoothness", 1.0), "f0": num_param(p, "DecalReflectance", 0.04)}),
    ))
}

/// The %CONDENSATION droplets of a GlassPBR pane: their normal map and {tile, amount}, or None where the material has no amount or no map.
///
/// CONFIRMED (GlassPBR_PS GL41): the map's xy at uv0 * CondensationTiling, times the material's Condensation, is laid onto the pane's
/// normal (reoriented, the channels swapped as for the normal map).  Both numbers are the material's own, nothing per instance.
/// EMPIRICAL: the map is TexSlot15; materials with an amount but no map there show none.
fn glass_condensation(s: &Sub) -> Option<(&str, Value)> {
    if !gen_has(&s.gen_mask, "CONDENSATION") {
        return None;
    }
    let p = &s.params;
    let amount = num_param(p, "Condensation", 0.0);
    let map = s.texture("TexSlot15").filter(|m| is_ddna(m))?;
    (amount > 0.0).then(|| {
        (
            map,
            json!({"tile": num_param(p, "CondensationTiling", 1.0), "amount": amount}),
        )
    })
}

/// A pane's own gloss (`shine`: Shininess as 0..1, which the normal map's smoothness multiplies), left out when the file says none.
fn insert_pane_gloss(out: &mut Value, s: &Sub) {
    if s.shininess > 0.0 {
        out["shine"] = json!(rnd(cl(s.shininess / SHININESS_MAX, 0.0, 1.0), 4));
    }
}

/// (crack mask path, crack ddna path) of a GlassPBR sub-material, found by file name (a slot whose path has `crack` in it and ends in
/// `_mask` / `_ddna`); None without a mask.
fn crack_maps(s: &Sub) -> Option<(String, Option<String>)> {
    let find = |tail: &str| {
        s.textures
            .iter()
            .map(|(_, v)| v.as_str())
            .find(|v| v.to_lowercase().contains("crack") && name_tail(v) == tail)
    };
    let mask = find("mask")?;
    Some((mask.to_string(), find("ddna").map(str::to_string)))
}

/// Whether a texture is a normal map: `ddna` / `ddn` is a part of its name, not always the last (a layer's `*_ddna_wear`).
fn is_ddna(n: &str) -> bool {
    let name = n.rsplit('/').next().unwrap_or(n).to_lowercase();
    let stem = name.split('.').next().unwrap_or("");
    stem.split('_').any(|p| p == "ddna" || p == "ddn")
}

// ---------------------------------------------------------------------------------------------------------------------------
// shader rules

/// The `Shininess` of a mirror in a .mtl file.
const SHININESS_MAX: f64 = 255.0;

/// The `RefractionDist` of a material that names none (the value most refracting panes give).
const REFRACTION_DIST: f64 = 20.0;
pub const GLASS_ALPHA: f64 = 0.3; // guessed alpha of GlassPBR surfaces (see resolve)
pub const ALWAYS_BLENDED: [&str; 2] = ["GlassPBR", "VFX_Transparent"];

/// Shader families the viewer has no program for, mapped onto the closest existing one (`fx` of the material description).  The
/// engine's own programs (scan lines, holo interference, beam noise, cloth sheen) are NOT evaluated; the mapping only gets the coarse
/// look right.  INFERRED from the shader names and their .mtl contents (all ship / vehicle .mtl files):
///   "screen"  Monitor: a self-lit display; TexSlot1 is the picture tinted by Diffuse.  Drawn as the lit diffuse plus the same colour
///             again as self-illumination (like the MFD canvases).
///   "add"     holograms, UI meshes and light beams: no normal / specular slots, a Glow value, Opacity 0.3 .. 1, gradient / noise
///             textures in TexSlot1: drawn additively, self-lit, no depth write, in the translucent pass.
///   "illum"   Cloth / Vegetation: TexSlot1 'diff', TexSlot2 'ddna' (the Illum slots, EMPIRICAL on the files): drawn with the Illum maps.
///             Layer (one layer of the layered shaders put on a mesh by itself, as on debris and cables) likewise, its specular map
///             in slot 6 (EMPIRICAL on the files).
pub const SHADER_FX: [(&str, &str); 11] = [
    ("Monitor", "screen"),
    ("UIMesh", "add"),
    ("Hologram", "add"),
    ("HologramCIG", "add"),
    ("GeometryBeam", "add"),
    ("TemplBeamProc", "add"),
    ("Ping", "add"),
    ("Lightning", "add"),
    ("Cloth", "illum"),
    ("Vegetation", "illum"),
    ("Layer", "illum"),
];
/// Where the specular map is: in an Illum material, and in a Layer one.
const SPEC_SLOT: &str = "TexSlot4";
const LAYER_SPEC_SLOT: &str = "TexSlot6";

fn spec_slot(shader: &str) -> &'static str {
    if shader == "Layer" {
        LAYER_SPEC_SLOT
    } else {
        SPEC_SLOT
    }
}

/// Shader families the zone viewer's WebGPU renderer draws with a module of their own (`zonegpu_sh_*.js`, `ZG.family`): their materials carry
/// the generic `fam` block (`MatRegistry::family`).  The list is the families the area census found without a program
/// (docs/material_coverage.md section 8).  The coarse `SHADER_FX` mapping stays for the WebGL2 renderer.
pub const FAMILY_SHADERS: [&str; 18] = [
    "Monitor",
    "TemplBeamProc",
    "GeometryBeam",
    "Laser_projectile",
    "Lightning",
    "LightBeam",
    "VFX_Transparent",
    "Waterfall",
    "Organic",
    "Layer",
    "Vegetation",
    "Cloth",
    "Hologram",
    "HologramCIG",
    "UIMesh",
    "Ping",
    "HumanSkin_V2",
    "Eye",
];

pub fn shader_fx(shader: &str) -> Option<&'static str> {
    SHADER_FX
        .iter()
        .find(|(k, _)| *k == shader)
        .map(|(_, v)| *v)
}

/// Shaders the zone viewer has a rule for; any other shader is drawn by the plain program as colour * TexSlot1.
pub fn is_supported_shader(shader: &str) -> bool {
    [
        "Illum",
        "MeshDecal",
        "LayerBlend_V2",
        "HardSurface",
        "GlassPBR",
        "NoDraw",
        "DisplayScreen",
        "UIPlane",
    ]
    .contains(&shader)
        || shader_fx(shader).is_some()
}

/// The `MtlFlags` bit of a decal whose diffuse map is a picture of its shading (dark in the cavities), not of its colour: the parallax screws,
/// vents, panel lines and embossed marks, which take the colour of what they lie on. EMPIRICAL: 2,781 of 2,965 sub-materials of weapons,
/// characters and ships with a `pom` map carry it, 555 of 6,264 others (mostly panel lines), and the maps looked at with it are all grey.
/// INFERRED: that it picks the game's decal blend state which leaves the colour and specular targets alone.
const MTL_DECAL_KEEPS_SURFACE: u64 = 0x2000_0000;

/// `cav` for a decal whose picture is its shading (`MTL_DECAL_KEEPS_SURFACE`).
fn insert_cavity(out: &mut Map<String, Value>, s: &Sub) {
    if s.flags & MTL_DECAL_KEEPS_SURFACE != 0 {
        out.insert("cav".into(), json!(true));
    }
}

/// A MeshDecal whose diffuse is the engine placeholder '$RenderToTexture' (EMPIRICAL: the 'RTT_Text_To_Decal' sub-materials of ship
/// hulls, %USE_RTT_UV_FOR_DIFFUSE: the ship's name painted at run time by a RenderToTexture entity).  The viewer has no such texture
/// and drew the decal quad in its flat Diffuse colour; these ranges are left out of the zone meshes instead.
pub fn is_rtt_text(s: &SubMaterial) -> bool {
    s.shader.to_lowercase() == "meshdecal"
        && s.texture("TexSlot1")
            .unwrap_or("")
            .to_lowercase()
            .starts_with("$rendertotexture")
}

/// MatEmissiveColor.a of sub-material `s`: (20 g)^2 with g = GlowAmount * 0.1 when the material has GlowAmount, else the raw `Glow`
/// attribute (CONFIRMED against the engine's material loader: median Glow 0.09 gives 3.24, GlowAmount 1 gives 4, Glow 1 gives 400).
/// The LayerBlend_V2 per-material data writes (20 * GlowAmount)^2; whether GlowAmount there is already the converted g is not
/// traced, the conversion above is used for every shader (only 45 ship LayerBlend sub-materials have a glow at all, all with a plain `Glow` and no GlowAmount, so the
/// ambiguity does not matter for them).
pub fn glow_intensity(s: &SubMaterial) -> f64 {
    let g = match s.glow_amount {
        Some(ga) => ga * 0.1,
        None => s.glow,
    };
    if g > 0.0 {
        (20.0 * g).powi(2)
    } else {
        0.0
    }
}

/// Whether a material of a shader without an `emission` of its own gives out its Emissive colour.  An outdoor material
/// (Organic, Vegetation) does so only with a glow: its shader multiplies the colour by MatEmissiveColor.a
/// (`glow_intensity`), 0 without one, and rubbish heaps and rocks that name a white Emissive are not lamps.
fn unlit_emits(s: &SubMaterial) -> bool {
    match s.shader.as_str() {
        "LayerBlend_V2" | "HardSurface" | "Illum" => false,
        "Organic" | "Vegetation" => glow_intensity(s) > 0.0,
        _ => true,
    }
}

/// The uniform colour such a sub-material (`unlit_emits`) gives out. A GlassPBR pane's shader has MatEmissiveColor only with %EMISSIVE_MAP
/// (CONFIRMED, the permutations' resources), so a lens or visor without the map is dark whatever its Emissive says. The map is not drawn on a
/// pane: a glow of full strength (a lit sign) stays on the whole pane, a weaker one, which marks only parts of a lens, is left out (our choice).
fn unlit_colour(s: &SubMaterial) -> Option<[f64; 3]> {
    let pane_dark = s.shader == "GlassPBR"
        && !(gen_has(&s.gen_mask, "EMISSIVE_MAP") && glow_intensity(s) >= 1.0);
    (unlit_emits(s) && !pane_dark).then_some(s.emissive)
}

/// How a sub-material emits light (`emission`): kind 'd' = the lit / blended diffuse is the emission colour, 'm' = HardSurface
/// %MACRO_EMISSIVE_MAP (the colour is EmissiveMap x the .mtl Emissive rgb), `a` = MatEmissiveColor.a = glow_intensity, `cut` =
/// AlphaGlowCutoff (the 'd' mask of HardSurface / Illum), `far` = [FarGlowStartDistance, FarGlowEndDistance, FarGlowMultiplier].
#[derive(Debug, Clone)]
pub struct Emission {
    pub kind: char,
    pub a: f64,
    pub cut: f64,
    pub far: Option<[f64; 3]>,
    pub col: [f64; 3],
}

impl Emission {
    /// The viewer's `emit` object; `col` (kind 'm') as given (the registry passes the gamma-rounded colour).
    fn to_value(&self, col: Option<Value>) -> Value {
        let mut m = Map::new();
        m.insert("k".into(), json!(self.kind.to_string()));
        m.insert("a".into(), json!(self.a));
        if self.kind == 'm' {
            m.insert("col".into(), col.unwrap_or_else(|| json!(self.col)));
        }
        m.insert("cut".into(), json!(self.cut));
        if let Some(f) = self.far {
            m.insert("far".into(), json!(f));
        }
        Value::Object(m)
    }
}

/// How sub-material `s` emits light, or None when it does not (replaces the old `emission_driven` placeholder test).
///
/// CONFIRMED against the LayerBlend, HardSurface and Illum pixel shaders in Engine/ShaderCache_Vulkan.pak and the engine's
/// per-material data:
///   * LayerBlend_V2: emission = E * ((20 * GlowAmount)^2 + [material flag 0x8000] instanceGlow * GlowFactor) * (1 - dirt); E =
///     EmissiveMap.rgb when the EmissiveMode param is non-zero, else the blended layer diffuse after the wear mix.  The .mtl Emissive
///     rgb is NEVER read: that is why the Emissive="1,1,1" placeholder on every power plant / cooler / shield / quantum-drive
///     sub-material (EMPIRICAL census, 2,736 ship sub-materials, all Glow 0) painted components white in the viewer and must not
///     emit.  Glow 0 means no static emission (only the per-instance glow colour: thrusters, lights).  EmissiveMode is 0 on all
///     6,378 ship LayerBlend sub-materials (EMPIRICAL census), so the EmissiveMap branch is not drawn; only the 'd' form exists.
///   * HardSurface: default path = litDiffuse * clamp((diffuse.a - AlphaGlowCutoff) / (1 - AlphaGlowCutoff)) * [VERTCOLORS g] *
///     (instanceGlow * GlowFactor + MatEmissiveColor.a); with MACRO_EMISSIVE_MAP the colour is EmissiveArrayMap * EmissiveMap *
///     MatEmissiveColor.rgb.  Illum (I_8) has the default formula, so the Emissive rgb matters only for HardSurface
///     MACRO_EMISSIVE_MAP.
///   * FarGlow: far = clamp((viewDist - FarGlowStart) / (FarGlowEnd - FarGlowStart)); intensity = mix(a, 400 * (sqrt(a) * 0.05 *
///     FarGlowMultiplier)^2, far) = a * FarGlowMultiplier^2 at far (evaluated in the zone viewer).
///
/// The per-instance glow colour does not exist in the viewer.  VIEWER CHOICE: a macro-emissive HardSurface is drawn with instance
/// glow 1 (lit), so its intensity is a + 1; every other form assumes instance glow 0.  Other shaders are not touched here (None).
pub fn emission(s: &SubMaterial) -> Option<Emission> {
    let sh = s.shader.as_str();
    if !["LayerBlend_V2", "HardSurface", "Illum"].contains(&sh) {
        return None;
    }
    let a = glow_intensity(s);
    let macro_map = sh == "HardSurface"
        && gen_has(&s.gen_mask, "MACRO_EMISSIVE_MAP")
        && s.texture("TexSlot14").is_some();
    let kind = if macro_map {
        'm'
    } else if a > 0.0 {
        'd'
    } else {
        return None;
    };
    let cut = if sh != "LayerBlend_V2" {
        cl(num_param(&s.params, "AlphaGlowCutoff", 0.0), 0.0, 0.999)
    } else {
        0.0
    };
    let far = param(&s.params, "FarGlowMultiplier").map(|_| {
        [
            num_param(&s.params, "FarGlowStartDistance", 0.0),
            num_param(&s.params, "FarGlowEndDistance", 0.0),
            num_param(&s.params, "FarGlowMultiplier", 1.0),
        ]
    });
    Some(Emission {
        kind,
        a,
        cut,
        far,
        col: s.emissive,
    })
}

pub fn reinhard(e: f64) -> f64 {
    if e > 0.0 {
        e / (1.0 + e)
    } else {
        0.0
    }
}

/// Constant linear-ish emission colour for the viewers without the per-pixel emission (single-asset, weapon and gear pages): the
/// material colour times the tone-mapped intensity ('d'), the Emissive colour ('m'); zero without emission.  The zone viewer ignores it.
pub fn emission_fallback_rgb(s: &SubMaterial, em: Option<&Emission>) -> [f64; 3] {
    let Some(em) = em else { return [0.0; 3] };
    if em.kind == 'm' {
        return em.col;
    }
    let k = reinhard(em.a);
    [s.diffuse[0] * k, s.diffuse[1] * k, s.diffuse[2] * k]
}

pub const HAIR_ALPHA_TEST: f64 = 0.25; // HairPS: discard when OpacityMap.r < 0.25 (CONFIRMED)
/// Smoothness and AmbientOcclusion of a hair material that names none (INFERRED).
const HAIR_SMOOTHNESS: f64 = 0.5;
const HAIR_OCCLUSION: f64 = 1.0;
const HAIR_SIGMA_BROWN: [f64; 3] = [0.5028, 0.8364, 1.644]; // eumelanin absorption, per colour channel (HairPS constants, CONFIRMED)
const HAIR_SIGMA_RED: [f64; 3] = [0.339056, 0.946381, 3.482497]; // the red (pheomelanin) mix

/// Hair-colour inputs of a HairPBR hair-card sub-material (`hairpbr_params`).
#[derive(Debug, Clone)]
pub struct Hair {
    pub mel: [f64; 3],
    pub tint: [f64; 3],
    pub mul: [f64; 3],
    pub dye: [f64; 4],
    pub dcol: [f64; 3],
    pub cards: bool,
    /// Smoothness, SpecularRootOcclusion, SpecularVariation, AmbientOcclusion: the lobes' width and strength and the baked occlusion.
    pub lit: [f64; 4],
    /// OpacityMipScale: how much the opacity is raised on the far mips.
    pub mip: f64,
}

/// Hair-colour inputs of a HairPBR hair-card sub-material, or None when it is not one (then the plain path applies).
///
/// Why: HairPBR %HAIR_CARDS materials bind TexSlot1 to an OPACITY map ('hair_texture_01_opac') and TexSlot4 to a card-id map, and
/// their Diffuse is a neutral grey (0.50), so the generic 'colour x TexSlot1' drew every helmet / head hair grey and every card as a
/// solid quad.  EMPIRICAL: 3,598 HairPBR sub-materials, TexSlot1 file suffix 'opac' in 1,735, 'scalp' 1,329, 'shaved' 72, 'shadow'
/// 26, 'diff' only in 219 (those keep the plain path).  The colour is computed from the parameters by `hairpbr_albedo` (HairPS,
/// CONFIRMED).  Defaults for a missing parameter
/// (BaseMelanin 0.5, Redness 0, variation 0, tint white, no dye) are INFERRED; a material with neither BaseTintColor nor
/// BaseMelanin is left to the plain path.
pub fn hairpbr_params(s: &SubMaterial) -> Option<Hair> {
    if s.shader != "HairPBR" {
        return None;
    }
    if suffix(s.texture("TexSlot1").unwrap_or("")) == "diff" {
        return None;
    }
    let pr = &s.params;
    if param(pr, "BaseTintColor").is_none() && param(pr, "BaseMelanin").is_none() {
        return None;
    }
    let v3 = |k: &str, d: [f64; 3]| vec3(pr, k).unwrap_or(d);
    Some(Hair {
        mel: [
            num_param(pr, "BaseMelanin", 0.5),
            num_param(pr, "BaseMelaninVariation", 0.0),
            num_param(pr, "BaseMelaninRedness", 0.0),
        ],
        tint: v3("BaseTintColor", [1.0; 3]),
        mul: s.diffuse,
        dye: [
            num_param(pr, "DyeAmount", 0.0),
            num_param(pr, "DyePigmentVariation", 0.0),
            num_param(pr, "DyeShift", 0.0),
            num_param(pr, "DyeFadeout", 0.0),
        ],
        dcol: v3("DyeColor", [1.0; 3]),
        cards: gen_has(&s.gen_mask, "CARD_ID_MAP"),
        lit: [
            num_param(pr, "Smoothness", HAIR_SMOOTHNESS),
            num_param(pr, "SpecularRootOcclusion", 0.0),
            num_param(pr, "SpecularVariation", 0.0),
            num_param(pr, "AmbientOcclusion", HAIR_OCCLUSION),
        ],
        mip: num_param(pr, "OpacityMipScale", 0.0),
    })
}

/// Linear albedo of HairPBR parameters `h` for a card id (HairIDMap .r; 0.5 without %CARD_ID_MAP) and the strand coordinate
/// (COLOR0.x, 0 root .. 1 tip).  CONFIRMED formulas (HairPS): m = clamp(BaseMelanin + (id-0.5) *
/// BaseMelaninVariation * 0.5); k = -ln(max(1-m^2, 1e-4)); sigma = brown*k*(1-Redness) + red*k*Redness; rgb = exp(-5.8884
/// sqrt(sigma)) * BaseTintColor.  Dye (only when DyeAmount > 0): dye = clamp(sqrt(DyeColor) + (0.5-id)*0.75*DyePigmentVariation,
/// 1e-4, 0.99)^2, amount = DyeAmount * mask (the DyeColorMap, TEXCOORD1, is not read here: mask 1, INFERRED default of an unbound
/// map), w = mix(sqrt(clamp((amount - id)*2)), 1, amount^2), dyed = mix(melanin, dye, w), t = smoothstep(0, max(DyeFadeout, 1e-3),
/// clamp(max(strand, 1e-3) - DyeShift)), rgb = mix(melanin, dyed, t).  Albedo = clamp(rgb * MatDifColor, 1e-4, 0.99).
/// The item viewer evaluates the same formulas in GLSL.
pub fn hairpbr_albedo(h: &Hair, card_id: f64, strand: f64) -> [f64; 3] {
    let [mb, var, red] = h.mel;
    let m = cl(mb + (card_id - 0.5) * var * 0.5, 0.0, 1.0);
    let k = -(1.0 - m * m).max(1e-4).ln();
    let mut mel = [0.0; 3];
    for i in 0..3 {
        mel[i] = (-5.8884
            * (HAIR_SIGMA_BROWN[i] * k * (1.0 - red) + HAIR_SIGMA_RED[i] * k * red).sqrt())
        .exp()
            * h.tint[i];
    }
    let mut rgb = mel;
    let [amount0, pigvar, shift, fade] = h.dye;
    if amount0 > 0.0 {
        let mut dye = [0.0; 3];
        for i in 0..3 {
            dye[i] = cl(
                h.dcol[i].sqrt() + (0.5 - card_id) * 0.75 * pigvar,
                1e-4,
                0.99,
            )
            .powi(2);
        }
        let w = cl((amount0 - card_id) * 2.0, 0.0, 1.0).sqrt() * (1.0 - amount0.powi(2))
            + amount0.powi(2);
        let x = cl(
            cl(strand.max(1e-3) - shift, 0.0, 1.0) / fade.max(1e-3),
            0.0,
            1.0,
        );
        let tt = x * x * (3.0 - 2.0 * x);
        for i in 0..3 {
            rgb[i] = mel[i] + (dye[i] - mel[i]) * w * tt;
        }
    }
    [
        cl(rgb[0] * h.mul[0], 1e-4, 0.99),
        cl(rgb[1] * h.mul[1], 1e-4, 0.99),
        cl(rgb[2] * h.mul[2], 1e-4, 0.99),
    ]
}

/// Gives every hair material of a materials answer the colour `rgb` (linear): no melanin of its own, so that the tint is the
/// colour, the strand variation kept, the dye off and the multiplier white.
pub fn recolor_hair(materials: &mut Value, rgb: [f64; 3]) {
    let Some(list) = materials.get_mut("materials").and_then(Value::as_array_mut) else {
        return;
    };
    for material in list {
        let Some(hair) = material.get_mut("hair").and_then(Value::as_object_mut) else {
            continue;
        };
        let variation = hair
            .get("mel")
            .and_then(|m| m[1].as_f64())
            .unwrap_or_default();
        hair.insert("mel".into(), json!([0.0, variation, 0.0]));
        hair.insert("dye".into(), json!([0.0, 0.0, 0.0, 0.0]));
        hair.insert("tint".into(), json!(rgb));
        hair.insert("mul".into(), json!([1.0, 1.0, 1.0]));
        material["color"] = g4(&rgb);
    }
}

/// Whether the HardSurface Secondary layer whose layer file is `f` is drawn: whenever the layer file resolves.  Its blend map
/// (TexSlot8: R = height, G = softness) may be missing (~27% of unique HardSurface layer .mtl have no TexSlot8): the engine then
/// binds a default texture, INFERRED black (the default-texture name is not traced), so the viewer samples (0, 0) there
/// instead of leaving the layer out.
pub fn secondary_drawn(f: Option<&SubMaterial>) -> bool {
    f.is_some()
}

/// The picture of a "static screen": a DisplayScreen with %EMISSIVE_MAP whose TexSlot9 is a real texture, not `$RenderToTexture`.  CONFIRMED (DisplayScreenPS GL8, decompiled
/// 2026-12-12): the emissive chain (viewing angle, contrast, saturation, pixel grid, interference) runs on that map whether or not a render target feeds it; EMPIRICAL
/// (arccorp_display_ad.mtl "image": TexSlot9 = arccorp_ad_screen_16x9_b_diff.tif, MONITOREFFECTS_LOWTECH).
fn static_screen_pic(s: &SubMaterial) -> Option<&str> {
    if s.shader != "DisplayScreen" || !gen_has(&s.gen_mask, "EMISSIVE_MAP") {
        return None;
    }
    s.texture("TexSlot9")
        .filter(|t| !t.is_empty() && !t.starts_with('$'))
}

/// Names of the features of sub-material `s` that the zone viewer does NOT draw (for a survey of the gaps).
/// `layer_file(path, submtl)` returns a layer's sub-material or None.  The list follows the viewer: when a feature gets drawn its
/// entry goes away here.  EMPIRICAL slot meanings, see the methods of `MatRegistry`.  A HardSurface layer map whose permutation
/// token is missing (%USE_SPECULAR_MAPS / %USE_DETAIL_MAPS) is not counted: that permutation does not read it (INFERRED).
pub fn undrawn_features(
    s: &SubMaterial,
    layer_file: &mut dyn FnMut(&str, &str) -> Option<SubMaterial>,
) -> Vec<String> {
    let mut out = vec![];
    let sh = s.shader.as_str();
    if sh == "HardSurface" || sh == "LayerBlend_V2" {
        // LayerBlend_V2 layers: the layer file's specular (TexSlot6) and detail (TexSlot7) maps are NOT gaps.  CONFIRMED (all 64
        // LayerBlend pixel-shader permutations): the only texture arrays are diffuseTexArray / normalTexArray /
        // glossTexArray, there is no detail or specular sampler in any of them; the engine does not draw a LayerBlend layer
        // detail / specular map; neither does the viewer.
        for l in &s.layers {
            if l.name == "Secondary"
                && !l.path.is_empty()
                && gen_has(&s.gen_mask, "SECONDARY_LAYER")
            {
                let f = layer_file(&l.path, &l.submtl);
                if !secondary_drawn(f.as_ref()) {
                    out.push("hs-secondary".to_string());
                }
            }
        }
    }
    if sh == "GlassPBR" {
        // THIN_FILM is drawn (system texture thinfilm.dds, sc-45); CRACKS is drawn when the sub-material has a crack mask map
        // (`glass_cracks`); REFRACTION is drawn by the zone viewer (`glass_refraction`)
        if gen_has(&s.gen_mask, "CRACKS") && crack_maps(s).is_none() {
            out.push("glass-cracks".to_string());
        }
    }
    if sh == "DisplayScreen"
        && !s
            .textures
            .iter()
            .any(|(_, v)| v.to_lowercase() == "$rendertotexture")
        && static_screen_pic(s).is_none()
    {
        // a static screen with a picture in TexSlot9 is drawn (`pic`); one without a picture stays plain colour
        out.push("static-screen".to_string());
    }
    out
}

/// Base colour and glow of a render-target screen that has no picture and no glow of its own (see `describe`).
const RTT_SCREEN_FACE: [f64; 3] = [0.004, 0.008, 0.012];
const RTT_SCREEN_GLOW: [f64; 3] = [0.0015, 0.008, 0.018];

/// (face colour, glow) of a render-target screen that has no picture and no glow of its own: VIEWER CHOICE, INFERRED from how the game
/// looks (no data names the colour).  The .mtl glows with nothing, so the screen would draw as a pale wall; the game shows a lit UI there.
/// The glow is dim: a brighter one is past the display's range in the viewer and draws the screen as a blank white rectangle.
fn lit_screen(
    rtt: Option<&str>,
    shader: &str,
    has_picture: bool,
    emissive: &[f64],
) -> Option<([f64; 3], [f64; 3])> {
    let lit = rtt == Some("screen")
        && shader == "DisplayScreen"
        && !has_picture
        && emissive.iter().all(|c| *c <= 0.0);
    lit.then_some((RTT_SCREEN_FACE, RTT_SCREEN_GLOW))
}

pub const CUTOUT_SKIP_SHADERS: [&str; 10] = [
    "MeshDecal",
    "Decal",
    "WaterDecal",
    "GlassPBR",
    "VFX_Transparent",
    "NoDraw",
    "UIPlane",
    "UIMesh",
    "Hologram",
    "HologramCIG",
];

/// Whether a sub-material is drawn in the blended pass (the zone viewer reads the `trans` flag set from this; the single-asset page uses opacity).
/// Shaders named for transparency (ALWAYS_BLENDED) are blended whatever the .mtl says: EMPIRICAL over the 1,426 ship .mtl files,
/// GlassPBR is Opacity 1.0 in 2,900 of 3,088 sub-materials (transparency comes from the shader) and a few carry a stray
/// AlphaTest (Idris med bay panes: 1.0), which the old rule read as a cut-out request and drew the pane opaque; 16 of 29
/// VFX_Transparent materials had the same stray AlphaTest=1.  Other shaders blend when Opacity < 0.99 unless an alpha test cut-out
/// is requested (INFERRED: AlphaTest > 0 selects alpha-to-coverage / cut-out in the engine, not blending).
pub fn is_translucent(shader: &str, opacity: f64, alpha_test: f64) -> bool {
    if ALWAYS_BLENDED.contains(&shader) {
        return true;
    }
    opacity < 0.99 && alpha_test <= 0.0
}

pub const VCOL_NONE: i64 = 0;
pub const VCOL_RGB: i64 = 1;
pub const VCOL_DAMAGE: i64 = 2;
pub const VCOL_ALPHA: i64 = 3;
pub const VCOL_MD: i64 = 4;
pub const VCOL_MDATA: i64 = 5;

/// How a material uses the vertex colour (read as r,g,b,a after `ivo::bgra_to_rgba`).
///
/// Illum pixel shaders (CONFIRMED; the engine's vertex declaration was not checked): Illum + %VERTCOLORS alone -> VCOL_RGB:
/// diffuse and glow colour times COLOR0.rgb, COLOR0.a times the glow / decal alpha.  Illum + %VERTCOLORS + %USE_DAMAGE_MAP ->
/// VCOL_DAMAGE: diffuse *= .b (scalar), glow *= .g (scalar), alpha *= .a, .r is a damage threshold (no damage here, ignored).
/// MeshDecal (MeshDecalPS, CONFIRMED): %VERTCOLORS -> VCOL_MD: COLOR0.rgb multiplies the diffuse and
/// COLOR0.a the opacity (white on 1,539 ships' decals, EMPIRICAL); %VERTDATA -> VCOL_MDATA: COLOR0 is data
/// (a = wear / dirt mask, g = glow mask, b = tint palette index), it never tints or fades the decal.  Other shaders with
/// %VERTCOLORS -> VCOL_ALPHA: only the alpha is used here (HardSurface / LayerBlend are handled by the layered program, which reads
/// .a and .b).
pub fn vcol_mode(shader: &str, gen_mask: &str) -> i64 {
    if shader.to_lowercase() == "meshdecal" {
        return if gen_has(gen_mask, "VERTCOLORS") {
            VCOL_MD
        } else if gen_has(gen_mask, "VERTDATA") {
            VCOL_MDATA
        } else {
            VCOL_NONE
        };
    }
    if !gen_has(gen_mask, "VERTCOLORS") {
        return VCOL_NONE;
    }
    if shader.to_lowercase() != "illum" {
        return VCOL_ALPHA;
    }
    if gen_has(gen_mask, "USE_DAMAGE_MAP") {
        VCOL_DAMAGE
    } else {
        VCOL_RGB
    }
}

pub const DECAL_KEY_TOKENS: [&str; 13] = [
    "DECAL",
    "DECALS",
    "VERTCOLORS",
    "VERTDATA",
    "USE_DAMAGE_MAP",
    "PARALLAX_OCCLUSION_MAPPING",
    "BLENDLAYER",
    "DISABLE_ALPHA_BLEND",
    "STENCIL_MAP",
    "STENCIL_AS_STICKER",
    "USE_RTT_UV_FOR_DIFFUSE",
    "DECAL_OPACITY_MAP",
    "NORMAL_MAP",
];

/// 'Shader | tokens' key of a decal-like material (the zone viewer's census counts ranges by it).
pub fn decal_variant(shader: &str, gen_mask: &str) -> String {
    let t: Vec<&str> = DECAL_KEY_TOKENS
        .iter()
        .copied()
        .filter(|k| gen_has(gen_mask, k))
        .collect();
    format!(
        "{} | {}",
        shader,
        if t.is_empty() {
            "-".to_string()
        } else {
            t.join(" ")
        }
    )
}

fn texmod_value(t: &TexMod) -> Value {
    let mut m = Map::new();
    if let Some((u, v)) = t.tile {
        m.insert("tile".into(), json!([u, v]));
    }
    if let Some((u, v)) = t.off {
        m.insert("off".into(), json!([u, v]));
    }
    if let Some(r) = &t.rot {
        m.insert(
            "rot".into(),
            json!({"type": r.rtype, "w": r.w, "rate": r.rate, "c": [r.c.0, r.c.1]}),
        );
    }
    if let Some((u, v)) = t.scroll {
        m.insert("scroll".into(), json!([u, v]));
    }
    Value::Object(m)
}

// ---------------------------------------------------------------------------------------------------------------------------
// the registry

/// The mean colours are given in steps of one over this.
const MEAN_ROUND: f64 = 10000.0;

/// The TerrainBlendAmount of an Organic layer whose material names none, as the viewer takes it.
const DEFAULT_TERRAIN_BLEND: f64 = 1.0;

/// The planet's colours for a PLANET_DRIVEN_SHADING material's `fam` block: the game's shader takes each layer's colour
/// `lerp(own, planet, Layer?_TerrainBlendAmount)` in linear light, the planet's being its soil's for a layer with
/// `Layer?_UseGroundLUT` and its rock's without (`Organic@MaterialBufferGenCS`).  The result is written as the layer's colour
/// (as seen on a screen, as tint and layer diffuse are) and the amounts as 0, so that the page blends nothing more.  `terrain`
/// is the soil's colour (linear), which the game gives the part of the surface no layer covers.
fn ground_layers(fam: &mut Value, planet: PlanetColours) {
    let layers = fam
        .get("layers")
        .and_then(Value::as_array)
        .map_or(0, Vec::len);
    let number = |n: usize, key: &str| {
        fam.pointer(&format!("/p/Layer{n}_{key}"))
            .and_then(Value::as_f64)
    };
    let blends: Vec<(f64, [f64; 3])> = (1..=layers)
        .map(|n| {
            let amount = number(n, "TerrainBlendAmount")
                .unwrap_or(DEFAULT_TERRAIN_BLEND)
                .clamp(0.0, 1.0);
            let soil = number(n, "UseGroundLUT").is_some_and(|v| v != 0.0);
            (amount, if soil { planet.soil } else { planet.bedrock })
        })
        .collect();
    if let Some(p) = fam.get_mut("p").and_then(Value::as_object_mut) {
        for n in 1..=layers {
            p.insert(format!("Layer{n}_TerrainBlendAmount"), json!(0.0));
        }
    }
    if let Some(fam) = fam.as_object_mut() {
        fam.insert("terrain".into(), r4s(&planet.soil));
    }
    let Some(layers) = fam.get_mut("layers").and_then(Value::as_array_mut) else {
        return;
    };
    for (l, (amount, colour)) in layers.iter_mut().zip(blends) {
        let Some(l) = l.as_object_mut() else { continue };
        let of = |key: &str, k: usize| {
            l.get(key)
                .and_then(|v| v.get(k))
                .and_then(Value::as_f64)
                .unwrap_or(1.0)
        };
        let tint: [f64; 3] = [0, 1, 2].map(|k| {
            let own = (of("tint", k) * of("ldiff", k)).max(0.0).powf(2.2);
            (own + (colour[k] - own) * amount).max(0.0).powf(1.0 / 2.2)
        });
        l.insert("tint".into(), r4s(&tint));
        l.insert("ldiff".into(), r4s(&[1.0; 3]));
    }
}

/// The `eco` block of an Illum %TERRAIN_BLENDING material on a planet: the game's shader overlays the ground's colour (the
/// vertex shader's `nearColorGlossLUT` sample, here the soil's) on the albedo of the first layer by `BlendEcoSystemColor`
/// and on the blend layer's by `BlendEcoSystemBlendLayer`, both in the screen's colour space (CONFIRMED, Illum
/// IlluminationVS and IlluminationPS).  `c` is that colour as on a screen; None when neither amount is set.  `g` is the
/// soil's gloss (the table's alpha): the shader moves each layer's gloss factor towards it by the same amount and overlays
/// the result on the smoothness map (CONFIRMED, same shaders).
fn eco_blend(s: &Sub, ground: PlanetColours) -> Option<Value> {
    let amount = |name: &str| {
        param(&s.params, name)
            .and_then(float_text)
            .unwrap_or(0.0)
            .clamp(0.0, 1.0)
    };
    let (a, l) = (
        amount("BlendEcoSystemColor"),
        amount("BlendEcoSystemBlendLayer"),
    );
    (a > 0.0 || l > 0.0).then(
        || json!({"c": r4s(&ground.soil.map(|v| v.max(0.0).powf(1.0 / 2.2))), "a": a, "l": l, "g": rnd(ground.soil_gloss, 4)}),
    )
}

/// Collects the materials/textures a scene uses; `part.mat` indexes `materials` (-1 = none).
pub struct MatRegistry<'a> {
    pub p4k: &'a P4k,
    pub max_tex: usize,
    pub with_textures: bool,
    /// textures[i] is `{path, chan}` for a diffuse map that exists in the archive; the data is not read (the zone viewer fetches it
    /// separately, see `texserve`)
    pub lazy_textures: bool,
    /// The colours of the planet where the scene stands, for what is scattered on it: planet-driven rocks take colour from them
    /// (`outdoors`).  None anywhere else.
    pub ground: Option<PlanetColours>,
    /// the Game2.dcb item records' material pairing (None for the command line tools)
    pub items: Option<&'a dyn ItemMaterialSource>,
    pub materials: Vec<Value>,
    pub textures: Vec<Value>,
    mtl: HashMap<String, Option<Arc<Vec<SubMaterial>>>>,
    mat_idx: HashMap<(String, i64), i64>,
    tex_idx: HashMap<(String, String), i64>,
    cov_idx: HashMap<(String, String), Option<f64>>,
    /// the mean colour (linear) of a texture's coarse mip, by texture number
    mean_idx: HashMap<i64, Option<[f64; 3]>>,
    /// decoded embedded textures keyed like `tex_idx` (filled in parallel before a material is described)
    decoded: HashMap<(String, String), Option<Value>>,
    pub notes: BTreeSet<String>,
    surfaces: Option<HashMap<String, Surface>>,
    surface_groups: Option<HashMap<String, String>>,
}

/// The picture a sub-material is coloured by.  Organic (planet rock / cave shells / asteroids, 2,506 sub-materials): TexSlot1 is the BlendMap (a `_blend` data map: red / green /
/// dark weights that bias the layers' heights, CONFIRMED in OrganicZPassPS: `BlendMap` t9 read as `.xyz` height bias), never a colour: drawn as one it comes out red / green.
/// TexSlot11 is the macro overlay diffuse.  Hair is coloured by its own parameters.
fn colour_texture(s: &Sub, hair: bool) -> Option<&str> {
    if hair {
        None
    } else if s.shader == "Organic" {
        s.texture("TexSlot11")
    } else {
        s.diffuse_tex.as_deref()
    }
}

type Sub = SubMaterial;

/// The season a plant is drawn in when its material names none.  The game takes it from the planet at run time, which nothing
/// here records; the tables hardly change along the season for the materials that leave it out.
const PLANT_SEASON: f64 = 0.5;
/// The shader doubles the leaf's colour (times TransmittanceColorMultiplier) for the light it lets through.
const PLANT_TRANSMITTANCE: f64 = 2.0;
/// Between the registry's plant channel and the colour table's path.
const PLANT_TABLE_AT: char = '|';

/// A plant coloured by a table: a Vegetation material without %DISABLE_SEASON keeps its colour table in TexSlot1 and an index
/// map (row, brightness, cut-out) in TexSlot3 (VegetationZPassPS: AlbedoLUT and ColourIndex; the slot numbers are EMPIRICAL
/// from the file-name suffixes).  `(index, table, season, health)`; None for any other material.
fn plant(s: &Sub) -> Option<(&str, &str, f64, f64)> {
    if s.shader != "Vegetation" || gen_has(&s.gen_mask, "DISABLE_SEASON") {
        return None;
    }
    let (index, table) = (s.texture("TexSlot3")?, s.texture("TexSlot1")?);
    if suffix(index) != "index" {
        return None;
    }
    let season = num_param(&s.params, "DebugSeason", PLANT_SEASON);
    let health = if gen_has(&s.gen_mask, "DEBUG_SEASON") {
        num_param(&s.params, "DebugHealth", 1.0)
    } else {
        1.0
    };
    Some((index, table, season, health))
}

impl<'a> MatRegistry<'a> {
    /// The defaults: `max_tex` 256, textures embedded (`with_textures`), not lazy, no item records.
    pub fn new(p4k: &'a P4k) -> Self {
        Self::with_options(p4k, 256, true, false)
    }

    pub fn with_options(
        p4k: &'a P4k,
        max_tex: usize,
        with_textures: bool,
        lazy_textures: bool,
    ) -> Self {
        MatRegistry {
            p4k,
            max_tex,
            with_textures,
            lazy_textures,
            ground: None,
            items: None,
            materials: vec![],
            textures: vec![],
            mtl: HashMap::new(),
            mat_idx: HashMap::new(),
            tex_idx: HashMap::new(),
            cov_idx: HashMap::new(),
            mean_idx: HashMap::new(),
            decoded: HashMap::new(),
            notes: BTreeSet::new(),
            surfaces: None,
            surface_groups: None,
        }
    }

    /// The id-bearing state as a lossless JSON value: `{m: materials, t: textures, mi: [[file, sub, id]], ti: [[path, chan, id]]}`.
    /// Only entries that were given an id are listed (a `-1` is a negative cache that recomputes to the same answer), sorted by id so
    /// the bytes are deterministic.  The disk cache of the zone feed stores this (zonecache.rs): material and texture ids are handed
    /// out in request order, so a stored geometry blob is only meaningful with the registry it was built against.
    pub fn state_json(&self) -> Value {
        let mut mi: Vec<(&(String, i64), &i64)> =
            self.mat_idx.iter().filter(|(_, i)| **i >= 0).collect();
        mi.sort_by_key(|(_, i)| **i);
        let mut ti: Vec<(&(String, String), &i64)> =
            self.tex_idx.iter().filter(|(_, i)| **i >= 0).collect();
        ti.sort_by_key(|(_, i)| **i);
        json!({
            "m": self.materials, "t": self.textures,
            "mi": mi.iter().map(|((f, s), i)| json!([f, s, i])).collect::<Vec<_>>(),
            "ti": ti.iter().map(|((p, c), i)| json!([p, c, i])).collect::<Vec<_>>(),
        })
    }

    /// Takes over a `state_json` snapshot that extends this registry: the materials and textures held now must be a prefix of the
    /// snapshot's (equal entries), else nothing changes and the error says why.  Afterwards every id the snapshot handed out means the
    /// same here, and `resolve` / `texture` reuse them.
    pub fn adopt_state(&mut self, st: &Value) -> Result<(), String> {
        let list = |k: &str| {
            st.get(k)
                .and_then(Value::as_array)
                .ok_or_else(|| format!("snapshot has no '{}'", k))
        };
        let (m, t, mi, ti) = (list("m")?, list("t")?, list("mi")?, list("ti")?);
        if m.len() < self.materials.len() || m[..self.materials.len()] != self.materials[..] {
            return Err("materials are not an extension of the live registry".into());
        }
        if t.len() < self.textures.len() || t[..self.textures.len()] != self.textures[..] {
            return Err("textures are not an extension of the live registry".into());
        }
        let mut mat_idx = vec![];
        for e in mi {
            match (e[0].as_str(), e[1].as_i64(), e[2].as_i64()) {
                (Some(f), Some(s), Some(i)) if i >= 0 && (i as usize) < m.len() => {
                    mat_idx.push(((f.to_string(), s), i))
                }
                _ => return Err("bad material index entry".into()),
            }
        }
        let mut tex_idx = vec![];
        for e in ti {
            match (e[0].as_str(), e[1].as_str(), e[2].as_i64()) {
                (Some(p), Some(c), Some(i)) if i >= 0 && (i as usize) < t.len() => {
                    tex_idx.push(((p.to_string(), c.to_string()), i))
                }
                _ => return Err("bad texture index entry".into()),
            }
        }
        // a live id must not be reassigned
        if mat_idx
            .iter()
            .any(|(k, i)| self.mat_idx.get(k).is_some_and(|j| *j >= 0 && j != i))
            || tex_idx
                .iter()
                .any(|(k, i)| self.tex_idx.get(k).is_some_and(|j| *j >= 0 && j != i))
        {
            return Err("an index entry disagrees with the live registry".into());
        }
        self.materials = m.clone();
        self.textures = t.clone();
        self.mat_idx.extend(mat_idx);
        self.tex_idx.extend(tex_idx);
        Ok(())
    }

    /// {global material index: (material file, sub-material)} of everything `resolve` has described so far.
    pub fn mat_keys(&self) -> HashMap<i64, (String, i64)> {
        self.mat_idx
            .iter()
            .filter(|(_, gi)| **gi >= 0)
            .map(|(k, gi)| (*gi, k.clone()))
            .collect()
    }

    pub fn is_nodraw(&self, gmat: i64) -> bool {
        gmat >= 0
            && self
                .materials
                .get(gmat as usize)
                .is_some_and(|m| m["nodraw"] == Value::Bool(true))
    }

    pub fn load_mtl(&mut self, mtl_path: &str) -> Option<Arc<Vec<SubMaterial>>> {
        if !self.mtl.contains_key(mtl_path) {
            let mut subs = None;
            match self.p4k.find_path(&format!("{}.mtl", mtl_path), ".mtl") {
                None => {
                    self.notes
                        .insert(format!("material file not in the archive: {}", mtl_path));
                }
                Some(ent) => {
                    // a broken material file must not stop the model from showing
                    match self
                        .p4k
                        .read(ent)
                        .map_err(|e| e.to_string())
                        .and_then(|d| mtl::parse_mtl(&d).map_err(|e| e.to_string()))
                    {
                        Ok(s) => subs = Some(Arc::new(s)),
                        Err(ex) => {
                            self.notes.insert(format!(
                                "material file unreadable ({}): {}",
                                mtl_path.rsplit('/').next().unwrap(),
                                ex
                            ));
                        }
                    }
                }
            }
            self.mtl.insert(mtl_path.to_string(), subs);
        }
        self.mtl[mtl_path].clone()
    }

    /// Embedded form of a texture: `{fmt, w, h, srgb, d}` (None when it cannot be loaded).
    fn embed(p4k: &P4k, path: &str, chan: &str, max_tex: usize) -> Option<Value> {
        let b64 = |d: &[u8]| base64::engine::general_purpose::STANDARD.encode(d);
        if chan == "ng" || chan == "or" {
            let got = if chan == "ng" {
                textures::ng_png(p4k, &texture_base(path), max_tex)
            } else {
                textures::opacity_png(p4k, &texture_base(path), max_tex)
            }?;
            return Some(
                json!({"fmt": "png", "w": got.0, "h": got.1, "srgb": false, "d": b64(&got.2)}),
            );
        }
        if let Some(row) = chan.strip_prefix(textures::TINT_CHANNEL) {
            let got = textures::tinted_png(p4k, path, row.parse().ok()?, max_tex)?;
            return Some(
                json!({"fmt": "png", "w": got.0, "h": got.1, "srgb": false, "d": b64(&got.2)}),
            );
        }
        let t = textures::load_texture(p4k, path, max_tex)?;
        Some(json!({"fmt": t.fmt, "w": t.w, "h": t.h, "srgb": t.srgb, "d": b64(&t.data)}))
    }

    /// Index of a texture.  chan "a": the alpha / gloss companion file of a ddna map; chan "ng": the ddna normal map and its gloss
    /// packed by the server into one image (R, G = normal x, y; B = gloss; z is rebuilt in the shader); "or": HairPBR opacity
    /// (R -> alpha); "ao": macro AO map as a hue/AO/luminance image; "hw:<wear path>": hue/AO/luminance map packed with the wear
    /// map in its alpha (either file may be absent).
    pub fn texture(&mut self, path: &str, chan: &str) -> i64 {
        if let Some(wear) = chan.strip_prefix("hw:") {
            let p4k = self.p4k;
            let ok = |pth: &str| {
                !pth.is_empty()
                    && p4k
                        .find_path(&format!("{}.dds", texture_base(pth)), ".dds")
                        .is_some()
            };
            // the entry is appended again on every call (the hw key is never looked up), kept as is for identical output
            if (ok(path) || ok(wear)) && self.lazy_textures {
                self.textures
                    .push(json!({"path": path, "chan": "hw", "wear": wear}));
                return self.textures.len() as i64 - 1;
            }
            return -1;
        }
        let key = (path.to_string(), chan.to_string());
        if let Some(&i) = self.tex_idx.get(&key) {
            return i;
        }
        let mut idx = -1;
        if self.lazy_textures {
            let base = texture_base(path);
            let alpha = chan == "a";
            if self
                .p4k
                .find_path(
                    &format!("{}{}", base, if alpha { ".dds.a" } else { ".dds" }),
                    if alpha { ".a" } else { ".dds" },
                )
                .is_some()
            {
                self.textures.push(match chan.split_once(PLANT_TABLE_AT) {
                    Some((chan, table)) => json!({"path": path, "chan": chan, "wear": table}),
                    None => json!({"path": path, "chan": chan}),
                });
                idx = self.textures.len() as i64 - 1;
            }
        } else if self.with_textures {
            let (p4k, max_tex) = (self.p4k, self.max_tex);
            let got = self
                .decoded
                .entry(key.clone())
                .or_insert_with(|| Self::embed(p4k, path, chan, max_tex))
                .clone();
            if let Some(t) = got {
                self.textures.push(t);
                idx = self.textures.len() as i64 - 1;
            }
        }
        self.tex_idx.insert(key, idx);
        idx
    }

    /// Decode, in parallel (rayon), the embedded textures sub-material `s` is about to ask for: the order of the registry's texture
    /// indices is decided afterwards by `texture`, so only the (expensive) decoding is concurrent.  Only the non-lazy mode decodes.
    fn prefetch(&mut self, s: &Sub, hair: bool) {
        if self.lazy_textures || !self.with_textures {
            return;
        }
        let mut want: Vec<(String, String)> = vec![];
        if let Some(d) = &s.diffuse_tex {
            if !hair {
                want.push((d.clone(), tint_channel(s)));
            }
        }
        if hair {
            if let Some(op) = s.texture("TexSlot1") {
                want.push((op.to_string(), "or".to_string()));
            }
        }
        if s.shader == "GlassPBR" {
            if let Some(n) = s
                .texture("TexSlot2")
                .filter(|n| gen_has(&s.gen_mask, "NORMAL_MAP") && is_ddna(n))
            {
                want.push((n.to_string(), "ng".to_string()));
            }
        }
        if s.shader == "Illum" || s.shader == "MeshDecal" {
            if let Some(n) = s
                .texture(if s.shader == "MeshDecal" {
                    "TexSlot3"
                } else {
                    "TexSlot2"
                })
                .filter(|n| is_ddna(n))
            {
                want.push((n.to_string(), "ng".to_string()));
            }
        }
        want.retain(|k| !self.decoded.contains_key(k));
        want.sort();
        want.dedup();
        if want.len() < 2 {
            return; // nothing to run concurrently
        }
        let (p4k, max_tex) = (self.p4k, self.max_tex);
        let got: Vec<((String, String), Option<Value>)> = want
            .into_par_iter()
            .map(|k| (k.clone(), Self::embed(p4k, &k.0, &k.1, max_tex)))
            .collect();
        self.decoded.extend(got);
    }

    /// Share of the diffuse map's texels with alpha >= `cut` (see `textures::cutout_coverage`), cached.
    pub fn cutout_coverage(&mut self, path: &str, cut: f64) -> Option<f64> {
        let key = (path.to_string(), format!("{}", rnd(cut, 4)));
        if let Some(c) = self.cov_idx.get(&key) {
            return *c;
        }
        let cov = textures::cutout_coverage(self.p4k, path, cut);
        self.cov_idx.insert(key, cov);
        cov
    }

    /// SurfaceType name of (material file, sub-material), '' when unknown.
    pub fn surface(&mut self, mtl_path: &str, sub_idx: i64) -> String {
        if mtl_path.is_empty() {
            return String::new();
        }
        self.load_mtl(mtl_path)
            .and_then(|subs| mtl::sub_material(&subs, sub_idx).map(|s| s.surface.clone()))
            .unwrap_or_default()
    }

    /// False when the faces of this sub-material do not stop the player, by their surface type (formats/surfacetypes).
    pub fn player_collides(&mut self, mtl_path: &str, sub_idx: i64) -> bool {
        let name = self.surface(mtl_path, sub_idx);
        if name.is_empty() {
            return true;
        }
        let p4k = self.p4k;
        let table = self.surfaces.get_or_insert_with(|| surface_table(p4k));
        surfacetypes::player_collides(table.get(&name.to_lowercase()))
    }

    /// The colour of a material scattered on a planet (`ground` set).  A PLANET_DRIVEN_SHADING rock takes the planet's colours
    /// by its layers, as the game does (`ground_layers`).  A Vegetation leaf lets light through from behind (`sss`): the viewer
    /// adds albedo * sss by its transmittance term.  For a plant coloured by a table this is the shader's (CONFIRMED,
    /// VegetationZPassPS): 2 * albedo * TransmittanceColorMultiplier * mask, the mask taken as its mean.  A leaf with its own
    /// picture is multiplied by its TransmittanceColor, a viewer choice TUNED to the game's pictures, so a white `sss` adds
    /// the picture times the diffuse colour times TransmittanceColor.
    fn outdoors(&self, s: &Sub, mat: &mut Value) {
        let Some(ground) = self.ground else { return };
        if s.shader == "Vegetation" {
            let colour = |name: &str| -> Option<[f64; 3]> {
                let c: Vec<f64> = param(&s.params, name)?
                    .split(',')
                    .filter_map(float_text)
                    .collect();
                match c[..] {
                    [r, g, b, ..] => Some([r, g, b]),
                    _ => None,
                }
            };
            if plant(s).is_some() && self.lazy_textures {
                let through = colour("TransmittanceColorMultiplier").unwrap_or([1.0; 3]);
                let mask = s
                    .texture("TexSlot6")
                    .and_then(|m| textures::mean_red(self.p4k, m))
                    .unwrap_or(1.0);
                mat["sss"] = r4s(&through.map(|c| PLANT_TRANSMITTANCE * mask * c));
            } else if let Some(tc) = colour("TransmittanceColor") {
                mat["color"] = r4s(&[0, 1, 2].map(|k| s.diffuse[k] * tc[k]));
                mat["sss"] = r4s(&[1.0, 1.0, 1.0]);
            }
        } else if s.shader == "Illum" && gen_has(&s.gen_mask, "TERRAIN_BLENDING") {
            if let Some(eco) = eco_blend(s, ground) {
                mat["eco"] = eco;
            }
        } else if s.shader == "Organic" && gen_has(&s.gen_mask, "PLANET_DRIVEN_SHADING") {
            if let Some(fam) = mat.get_mut("fam") {
                ground_layers(fam, ground);
            }
        }
    }

    /// Global material index for (material file, sub-material), or -1 if unknown.
    /// Whether the material file has sub-materials and none for this slot.  The mesh's triangles of such a slot are not drawn by
    /// the game (INFERRED from the engine this one comes from, which skips a chunk without a shader; vials placed with a bag's or a
    /// glove's material, a box whose own file is two slots short).
    pub fn lacks_slot(&mut self, mtl_path: &str, sub_idx: i64) -> bool {
        self.load_mtl(mtl_path)
            .is_some_and(|subs| slot_is_missing(subs.len(), sub_idx))
    }

    pub fn resolve(&mut self, mtl_path: &str, sub_idx: i64) -> i64 {
        let key = (mtl_path.to_string(), sub_idx);
        if let Some(&i) = self.mat_idx.get(&key) {
            return i;
        }
        let mut gi = -1;
        if let Some(subs) = self.load_mtl(mtl_path) {
            if let Some(sub) = mtl::sub_material(&subs, sub_idx) {
                let mut mat = self.describe(sub);
                self.outdoors(sub, &mut mat);
                if let Some(group) = self.surface_group(&sub.surface) {
                    mat["surf"] = json!(group);
                }
                self.materials.push(mat);
                gi = self.materials.len() as i64 - 1;
            }
        }
        self.mat_idx.insert(key, gi);
        gi
    }

    /// The effect group of a surface type, for what is shown where a shot lands; None for the default one.
    fn surface_group(&mut self, surface: &str) -> Option<String> {
        if surface.is_empty() {
            return None;
        }
        let p4k = self.p4k;
        let groups = self.surface_groups.get_or_insert_with(|| surface_fx_groups(p4k));
        groups.get(&surface.to_lowercase()).filter(|g| *g != DEFAULT_SURFACE_GROUP).cloned()
    }

    /// What a water volume's material says of its surface: how often the waves repeat per metre (`Tilling`), how steep they are
    /// (`WaveScale`), the picture they are read from, and with `%DECAL_MAP` the scum that floats on the water.  None for another
    /// shader.  CONFIRMED (WaterVolume WaterPS and WV_WaterBufferProducerPS) for the numbers.  The engine makes the waves' picture
    /// itself by simulation; the archive's ocean wave map stands in for it (INFERRED).
    pub fn water_look(&mut self, mtl_path: &str) -> Option<Value> {
        let subs = self.load_mtl(mtl_path)?;
        let s = subs.first()?;
        let (mut look, scum) = water_numbers(s)?;
        if self.lazy_textures {
            if let Some(mut foam) = water_foam_numbers(s) {
                let mut held = true;
                for (key, picture) in WATER_FOAM_PICTURES {
                    let tex = self.texture(picture, "");
                    held &= tex >= 0;
                    foam[key] = json!(tex);
                }
                if held {
                    look["foam"] = foam;
                }
            }
            let map = self.texture(WATER_WAVES_PICTURE, "");
            if map >= 0 {
                look["map"] = json!(map);
            }
            if let Some((picture, mut scum)) = scum {
                let tex = self.texture(picture, "");
                if tex >= 0 {
                    scum["tex"] = json!(tex);
                    look["scum"] = scum;
                }
            }
        }
        Some(look)
    }

    /// The material description of one sub-material.
    fn describe(&mut self, s: &Sub) -> Value {
        let hair = hairpbr_params(s);
        self.prefetch(s, hair.is_some());
        // a hair card's picture is its opacity map, which the tint table has nothing to do with
        let chan = if hair.is_some() {
            String::new()
        } else {
            tint_channel(s)
        };
        let plant = plant(s).filter(|_| self.lazy_textures);
        let tex = match plant {
            Some((index, table, season, health)) => {
                let chan = textures::plant_channel(season, health);
                self.texture(index, &format!("{chan}{PLANT_TABLE_AT}{table}"))
            }
            None => colour_texture(s, hair.is_some()).map_or(-1, |d| self.texture(d, &chan)),
        };
        let sh = s.shader.as_str();
        let mut mat = Map::new();
        mat.insert("name".into(), json!(s.name));
        mat.insert("shader".into(), json!(s.shader));
        mat.insert("nodraw".into(), json!(sh.to_lowercase() == "nodraw"));
        // an Organic material's Diffuse is 0,0,0 in the cave shells (the colour comes from the layers / the macro map): multiplying the macro map by it would draw black
        mat.insert(
            "color".into(),
            if sh == "Organic" && tex >= 0 {
                g4(&[1.0, 1.0, 1.0])
            } else {
                g4(&s.diffuse)
            },
        );
        mat.insert("emissive".into(), json!([0.0, 0.0, 0.0]));
        mat.insert("opacity".into(), json!(s.opacity));
        mat.insert("alpha_test".into(), json!(s.alpha_test));
        mat.insert("tex".into(), json!(tex));
        let em = if sh != "MeshDecal" { emission(s) } else { None };
        if let Some(e) = &em {
            mat.insert("emissive".into(), g4(&emission_fallback_rgb(s, Some(e))));
            // the zone viewer evaluates it per pixel
            mat.insert(
                "emit".into(),
                e.to_value(if e.kind == 'm' {
                    Some(g4(&e.col))
                } else {
                    None
                }),
            );
        } else if let Some(c) = unlit_colour(s) {
            mat.insert("emissive".into(), g4(&c)); // Hologram, Monitor, ...: the Emissive colour as before
        }
        // the cap under the hair cards: a density map the engine blends over the skin, for a viewer that cannot to leave out
        if sh == "HairPBR" && gen_has(&s.gen_mask, "HAIR_CAP") {
            mat.insert("hair_cap".into(), json!(true));
        }
        if let Some(h) = &hair {
            // card id 0.5: the colour for viewers that cannot draw the hair shader
            mat.insert("color".into(), g4(&hairpbr_albedo(h, 0.5, 1.0)));
            let hair_op = s.texture("TexSlot1");
            let hair_id = if h.cards { s.texture("TexSlot4") } else { None };
            if self.lazy_textures {
                // the item pages evaluate the melanin / dye colour per pixel; alpha = OpacityMap.r
                let op = hair_op.map_or(-1, |o| self.texture(o, "or"));
                let id = hair_id.map_or(-1, |i| self.texture(i, ""));
                mat.insert(
                    "hair".into(),
                    json!({"mel": h.mel, "tint": h.tint, "mul": h.mul, "dye": h.dye, "dcol": h.dcol, "cards": h.cards, "lit": h.lit, "mip": h.mip, "op": op, "id": id}),
                );
            } else if self.with_textures {
                if let Some(o) = hair_op {
                    // single-asset page: the opacity map as an alpha-only texture, cut at 0.25 (CONFIRMED, HairPS)
                    let t = self.texture(o, "or");
                    mat.insert("tex".into(), json!(t));
                    if t >= 0 {
                        mat.insert("alpha_test".into(), json!(HAIR_ALPHA_TEST));
                    }
                }
            }
        }
        if s.alpha_test > 0.0 && tex >= 0 && s.opacity >= 0.99 && !CUTOUT_SKIP_SHADERS.contains(&sh)
        {
            let cut_out = match plant {
                Some((index, ..)) => Some(index),
                None => s.diffuse_tex.as_deref(),
            };
            if let Some(cov) = self.cutout_coverage(cut_out.unwrap_or(""), s.alpha_test) {
                mat.insert("acov".into(), json!(rnd(cov, 3)));
            }
        }
        if ALWAYS_BLENDED.contains(&sh) {
            mat.insert("trans".into(), json!(true)); // the zone viewer blends it whatever AlphaTest says (see is_translucent)
        }
        let fx = shader_fx(sh);
        if fx == Some("screen") || fx == Some("add") {
            mat.insert("fx".into(), json!(fx.unwrap()));
            if fx == Some("add") {
                mat.insert("trans".into(), json!(true));
            }
        }
        if is_rtt_text(s) || mfd::is_hud_screen(&s.shader, &s.name) {
            mat.insert("hide".into(), json!(true)); // see is_rtt_text and mfd::is_hud_screen
        }
        if sh == "GlassPBR" {
            // EMPIRICAL: 408 of ~7,600 sampled spaceship sub-materials are GlassPBR, every one with Opacity 1.0 and no diffuse
            // texture: the transparency is computed by the shader, not stored (CONFIRMED).  The real recipe is `gl` below; the flat
            // alpha is only the fallback for viewers without the glass program (a GUESS, not the engine's).
            if s.opacity > 0.99 {
                mat.insert("opacity".into(), json!(GLASS_ALPHA)); // fallback for viewers without the glass path (the single-asset page)
            }
            // CONFIRMED: the shader ignores the .mtl Opacity, so every GlassPBR gets the glass program (Opacity 0.84 etc. too)
            mat.insert("glass".into(), json!(true));
            if let Some(gl) = self.glass(s) {
                mat.insert("gl".into(), gl);
            }
        }
        if sh == "Decal" || sh == "WaterDecal" {
            // parameters of the projected-decal pixel shader (AlphaFalloff, AngleFadeThreshold)
            // TexSlot12 of decals is an opacity / mask map ('opac' in 67 of 182 Decal and every WaterDecal sampled); WaterDecal names
            // its angle fade NormalAngleFadeThreshold
            let op = s.texture("TexSlot12");
            let opac = match op {
                Some(o) if self.lazy_textures => self.texture(o, ""),
                _ => -1,
            };
            let mut dj = json!({"falloff": num_param(&s.params, "AlphaFalloff", 1.0),
                       "angle": num_param(&s.params, "AngleFadeThreshold", num_param(&s.params, "NormalAngleFadeThreshold", 0.0)), "opac": opac});
            if sh == "Decal" {
                self.projected_decal_params(s, &mut dj);
            } else {
                self.water_decal_params(s, &mut dj);
            }
            mat.insert("decal".into(), dj);
        }
        // render-target screens: the viewer draws them (see `mfd`)
        let rk = mfd::rtt_kind(&s.shader, &s.textures);
        if rk == Some("screen") || rk == Some("hud") {
            mat.insert("rtt".into(), json!(rk.unwrap()));
            if let Some(asp) = mfd::screen_aspect(&s.textures) {
                if asp != 0.0 {
                    mat.insert("rasp".into(), json!(rnd(asp, 4)));
                }
            }
        }
        let pic = static_screen_pic(s).map_or(-1, |p| self.texture(p, ""));
        if pic >= 0 {
            mat.insert("pic".into(), json!(pic));
        }
        if let Some((face, glow)) = lit_screen(rk, sh, pic >= 0, &s.emissive) {
            mat.insert("color".into(), g4(&face));
            mat.insert("emissive".into(), g4(&glow));
        }
        // every DisplayScreen pixel shader runs the picture chain (view angle, contrast, saturation, pixel grid), whatever its monitor effects
        let display = sh == "DisplayScreen" && (rk == Some("screen") || pic >= 0);
        if pic >= 0
            || display
            || (rk == Some("hud")
                && sh == "UIPlane"
                && gen_has(&s.gen_mask, "MONITOREFFECTS_HIGHTECH"))
        {
            // the UIPlane (head-up plane) runs the same chain (UIPlanePS GL48, docs/material_coverage.md); its parameter names are taken to be the DisplayScreen ones (EMPIRICAL check: the test below)
            // %MONITOREFFECTS_HIGHTECH of the render-target screens (CONFIRMED, DisplayScreenPS GL4008 vs GL8): see `mfx` in zone.js
            let p = &s.params;
            // the interference / scanline maps are bound by the engine, not by the material (INFERRED from the names in ScreenInterference/: the
            // shader's InterferenceTexture is 256^2 vhs_noise_01, ScanlinesMap is scanlines_01; NoiseMap / BlocksMap only feed the damage glitch)
            let ia = num_param(&s.params, "InterferenceAmount", 0.0);
            let if_tex = if ia > 0.0 {
                self.texture(
                    "EngineAssets/Textures/ScreenInterference/vhs_noise_01.tif",
                    "",
                )
            } else {
                -1
            };
            let sl_tex = if gen_has(&s.gen_mask, "MONITOREFFECTS_VIDEO") {
                self.texture(
                    "EngineAssets/Textures/ScreenInterference/scanlines_01.tif",
                    "",
                )
            } else {
                -1
            };
            let grid = s
                .texture("TexSlot17")
                .map(|g| self.texture(g, ""))
                .unwrap_or(-1);
            mat.insert("mfx".into(), json!({"c": num_param(p, "EmissiveContrast", 1.0), "s": num_param(p, "EmissiveSaturation", 1.0), "va": num_param(p, "ViewingAngle", 120.0),
                "vm": num_param(p, "ViewAngleMode", 0.0), "gx": num_param(p, "PixelGridTilingX", 1.0), "gy": num_param(p, "PixelGridTilingY", 1.0), "g": grid,
                "ia": num_param(p, "InterferenceAmount", 0.0), "ib": num_param(p, "InterferenceBrightness", 1.0), "isp": num_param(p, "InterferenceSpeed", 0.0),
                "it": num_param(p, "InterferenceTiling", 1.0), "if": if_tex,
                "v": if gen_has(&s.gen_mask, "MONITOREFFECTS_VIDEO") { 1 } else { 0 }, "sl": sl_tex}));
            if display {
                display_surface(s, &mut mat["mfx"]);
                let normal = s.texture("TexSlot2").filter(|n| is_ddna(n));
                mat["mfx"]["n"] = json!(match normal {
                    Some(n) if self.lazy_textures => self.texture(n, "ng"),
                    _ => -1,
                });
            }
        }
        if let Some(maps) = self.maps(s) {
            mat.insert("maps".into(), maps);
        }
        if self.lazy_textures && FAMILY_SHADERS.contains(&sh) {
            let fam = self.family(s);
            mat.insert("fam".into(), fam);
        }
        // Illum %TRANSMITTANCE_LIGHTING (GL 0x80000000, ~1.5k sub-materials).  CONFIRMED (Illum@IlluminationZPassPS(GL80000000)(RT0)): the ZPass writes class 3 where
        // MatSpecColor.x * specularMap.x > 0.25, else class 11 (back-lit), and for class 11 the transmittance colour TransmittanceColor.xyz * sssMap.x in DiffuseRT.w / SpecularRT.zw.
        // INFERRED: sssMap is taken as 1 (its .mtl slot is not known), TransmittanceColor is used as written.  The client decides class 3 / 11 per pixel from the specular.
        if sh == "Illum" && gen_has(&s.gen_mask, "TRANSMITTANCE_LIGHTING") {
            let tc: Vec<f64> = param(&s.params, "TransmittanceColor")
                .map(|v| v.split(',').filter_map(float_text).collect())
                .unwrap_or_default();
            if tc.len() >= 3 {
                mat.insert("sss".into(), r4s(&[tc[0], tc[1], tc[2]]));
            }
        }
        if let Some(tm) = self.texmods(s) {
            mat.insert("tm".into(), tm);
        }
        if self.with_textures && !self.lazy_textures {
            // embedded packed normal + gloss for the single-asset 3D page (zone / item pages use maps.norm / nrm instead)
            // MeshDecal keeps its ddna in slot 3
            let n = s.texture(if sh == "MeshDecal" {
                "TexSlot3"
            } else {
                "TexSlot2"
            });
            if let Some(n) = n.filter(|n| is_ddna(n) && (sh == "Illum" || sh == "MeshDecal")) {
                let ni = self.texture(n, "ng");
                if ni >= 0 {
                    mat.insert("nrm".into(), json!(ni));
                }
            }
        }
        let vm = vcol_mode(&s.shader, &s.gen_mask);
        if vm != 0 {
            mat.insert("vcol".into(), json!(true));
            mat.insert("vmode".into(), json!(vm));
            if gen_has(&s.gen_mask, "USE_DAMAGE_MAP") {
                mat.insert("damage_map".into(), json!(true));
            }
        }
        if let Some(mut md) = self.mesh_decal(s) {
            let st = if self.lazy_textures {
                self.stencil(s)
            } else {
                None
            };
            if let Some(st) = st {
                md["st"] = st;
            }
            mat.insert("md".into(), md);
        }
        let layered = if self.lazy_textures {
            self.layered(s)
        } else {
            None
        };
        if let Some(l) = layered {
            let cov = self.layered_cutout_coverage(s, &l);
            mat.insert("layered".into(), l);
            if let Some(cov) = cov {
                mat.insert("acov".into(), json!(rnd(cov, 3)));
            }
        }
        Value::Object(mat)
    }

    /// `acov` of a HardSurface material with AlphaTest > 0: the open fraction of its Primary layer's diffuse alpha (see
    /// cutout_coverage).
    ///
    /// The alpha source is INFERRED (not read from the shader): over the ship .mtl files, 544 of the 544 HardSurface sub-materials
    /// with AlphaTest > 0 whose Primary layer diffuse is BC3 have a partial alpha mask (0 < share >= AlphaTest < 1: anvl_grate_diff
    /// for Alpha_Tile_Grate*, the drak / krig / rsi `*_damage_*_diff` maps for Damage_Internal_*_Alpha, vanduul lattice maps), none a
    /// constant one, and the layer file itself carries the same AlphaTest (oval_tile_01.mtl 0.65 = its owner).  LayerBlend_V2 mixes
    /// four layers by the blend map: no single map has the coverage, so it gets none (the shader falls back to the plain test).
    fn layered_cutout_coverage(&mut self, s: &Sub, layered: &Value) -> Option<f64> {
        if layered["hs"] != Value::Bool(true) || s.alpha_test <= 0.0 || s.opacity < 0.99 {
            return None;
        }
        let tid = layered["layers"][0]
            .get("tex")
            .and_then(Value::as_i64)
            .unwrap_or(-1);
        if tid < 0 || tid as usize >= self.textures.len() {
            return None;
        }
        let path = self.textures[tid as usize]
            .get("path")?
            .as_str()?
            .to_string();
        self.cutout_coverage(&path, s.alpha_test)
    }

    /// GlassPBR parameters for the zone viewer's glass program.  From the GlassPBR_PS shader (CONFIRMED unless marked): the alpha is
    /// not the .mtl Opacity; Diffuse is an ABSORPTION colour (tint = Diffuse.rgb, times the vertex colour rgb with
    /// %PER_VERTEX_TINT), F0 = Specular.r (grey), normal map TexSlot2 (INFERRED slot) sampled at uv * GlassTiling with v stretched
    /// by GlassVStretch; transmittance Tr = (1 - fresnel) * exp(-0.1 (1/tint - 1) L).  The blend is dual-source (INFERRED); the
    /// viewer draws a multiplicative pass for Tr and an additive pass for the reflection.  Dirt: see `glass_dirt`.  Thin film (system
    /// texture, sc-45) and the tint palette (GL2000001 diff) are drawn.  Refraction: see `glass_refraction`.  Wear and decal: see `glass_wear`, `glass_decal`.  Not drawn: emissive map /
    /// drop shadow, cracks and frost (their amount is per instance) and the tint map.  Condensation: see `glass_condensation`.
    fn glass(&mut self, s: &Sub) -> Option<Value> {
        let p = &s.params;
        let n = s.texture("TexSlot2");
        let norm = match n {
            Some(n) if gen_has(&s.gen_mask, "NORMAL_MAP") && is_ddna(n) => self.texture(n, "ng"),
            _ => -1,
        };
        let mut out = json!({"tint": r4s(&s.diffuse), "f0": rnd(cl(s.specular[0], 0.0, 0.98), 4), "tiling": num_param(p, "GlassTiling", 1.0),
                             "vs": num_param(p, "GlassVStretch", 1.0), "norm": norm, "vtint": gen_has(&s.gen_mask, "PER_VERTEX_TINT")});
        if gen_has(&s.gen_mask, "USE_TINT_PALETTE") {
            // CONFIRMED (GlassPBR_PS GL2000001 vs GL1): with a palette assigned the diffuse is mix(MatDifColor, palette.Glass^2, GlassTintStrength)
            out["up"] = json!(true);
            out["gts"] = json!(num_param(p, "GlassTintStrength", 1.0));
        }
        if gen_has(&s.gen_mask, "THIN_FILM") {
            // CONFIRMED (sc-45): the gradient is the engine's system texture Engine/EngineAssets/Textures/thinfilm.dds, bound by no .mtl slot
            let t = self.texture("Engine/EngineAssets/Textures/thinfilm", "");
            if t >= 0 {
                out["film"] = json!({"t": t, "str": num_param(p, "ThinFilmStrength", 1.0), "th": num_param(p, "ThinFilmThickness", 1.0)});
            }
        }
        insert_pane_gloss(&mut out, s);
        if let Some(n) = n.filter(|_| norm >= 0) {
            // a normal map with no gloss companion has no smoothness for the pane's gloss to be multiplied by
            if self
                .p4k
                .find_path(&format!("{}.dds.a", textures::texture_base(n)), ".a")
                .is_none()
            {
                out["smooth"] = json!(false);
            }
        }
        if let Some(r) = glass_refraction(s) {
            out["rf"] = r;
        }
        let dirt = if self.lazy_textures {
            self.glass_dirt(s)
        } else {
            None
        };
        if let Some(d) = dirt {
            out["dirt"] = d;
        }
        if self.lazy_textures {
            if let Some(c) = self.glass_cracks(s) {
                out["crack"] = c;
            }
            for (key, chan, layer) in [
                ("wear", "", glass_wear(s)),
                ("decal", "", glass_decal(s)),
                ("cond", "ng", glass_condensation(s)),
            ] {
                if let Some((map, mut numbers)) = layer {
                    numbers["t"] = json!(self.texture(map, chan));
                    out[key] = numbers;
                }
            }
        }
        Some(out)
    }

    /// GlassPBR %CRACKS layer for the zone viewer: {m: mask texture id, n: crack normal (ng) texture id or -1, tile, bm, bf, mm, refl, th} or None.
    ///
    /// CONFIRMED (GlassPBR_PS GL80 / GL81 vs GL0 / GL1, docs/ingame_shaders/glasspbr.md): the shader reads crackMask (.r edge, .g blend),
    /// crackNormalTexture (.xy) and crackSmoothnessTexture (.x) at uv0 * CrackTiling and the PER_MATERIAL members CrackTiling,
    /// CrackBlendMask, CrackBlendFalloff, CrackMaskMul, CrackReflectance and Thickness.  EMPIRICAL: the crack textures are found by name
    /// (`*_crack_mask`, `*_crack_ddna`, see `crack_maps`; the TexSlot numbers vary and were not decoded); the smoothness map is the alpha
    /// companion of the ddna file (`.dds.a`), served as the blue channel of the "ng" variant.
    fn glass_cracks(&mut self, s: &Sub) -> Option<Value> {
        if !gen_has(&s.gen_mask, "CRACKS") {
            return None;
        }
        let (mask, ddna) = crack_maps(s)?;
        let p = &s.params;
        let m = self.texture(&mask, "");
        let n = match ddna {
            Some(d) if gen_has(&s.gen_mask, "CRACK_NORMAL_MAP") => self.texture(&d, "ng"),
            _ => -1,
        };
        Some(
            json!({"m": m, "n": n, "tile": num_param(p, "CrackTiling", 1.0), "bm": num_param(p, "CrackBlendMask", 1.0),
                    "bf": num_param(p, "CrackBlendFalloff", 1.0), "mm": num_param(p, "CrackMaskMul", 1.0),
                    "refl": num_param(p, "CrackReflectance", 1.0), "th": num_param(p, "Thickness", 0.0)}),
        )
    }

    /// GlassPBR %DIRT layer for the zone viewer: {t: dirt texture id, tile, base, mask, fall} or None.
    ///
    /// CONFIRMED (GlassPBR_PS): dirt is per
    /// instance, the blend is `x = clamp((clamp(DirtBlendBase + (1-DirtBlendBase)*DIRT_AMT) - COLOR0.a*DirtBlendMask) /
    /// DirtBlendFalloff)`, d = x^2, the dirt texture is sampled at uv0 * DirtTiling and its alpha times d (times 2) is the opacity.
    /// TexSlot6 is NOT the mask, DirtReflectance / DirtSmoothness / DirtColour are not shader inputs (the
    /// colour is the per-instance dirt colour: white in the viewer).  EMPIRICAL: TexSlot11 is the dirt map in 1,787 of the 1,863
    /// ship glass sub-materials with %DIRT (the 76 without have nothing to draw).
    fn glass_dirt(&mut self, s: &Sub) -> Option<Value> {
        let dm = s.texture("TexSlot11")?;
        if !gen_has(&s.gen_mask, "DIRT") {
            return None;
        }
        let p = &s.params;
        let t = self.texture(dm, "");
        Some(
            json!({"t": t, "tile": num_param(p, "DirtTiling", 1.0), "base": num_param(p, "DirtBlendBase", 0.0), "mask": num_param(p, "DirtBlendMask", 1.0),
                    "fall": num_param(p, "DirtBlendFalloff", 1.0)}),
        )
    }

    /// {d: TexSlot1 TexMod, n: TexSlot2 TexMod} (formats/mtl texmod, either key only when it does something) for the plain program,
    /// or None.
    ///
    /// The plain (non-layered) program samples the diffuse map with the TexSlot1 modifier and the packed normal / gloss / specular
    /// maps with the TexSlot2 one.  EMPIRICAL (Objects/Spaceships, props, UI .mtl files): TexSlot1 has Tile != 1 on ~2,700 Illum
    /// slots and an animated modifier (constant scroll / rotation) on ~1,900 slots of Illum, Monitor, UIMesh and Hologram.  The
    /// units and layout are CONFIRMED, the matrix order (tile, offset, then rotation about RotateCenter) and the animation types are
    /// INFERRED (see mtl::texmod).  Layered, glass and decal shaders have their own tilings and are left alone.
    fn texmods(&self, s: &Sub) -> Option<Value> {
        if [
            "LayerBlend_V2",
            "HardSurface",
            "GlassPBR",
            "MeshDecal",
            "Decal",
            "WaterDecal",
        ]
        .contains(&s.shader.as_str())
        {
            return None;
        }
        let mut out = Map::new();
        // a static screen's picture is TexSlot9, whose TexMod is the one that tiles / offsets it (INFERRED: the shader reads MatDecalOverlayTCMatrix)
        let dslot = if static_screen_pic(s).is_some() {
            "TexSlot9"
        } else {
            "TexSlot1"
        };
        for (k, slot) in [("d", dslot), ("n", "TexSlot2")] {
            if let Some((_, t)) = s.texmods.iter().find(|(sl, _)| sl == slot) {
                out.insert(k.into(), texmod_value(t));
            }
        }
        if out.is_empty() {
            None
        } else {
            Some(Value::Object(out))
        }
    }

    /// HardSurface %IRIDESCENCE: {t: gradient texture id, s: IridescenceStrength, u: ThicknessU, v: ThicknessV} or None.
    ///
    /// CONFIRMED (HardSurfacePS): the gradient is TexSlot10, the three parameters are PublicParams; the viewer applies the effect to
    /// the specular colour.  EMPIRICAL (Objects/Spaceships): 293 of 452 HardSurface %IRIDESCENCE sub-materials carry TexSlot10
    /// (`espr_irridescence_green_purple_diff`, `Vehicles_Irridescence_Gradiant__purple_blue` ...); the other 159 have no gradient in the
    /// layer files either (checked) and take the system default thinfilm.dds (INFERRED fallback, see below).  LayerBlend_V2 packs the
    /// same three values (2 ship sub-materials, no TexSlot10 either); the layered program draws it with the same formula (LayerBlendZPassPS GL20000, CONFIRMED).
    fn iridescence(&mut self, s: &Sub) -> Option<Value> {
        if !gen_has(&s.gen_mask, "IRIDESCENCE") {
            return None;
        }
        // a material without TexSlot10 gets the engine's default texture of slot type 10 (Iridescence), the system texture thinfilm.dds
        // (sc-45: GetDefaultTextureForSlotType case 10 -> the thinfilm global, CONFIRMED; that the loader falls back to it for a missing
        // slot is INFERRED from the function's shape, and 159 ship sub-materials have no gradient anywhere else)
        let g = s
            .texture("TexSlot10")
            .unwrap_or("Engine/EngineAssets/Textures/thinfilm");
        let t = self.texture(g, "");
        Some(
            json!({"t": t, "s": num_param(&s.params, "IridescenceStrength", 1.0), "u": num_param(&s.params, "IridescenceThicknessU", 1.0),
                    "v": num_param(&s.params, "IridescenceThicknessV", 1.0)}),
        )
    }

    /// Maps of a MeshDecal (hull panel lines, warning tape, screws).  Slots (CONFIRMED by the shader's
    /// resource set; the file-name suffixes agree on 6,797 sub-materials, EMPIRICAL): TexSlot2 SpecularTexture ('spec'), TexSlot3
    /// NormalTexture ('ddna', packed like the Illum one; its alpha companion is the gloss), TexSlot4 HeightTexture ('displ',
    /// %PARALLAX_OCCLUSION_MAPPING: the Illum ray march with PomDisplacement / PomHeightBias, uv shifted for every texture).  In the
    /// Gladius, Perseus and Cutlass .mtl files 50 of 184 sub-materials carry TexSlot1 diff + TexSlot3 ddna.  The decal is lit with
    /// its own normal map and alpha blended over the surface (MeshDecalPS writes a forward colour; there is no blend with the
    /// surface normal in the shader).  The specular colour is MatSpecColor times the map (used only when the map exists: a missing
    /// map's default is not known).
    fn decal_maps(&mut self, s: &Sub) -> Option<Value> {
        let mut out = Map::new();
        if let Some(n) = s.texture("TexSlot3").filter(|n| is_ddna(n)) {
            let v = self.texture(n, "ng");
            out.insert("norm".into(), json!(v));
        }
        if let Some(sp) = s.texture("TexSlot2").filter(|n| name_tail(n) == "spec") {
            let v = self.texture(sp, "");
            out.insert("spec".into(), json!(v));
        }
        let spec_ok = out.get("spec").and_then(Value::as_i64).unwrap_or(-1) >= 0;
        out.insert(
            "specColor".into(),
            if spec_ok {
                g4(&s.specular)
            } else {
                json!([0.04, 0.04, 0.04])
            },
        );
        insert_gloss(&mut out, s);
        let mut has_pom = false;
        if let Some(h) = s.texture("TexSlot4") {
            if gen_has(&s.gen_mask, "PARALLAX_OCCLUSION_MAPPING") {
                let hi = self.texture(h, "");
                if hi >= 0 {
                    out.insert("pom".into(), json!({"h": hi, "h2": -1, "disp": num_param(&s.params, "PomDisplacement", 0.025), "bias": num_param(&s.params, "PomHeightBias", 0.5)}));
                    has_pom = true;
                }
            }
        }
        let any = ["norm", "spec"]
            .iter()
            .any(|k| out.get(*k).and_then(Value::as_i64).unwrap_or(-1) >= 0)
            || has_pom;
        if any {
            Some(Value::Object(out))
        } else {
            None
        }
    }

    /// The generic block of a shader family the zone viewer draws through its own module (`FAMILY_SHADERS`): the file's own data, uninterpreted.
    /// `flags` = the StringGenMask tokens, `p` = the PublicParams (numbers where they parse, strings otherwise), `tex` = {TexSlotN: texture id} (a
    /// `ddna` file is registered as "ng": normal + gloss in one image, like the Illum normal map; everything else as plain colour; -1 = not in the
    /// archive), `tile` = the slots' TexMod tiling, plus the flat-colour fields the description does not carry elsewhere.
    fn family(&mut self, s: &Sub) -> Value {
        let flags: Vec<&str> = s.gen_mask.split('%').filter(|t| !t.is_empty()).collect();
        let mut p = Map::new();
        for (k, v) in &s.params {
            p.insert(
                k.clone(),
                v.trim()
                    .parse::<f64>()
                    .ok()
                    .filter(|x| x.is_finite())
                    .map_or_else(|| json!(v), |x| json!(x)),
            );
        }
        let mut tex = Map::new();
        for (slot, file) in &s.textures {
            if file.is_empty() || file.starts_with('$') {
                continue; // engine-bound placeholders ($RenderToTexture ...)
            }
            let id = self.texture(file, if is_ddna(file) { "ng" } else { "" });
            tex.insert(slot.clone(), json!(id));
        }
        let mut tile = Map::new();
        for (slot, (u, v)) in &s.tiles {
            tile.insert(slot.clone(), json!([u, v]));
        }
        let organic = s.shader == "Organic";
        let mut layers: Vec<Value> = Vec::new();
        for l in &s.layers {
            let mut o = json!({"name": l.name, "path": l.path, "sub": l.submtl, "tint": g4(&l.tint), "tiling": l.tiling, "gloss": l.gloss_mult, "hb": l.height_bias, "hs": l.height_scale});
            if organic && !l.path.is_empty() {
                if let Some(x) = self.organic_layer_file(l) {
                    // the layer textures also go under `L<n>.diff|ng|hgt|dt` in `tex`, where the viewer's texture request for a family finds them
                    let n = layers.len() + 1;
                    for nm in ["diff", "ng", "hgt"] {
                        tex.insert(format!("L{n}.{nm}"), x[nm].clone());
                    }
                    tex.insert(format!("L{n}.dt"), x["dt"]["t"].clone());
                    o.as_object_mut().expect("object").extend(x);
                }
            }
            layers.push(o);
        }
        // the mean colour of an Organic material's macro overlay map (TexSlot11), for a far surface
        let macro_mean = if organic {
            tex.get("TexSlot11")
                .and_then(Value::as_i64)
                .and_then(|id| self.texture_mean(id))
        } else {
            None
        };
        json!({"flags": flags, "p": p, "tex": tex, "tile": tile, "layers": layers, "mmean": macro_mean, "spec": g4(&s.specular), "shin": s.shininess, "glow": s.glow_amount.unwrap_or(s.glow), "glowk": glow_intensity(s)})
    }

    /// The mean colour (linear light, rounded) of the texture numbered `id` on a coarse mip; None for none or one that cannot be read. Read once a texture.
    fn texture_mean(&mut self, id: i64) -> Option<[f64; 3]> {
        if id < 0 {
            return None;
        }
        if let Some(m) = self.mean_idx.get(&id) {
            return *m;
        }
        let path = self
            .textures
            .get(id as usize)
            .and_then(|t| t.get("path"))
            .and_then(Value::as_str)
            .map(str::to_string);
        let mean = path
            .and_then(|p| textures::mean_colour(self.p4k, &p))
            .map(|m| m.map(|v| (v * MEAN_ROUND).round() / MEAN_ROUND));
        self.mean_idx.insert(id, mean);
        mean
    }

    /// The layer FILE of one `MatLayers` entry of an Organic material (the shader reads these through `Layer?_Diffuse`, `Layer?_Normal`, `Layer?_Height`,
    /// `Layer?_Detail`, OrganicZPassPS GL212 / GL1212): `diff` = TexSlot1, `ng` = TexSlot2 ddna (normal + gloss), `hgt` = TexSlot3 (`_displ`, red =
    /// the height of HEIGHT_BLEND), `dt` = TexSlot7 with DetailTiling and (DetailDiffuse, DetailBump, DetailGloss), `ltile` = LayerTiling, `lspec`
    /// / `lshin` / `ldiff` = the file's Specular, Shininess and Diffuse.  The slot numbers are EMPIRICAL (file-name suffixes of Materials/planets/layers).
    fn organic_layer_file(&mut self, l: &Layer) -> Option<Map<String, Value>> {
        if !self.lazy_textures {
            return None;
        }
        let f = self.layer_file(&l.path, &l.submtl)?;
        let mut o = Map::new();
        let slot = |me: &mut Self, name: &str, chan: &str| -> i64 {
            match f.texture(name) {
                Some(t) if !t.is_empty() && !t.starts_with('$') => me.texture(t, chan),
                _ => -1,
            }
        };
        let diff = slot(self, "TexSlot1", "");
        o.insert("diff".into(), json!(diff));
        if let Some(mean) = self.texture_mean(diff) {
            o.insert("lmean".into(), json!(mean));
        }
        let ng_chan = if f.texture("TexSlot2").is_some_and(is_ddna) {
            "ng"
        } else {
            ""
        };
        o.insert("ng".into(), json!(slot(self, "TexSlot2", ng_chan)));
        o.insert("hgt".into(), json!(slot(self, "TexSlot3", "")));
        let dt = slot(self, "TexSlot7", "");
        let fp = &f.params;
        o.insert("dt".into(), json!({"t": dt, "tile": num_param(fp, "DetailTiling", 1.0), "s": [num_param(fp, "DetailDiffuse", 0.0), num_param(fp, "DetailBump", 0.0), num_param(fp, "DetailGloss", 0.0)]}));
        o.insert("ltile".into(), json!(num_param(fp, "LayerTiling", 1.0)));
        o.insert("lspec".into(), g4(&f.specular));
        o.insert("lshin".into(), json!(f.shininess));
        o.insert("ldiff".into(), g4(&f.diffuse));
        Some(o)
    }

    /// Extra maps of an Illum material for the zone viewer: normal map (TexSlot2, 'ddna': BC5 normals), specular colour (TexSlot4)
    /// and gloss (the alpha companion file of the ddna).  EMPIRICAL from the file-name suffixes of the slots over 5,000 sampled
    /// materials: Illum TexSlot2 'ddna' (8,154 of 8,800), TexSlot4 'spec' (3,768 of 4,200); the engine's own slot table was not
    /// decoded.  Only Illum (the commonest shader) is covered so far.
    fn maps(&mut self, s: &Sub) -> Option<Value> {
        if self.lazy_textures && s.shader == "MeshDecal" {
            return self.decal_maps(s);
        }
        let organic = s.shader == "Organic" && self.lazy_textures;
        if !self.lazy_textures
            || (!organic && s.shader != "Illum" && shader_fx(&s.shader) != Some("illum"))
        {
            return None;
        }
        let mut out = Map::new();
        let (n, sp) = (s.texture("TexSlot2"), s.texture(spec_slot(&s.shader)));
        if let Some(n) = n.filter(|n| is_ddna(n)) {
            let v = self.texture(n, "ng"); // normal + gloss in one image
            out.insert("norm".into(), json!(v));
        }
        if let Some(sp) = sp.filter(|n| name_tail(n) == "spec") {
            let v = self.texture(sp, "");
            out.insert("spec".into(), json!(v));
        }
        insert_surface(&mut out, s);
        let (b2, dt, pm) = if organic {
            (None, None, None)
        } else {
            (self.blend_layer(s), self.detail(s), self.illum_pom(s))
        };
        if let Some(b) = b2 {
            out.insert("layer2".into(), b);
        }
        if let Some(d) = dt {
            out.insert("detail".into(), d);
        }
        if let Some(p) = pm {
            out.insert("pom".into(), p);
        }
        // A surface without a map keeps its own specular colour and gloss: the game reads them from the material all the same
        // (bare trims and painted metal drew as a dull plastic without them).
        Some(Value::Object(out))
    }

    /// Parallax occlusion mapping of an Illum material (%PARALLAX_OCCLUSION_MAPPING, 1,774 of 2,500 sampled POM sub-materials are
    /// Illum).  CONFIRMED (Illum pixel shader): the height field is the red channel of TexSlot8 (with
    /// BLENDLAYER mixed with TexSlot11 at uv * BlendLayer2Tiling by the blend weight); PomDisplacement is the uv shift per height
    /// unit, HeightBias (the Illum name of POMHeightBias) the height that does not move; the shifted uv replaces uv0 for every
    /// lookup.  The zone viewer does the ray march itself.
    fn illum_pom(&mut self, s: &Sub) -> Option<Value> {
        let t8 = s.texture("TexSlot8")?;
        if !gen_has(&s.gen_mask, "PARALLAX_OCCLUSION_MAPPING") {
            return None;
        }
        let h1 = self.texture(t8, "");
        if h1 < 0 {
            return None;
        }
        let h2 = match s.texture("TexSlot11") {
            Some(t) if gen_has(&s.gen_mask, "BLENDLAYER") => self.texture(t, ""),
            _ => -1,
        };
        Some(
            json!({"h": h1, "h2": h2, "disp": num_param(&s.params, "PomDisplacement", 0.025), "bias": num_param(&s.params, "HeightBias", 0.5)}),
        )
    }

    /// Detail maps of an Illum material with %DETAIL_MAPPING (2,865 of 6,000 sampled material files).  From the Illum pixel
    /// shader (CONFIRMED unless marked): TexSlot6 is the first layer's detail map, TexSlot13 the second layer's; a
    /// texel is read as (G, A, R, B) * 2 - 1 = (normal x, normal y, diffuse, gloss).  The layer's diffuse is multiplied by 1 +
    /// diffuse * DetailDiffuseScale (BlendDetailDiffuseScale for the second layer), its gloss by 1 + gloss * DetailGlossScale, and
    /// its normal is combined with xy * DetailBumpScale by reoriented normal mapping (evaluated in the zone viewer).  The uv is uv0 times
    /// DetailTiling, which is not a PublicParam: INFERRED to be (TileU, TileV) of slot 6's TexMod and (TileU, TileV) of slot 13's (1
    /// without a TexMod); the texmod offset and rotation are not applied.
    fn detail(&mut self, s: &Sub) -> Option<Value> {
        if !gen_has(&s.gen_mask, "DETAIL_MAPPING") {
            return None;
        }
        let p = &s.params;
        let tile = |slot: &str| {
            s.tiles
                .iter()
                .find(|(k, _)| k == slot)
                .map_or((1.0, 1.0), |(_, t)| *t)
        };
        let i1 = match s.texture("TexSlot6") {
            Some(t) => self.texture(t, ""),
            None => -1,
        };
        let i2 = match s.texture("TexSlot13") {
            Some(t) if gen_has(&s.gen_mask, "BLENDLAYER") => self.texture(t, ""),
            _ => -1,
        };
        if i1 < 0 && i2 < 0 {
            return None;
        }
        let (t6, t13) = (tile("TexSlot6"), tile("TexSlot13"));
        Some(
            json!({"t1": i1, "t2": i2, "tile": [t6.0, t6.1, t13.0, t13.1],
                    "s1": [num_param(p, "DetailDiffuseScale", 0.0), num_param(p, "DetailBumpScale", 0.0), num_param(p, "DetailGlossScale", 0.0)],
                    "s2": [num_param(p, "BlendDetailDiffuseScale", 0.0), num_param(p, "BlendDetailBumpScale", 0.0), num_param(p, "BlendDetailGlossScale", 0.0)]}),
        )
    }

    /// The second layer of an Illum material with %BLENDLAYER (3,957 of 6,000 sampled material files have sub-materials with it).
    /// EMPIRICAL (file-name suffixes and parameter names, every one of them present on all 3,957): TexSlot9 second diffuse,
    /// TexSlot3 second ddna, TexSlot10 second specular, TexSlot12 blend mask; PublicParams BlendLayer2DiffuseColor / SpecularColor
    /// / Glossiness (0..255) / Tiling, BlendMaskTiling, BlendFactor, BlendFalloff.  The blend rule itself is evaluated in the viewer
    /// and is INFERRED, not confirmed.
    fn blend_layer(&mut self, s: &Sub) -> Option<Value> {
        if !gen_has(&s.gen_mask, "BLENDLAYER") {
            return None;
        }
        let p = &s.params;
        let (mask, d2) = (s.texture("TexSlot12")?, s.texture("TexSlot9")?);
        let (n2, sp2) = (s.texture("TexSlot3"), s.texture("TexSlot10"));
        let is_n = n2.is_some_and(is_ddna);
        let mask_i = self.texture(mask, "");
        let tex_i = self.texture(d2, "");
        let ng = if is_n {
            self.texture(n2.unwrap(), "ng")
        } else {
            -1
        };
        let spec = match sp2 {
            Some(t) => self.texture(t, ""),
            None => -1,
        };
        Some(json!({"mask": mask_i, "tex": tex_i, "ng": ng, "spec": spec,
                    "color": g4(&vec3(p, "BlendLayer2DiffuseColor").unwrap_or([1.0; 3])),
                    "specColor": g4(&vec3(p, "BlendLayer2SpecularColor").unwrap_or([0.04; 3])),
                    "gloss": rnd((num_param(p, "BlendLayer2Glossiness", 128.0) / 255.0).min(1.0), 3),
                    "tiling": num_param(p, "BlendLayer2Tiling", 1.0), "mtiling": num_param(p, "BlendMaskTiling", 1.0),
                    "factor": num_param(p, "BlendFactor", 1.0), "falloff": num_param(p, "BlendFalloff", 1.0)}))
    }

    /// The rest of the projected-decal pixel shader's inputs (decals.md 6.2 / 6.3, CONFIRMED names = the PS cbuffer members): the three output weights
    /// `cb` ColorBlendFactor / `nb` NormalBlendFactor / `gb` GlossySpecularBlendFactor, the blend modes `am` / `nm` / `sm`, the cull masks `ic` IndoorCull / `ot`
    /// ObjectTypeCullMask, `dt` / `nt` = MatDiffuseTCMatrix / MatNormalTCMatrix tile + offset ([tileU, tileV, offU, offV]; no rotation in the PS), and the maps:
    /// `norm` TexSlot2 (packed normal + gloss, the Illum 'ng' form: its alpha companion is the SmoothnessMap), `spec` TexSlot4.  The defaults of an unset factor are
    /// the shader's cbuffer defaults, which are runtime data (UNKNOWN): 1 for the three factors (EMPIRICAL: ColorBlendFactor is 1 in 432 of 496 files), 0 for modes and masks.
    fn projected_decal_params(&mut self, s: &Sub, dj: &mut Value) {
        let p = &s.params;
        for (k, name, d) in [
            ("cb", "ColorBlendFactor", 1.0),
            ("nb", "NormalBlendFactor", 1.0),
            ("gb", "GlossySpecularBlendFactor", 1.0),
            ("am", "AlbedoBlendMode", 0.0),
            ("nm", "NormalBlendMode", 0.0),
            ("sm", "SpecGlossBlendMode", 0.0),
            ("ic", "IndoorCull", 0.0),
            ("ot", "ObjectTypeCullMask", 0.0),
        ] {
            dj[k] = json!(num_param(p, name, d));
        }
        let tc = |slot: &str| -> Value {
            let t = s.texmods.iter().find(|(sl, _)| sl == slot).map(|(_, t)| t);
            let (tile, off) = t.map_or(((1.0, 1.0), (0.0, 0.0)), |t| {
                (t.tile.unwrap_or((1.0, 1.0)), t.off.unwrap_or((0.0, 0.0)))
            });
            json!([tile.0, tile.1, off.0, off.1])
        };
        dj["sc"] = g4(&s.specular); // MatSpecColor.rgb (gamma-encoded like every material colour of the feed)
        if s.shininess > 0.0 {
            dj["gl"] = json!(rnd(s.shininess / SHININESS_MAX, 4)); // MatSpecColor.w, which the normal map's smoothness multiplies
        }
        dj["dt"] = tc("TexSlot1");
        dj["nt"] = tc("TexSlot2");
        if self.lazy_textures {
            if let Some(n) = s.texture("TexSlot2").filter(|n| is_ddna(n)) {
                let v = self.texture(n, "ng");
                dj["norm"] = json!(v);
            }
            if let Some(n) = s.texture("TexSlot4").filter(|n| name_tail(n) == "spec") {
                let v = self.texture(n, "");
                dj["spec"] = json!(v);
            }
            // %PARALLAX_OCCLUSION_MAPPING: the height map (TexSlot8) and the march's displacement and fixed height
            if let Some(h) = s
                .texture("TexSlot8")
                .filter(|_| gen_has(&s.gen_mask, "PARALLAX_OCCLUSION_MAPPING"))
            {
                dj["h"] = json!(self.texture(h, ""));
                dj["disp"] = json!(num_param(&s.params, "PomDisplacement", 0.025));
                dj["bias"] = json!(num_param(&s.params, "PomHeightBias", 0.5));
            }
        }
    }

    /// The inputs of the projected water decal (ProjectedWaterDecalPS): the sediment (TexSlot1) left in the water and how often it and
    /// the water's normal map (TexSlot2) repeat over the box, the water's gloss, and how flat standing water lies.  The flow of the
    /// FLOW_MAP permutations and the simulated ripples are not exported.
    fn water_decal_params(&mut self, s: &Sub, dj: &mut Value) {
        let p = &s.params;
        dj["water"] = json!([
            num_param(p, "SedimentAmount", 0.0),
            num_param(p, "SedimentAngleFadeThreshold", 0.0),
            num_param(p, "NormalIntensity", 1.0),
            num_param(p, "StandingWaterAmount", 0.0),
        ]);
        let tile = |k: &str, alt: &str| num_param(p, k, num_param(p, alt, 1.0));
        let (sediment, normal) = (tile("SedimentTiling", "SedimentTiling"), tile("NormalTiling", "NormalTiling0"));
        dj["dt"] = json!([sediment, sediment, 0.0, 0.0]);
        dj["nt"] = json!([normal, normal, 0.0, 0.0]);
        if s.shininess > 0.0 {
            dj["gl"] = json!(rnd(s.shininess / SHININESS_MAX, 4));
        }
        if self.lazy_textures {
            if let Some(n) = s.texture("TexSlot2") {
                let v = self.texture(n, if is_ddna(n) { "ng" } else { "" });
                dj["norm"] = json!(v);
            }
        }
    }

    /// Mesh decals.  Two shaders draw them, both forward alpha-blended geometry lying on the surface it decorates (a clip-space z
    /// bias):
    ///
    /// * `Shader="MeshDecal"` (k=1).  MeshDecalPS (CONFIRMED): a = diffuse.a [* COLOR0.a with
    ///   VERTCOLORS]; with AlphaGlowCutoff c != 0: opacity = clamp(a / c) and glow mask = clamp((a - c) / (1 - c)), else both = a;
    ///   opacity = clamp(pow(clamp(opacity * DecalAlphaMultiplier), DecalFalloff)); output alpha = opacity * MatDifColor.a^2 *
    ///   instance opacity (MatDifColor.a, here the material Opacity, enters twice), NOT premultiplied (SRC_ALPHA /
    ///   ONE_MINUS_SRC_ALPHA; the engine's blend state itself was not decoded: INFERRED); emission = diffuse * glow mask [* COLOR0.g
    ///   with VERTDATA] * (MatEmissiveColor.a + glow from the instance).
    /// * Illum with `%DECAL` (k=0; EMPIRICAL: 13,951 sub-materials, e.g. lowtech 'pom_decals', the Mole 'decals').
    ///   IllumDecalPS (CONFIRMED): alpha = clamp(pow(diffuse.a * DecalOpacityMap.r *
    ///   DecalAlphaMult, DecalFalloff)) * instance opacity * MatDifColor.a [* COLOR0.a with VERTCOLORS]; the map is TexSlot12 (`op`;
    ///   only 460 of 7,577 %DECAL_OPACITY_MAP materials name one, the others take 1: the engine's default for an empty slot is
    ///   unknown); NO alpha test (only the %USE_DAMAGE_MAP permutations kill, on the damage threshold); the glow factor is
    ///   clamp((alpha - AlphaGlowCutoff) / (1 - AlphaGlowCutoff)) and the emission albedo * factor * MatEmissiveColor.a.
    ///
    /// `glow` = MatEmissiveColor.a (CONFIRMED against the engine's material loader): (20 g)^2 with g = GlowAmount * 0.1 when the material has GlowAmount, else the raw `Glow` attribute (GlowAmount 1
    /// -> 4, Glow 1 -> 400).  The .mtl Emissive rgb is copied into MatEmissiveColor.rgb but neither decal shader reads it: the glow
    /// colour is the diffuse.  The viewers tone-map the HDR value.
    ///
    /// MeshDecal only (MeshDecalPS, CONFIRMED): `tm` = ETintModeType (palette index rule: 0 untinted, 1..3 entry, 4 entry 3 or COLOR0.b with VERTDATA, 5 / 6 uv tile cells), `tmt` =
    /// TintModeTexture (TexSlot6: r = diffuse tint amount, g = specular tint amount, b = darkening of negative cells; an empty slot
    /// is white), `wear` = {base: WearBlendBase, falloff: WearBlendFalloff, tile: WearTiling} with `bl` = BlendTexture
    /// (TexSlot5): the decal alpha is multiplied by the wear mask (1 with no wear: 2,978 of 3,002 sampled ship MeshDecals
    /// have WearBlendBase 0); `vdata` = %VERTDATA (COLOR0 is data).
    ///
    /// %DISABLE_ALPHA_BLEND only changes the CPU-side blend state (the instruction streams are identical); the viewer draws
    /// such a decal in the opaque pass and drops its fully transparent texels (INFERRED stand-in for the unknown state).  `v` is the
    /// variant key a decal census counts.  `nobase`: a MeshDecal with %STENCIL_MAP and no diffuse map or texture has no base
    /// layer (INFERRED alpha 0), only its stencil (the palette's decal texture, see `stencil`) can show.  Not drawn: the POM
    /// permutations' wear mix toward the WearDiffuse / WearSpecular textures (slots not decoded), StencilBreakup / edge wear of
    /// MeshDecal stencils, instance glow.
    fn mesh_decal(&mut self, s: &Sub) -> Option<Value> {
        let mesh = s.shader == "MeshDecal";
        if !mesh && !gen_has(&s.gen_mask, "DECAL") {
            return None;
        }
        let p = &s.params;
        let num = |keys: &[&str], default: f64| -> f64 {
            keys.iter()
                .find_map(|k| param(p, k).and_then(float_text))
                .unwrap_or(default)
        };
        let mut out = Map::new();
        out.insert(
            "mult".into(),
            json!(num(&["DecalAlphaMultiplier", "DecalAlphaMult"], 1.0)),
        );
        out.insert("falloff".into(), json!(num(&["DecalFalloff"], 1.0)));
        out.insert("cut".into(), json!(num(&["AlphaGlowCutoff"], 0.0)));
        // DecalDiffuseOpacity multiplies the diffuse alpha of the GBuffer blend (decals.md 3.2 item 7, CONFIRMED; 1 when unset)
        out.insert("ddo".into(), json!(num(&["DecalDiffuseOpacity"], 1.0)));
        out.insert(
            "blend".into(),
            json!(!gen_has(&s.gen_mask, "DISABLE_ALPHA_BLEND")),
        );
        out.insert("k".into(), json!(if mesh { 1 } else { 0 }));
        out.insert("v".into(), json!(decal_variant(&s.shader, &s.gen_mask)));
        insert_cavity(&mut out, s);
        let mut ga = s.glow_amount;
        if ga.is_none() && param(p, "GlowAmount").is_some() {
            ga = Some(num(&["GlowAmount"], 0.0));
        }
        let g = match ga {
            Some(ga) => ga * 0.1,
            None => s.glow,
        };
        if g > 0.0 {
            out.insert("glow".into(), json!(rnd((20.0 * g).powi(2), 4)));
        }
        if mesh
            && gen_has(&s.gen_mask, "STENCIL_MAP")
            && s.diffuse_tex.is_none()
            && !gen_has(&s.gen_mask, "DIFFUSE_MAP")
        {
            out.insert("nobase".into(), json!(true));
        }
        if mesh {
            let tm = num(&["ETintModeType"], 0.0) as i64;
            if tm != 0 {
                out.insert("tm".into(), json!(tm));
            }
            if gen_has(&s.gen_mask, "VERTDATA") {
                out.insert("vdata".into(), json!(true));
            }
            let base = num(&["WearBlendBase"], 0.0);
            out.insert("wear".into(), json!({"base": base, "falloff": num(&["WearBlendFalloff"], 1.0), "tile": num(&["WearTiling"], 1.0)}));
            if self.lazy_textures {
                if let Some(b) = s.texture("TexSlot5") {
                    let v = self.texture(b, "");
                    out.insert("bl".into(), json!(v));
                }
                if let (true, Some(t)) = (tm != 0, s.texture("TexSlot6")) {
                    let v = self.texture(t, "");
                    out.insert("tmt".into(), json!(v));
                }
            }
        } else if gen_has(&s.gen_mask, "DECAL_OPACITY_MAP") && self.lazy_textures {
            if let Some(o) = s.texture("TexSlot12") {
                let v = self.texture(o, "");
                out.insert("op".into(), json!(v));
            }
        }
        Some(Value::Object(out))
    }

    /// %STENCIL_MAP of a MeshDecal (1,893 sub-materials: ship branding, numbers and registration marks, EMPIRICAL).
    /// CONFIRMED (the HardSurface stencil function, shared by MeshDecalPS): the stencil map (TexSlot7) is read at
    /// uv * StencilTiling; each of its three channels is thresholded at 0.5 (anti-aliased by fwidth) into exclusive weights r, g, b
    /// (g only where r is off, ...) times StencilOpacity; the colour of channel i is StencilDiffuseColor / 2 / 3
    /// (StencilTintOverride 0), the palette's entry tints (1) or the palette's decalColorR / G / B (2); total = the sum of the
    /// weights and the output alpha is alpha * (1 - total) + total.  `$TintPaletteDecal` in TexSlot7 means the map is the palette's
    /// own decalTexture (916 of 2,423 palettes have one: ship logos); the viewer takes it from the palette JSON.
    /// The colour joins the diffuse as diffuse * (1 - total) + sum(weight * colour), and the output stays non-premultiplied.  The
    /// colour is first varied by the breakup map TexSlot8 (`br`, at StencilBreakupTiling `btile`): times 1 + (breakup.r * 2 - 1) *
    /// StencilDiffuseBreakup `brk` (CONFIRMED, MeshDecalPS GL100 and GL300).  A %STENCIL_AS_STICKER `sticker` also has a specular
    /// colour per channel (`spec`, linear) and a gloss of its own (`gloss`, varied by breakup.g * StencilGlossBreakup `gb`); a paint
    /// keeps the material's (CONFIRMED, the same shaders).  The edge wear (nothing without wear) and the StencilGlowAmt glow mix are
    /// not drawn.  None without the flag.
    fn stencil(&mut self, s: &Sub) -> Option<Value> {
        if !gen_has(&s.gen_mask, "STENCIL_MAP") {
            return None;
        }
        let p = &s.params;
        let col = |k: &str| -> Value { vec3(p, k).map_or(json!([1.0, 1.0, 1.0]), |v| g4(&v)) };
        let src = s.texture("TexSlot7").unwrap_or("");
        let pal = src.to_lowercase().starts_with("$tintpalettedecal");
        let tid = if pal || src.is_empty() {
            -1
        } else {
            self.texture(src, "")
        };
        if !pal && tid < 0 {
            return None;
        }
        let br = s.texture("TexSlot8").map_or(-1, |t| self.texture(t, ""));
        let spec = |k: &str| g4(&vec3(p, k).unwrap_or([0.04; 3]));
        Some(
            json!({"pal": pal, "tex": tid, "tile": num_param(p, "StencilTiling", 1.0), "op": num_param(p, "StencilOpacity", 1.0),
                    "tint": num_param(p, "StencilTintOverride", 0.0) as i64,
                    "col": [col("StencilDiffuseColor"), col("StencilDiffuseColor2"), col("StencilDiffuseColor3")],
                    "br": br, "btile": num_param(p, "StencilBreakupTiling", 1.0), "brk": num_param(p, "StencilDiffuseBreakup", 0.0),
                    "sticker": gen_has(&s.gen_mask, "STENCIL_AS_STICKER"),
                    "spec": [spec("StencilSpecularColor"), spec("StencilSpecularColor2"), spec("StencilSpecularColor3")],
                    "gloss": num_param(p, "StencilGlossiness", 0.5), "gb": num_param(p, "StencilGlossBreakup", 0.0)}),
        )
    }

    /// %STENCIL_MAP of a HardSurface material (ship names, numbers, hazard marks, painted patterns).  CONFIRMED (HardSurfaceZPassPS,
    /// with and without %STENCIL_AS_STICKER): the map TexSlot7 (`t`) at uv * StencilTiling (`tile`), the second uvs with
    /// UseUV2ForStencil (`uv2`); its channels are thresholded into exclusive weights (see `stencil`) times a coverage from the wear
    /// amount and the breakup map TexSlot8 (`br`, at StencilBreakupTiling `btile`), times StencilOpacity `op`.  The colour
    /// sum(weight * colour) * (1 + (breakup.r * 2 - 1) * StencilDiffuseBreakup `brk`) replaces that share of the diffuse of every
    /// layer but the wear's.  A sticker (`sticker`) has its own specular colours `spec` and gloss `gloss` (broken up by
    /// breakup.g, `gb`), and wears at its edges: TexSlot9 (`ew`, at StencilEdgeWearTiling `etile`) by StencilEdgeWearStrength `ews`.
    /// `tint`, `pal`, `col` as in `stencil`.  The slots are EMPIRICAL (file names).  None without the flag or without a map.
    fn hs_stencil(&mut self, s: &Sub) -> Option<Value> {
        if !self.lazy_textures {
            return None;
        }
        let mut st = self.stencil(s)?;
        let p = &s.params;
        let sticker = gen_has(&s.gen_mask, "STENCIL_AS_STICKER");
        st["t"] = st["tex"].take();
        let ew = s.texture("TexSlot9").filter(|_| sticker);
        st["ew"] = json!(ew.map_or(-1, |t| self.texture(t, "")));
        for (key, name, default) in [
            ("etile", "StencilEdgeWearTiling", 1.0),
            ("ews", "StencilEdgeWearStrength", 0.0),
        ] {
            st[key] = json!(num_param(p, name, default));
        }
        st["uv2"] = json!(num_param(p, "UseUV2ForStencil", 0.0) != 0.0);
        if let Some(o) = st.as_object_mut() {
            o.remove("tex");
        }
        Some(st)
    }

    /// HardSurface %MACRO_EMISSIVE_MAP: {t: TexSlot14 texture id, tile: EmissiveTiling} or None.
    ///
    /// EMPIRICAL: TexSlot14 exists exactly when %MACRO_EMISSIVE_MAP (9,840 sampled HardSurface sub-materials, see `layered`); its
    /// files are glow masks ('_glow', '_lse', 'thruster_glow_lse_diff': bright where the surface lights up, black elsewhere) and
    /// every such material carries EmissiveTiling (and FarGlow* distances).  The pixel shader's resource is named MacroEmissiveMap
    /// (CONFIRMED).  CONFIRMED: the colour is EmissiveArrayMap * EmissiveMap * MatEmissiveColor.rgb times (instanceGlow *
    /// GlowFactor + MatEmissiveColor.a), times vertex green with %VERTCOLORS; the intensity and far-glow ramp are in `emission`,
    /// the map is sampled at uv * EmissiveTiling (INFERRED).  EmissiveArrayMap is not drawn (no slot known).
    fn macro_emissive(&mut self, s: &Sub) -> Option<Value> {
        let src = s.texture("TexSlot14")?;
        if !gen_has(&s.gen_mask, "MACRO_EMISSIVE_MAP") || !self.lazy_textures {
            return None;
        }
        let ti = self.texture(src, "");
        if ti < 0 {
            return None;
        }
        let tile = por(&s.params, "EmissiveTiling", 1.0).unwrap_or(1.0);
        Some(json!({"t": ti, "tile": tile}))
    }

    /// A HardSurface sub-material with NO <MatLayers> but a driven macro emissive map (`Glow_Thrusters` of drak_int_master_01: a
    /// thruster glow strip that carries only TexSlot14 + Emissive + Glow): drawn as the layered program with ONE default layer and
    /// the macro emissive map (`em`), or None.
    ///
    /// EMPIRICAL (all 2,591 Objects/Spaceships .mtl files): 111 HardSurface / LayerBlend_V2 sub-materials have no layers; 78 have no
    /// texture at all, 13 more only an unused map (the MOLE paint tile, a quantum-drive hue map) and exactly ONE (`Glow_Thrusters`:
    /// Emissive 0.095,0.023,0.004, Glow 1, %MACRO_EMISSIVE_MAP, Opacity 1) is an emitter.  The others have no emission and no
    /// texture and stay on the plain program (which draws MatDifColor, the same as the default layer below).  CONFIRMED: a
    /// layerless LayerBlend uses the default SMaterialLayer (diffuse tint white x MatDifColor, specular 0, gloss 0, texture ids 0),
    /// NOT black; what it shows depends on texture-library slot 0 (unchecked, so the viewer uses a plain colour).  The layerless
    /// powr_just_s03_pl01/02/03 'screen' sub-materials have Glow 0 and Emissive 0: they emit nothing and draw as the default layer.
    /// HardSurface layerless (119 of 23,770): the builder was not traced, the same default layer is INFERRED.  This replaces the
    /// earlier INFERRED 'black base'.
    fn layerless_glow(&mut self, s: &Sub) -> Option<Value> {
        let em = emission(s);
        if s.shader != "HardSurface"
            || !self.lazy_textures
            || em.as_ref().is_none_or(|e| e.kind != 'm')
        {
            return None;
        }
        let macro_ = self.macro_emissive(s)?;
        let base = json!({"tint": g4(&s.diffuse), "tiling": 1.0, "pal": 0, "pd": 0, "ps": 0, "tex": -1, "ng": -1, "spec": [0.0, 0.0, 0.0], "gloss": 0.0});
        Some(
            json!({"layers": [base, null, null, null], "blend": -1, "btile": 1.0, "hal": -1, "norm": -1, "rot": false, "wear": null, "hs": true, "mtile": 1.0,
                    "vcol": gen_has(&s.gen_mask, "VERTCOLORS"), "pom": null, "em": macro_}),
        )
    }

    /// Specular and detail maps of a HardSurface material's Primary layer file `f` (a Shader="Layer" sub-material), as extra keys
    /// of its layer description: `sm` = specular map id, `dt` = {t: detail map id, tile: DetailTiling, s: [DetailDiffuse,
    /// DetailBump, DetailGloss]}.  Empty when neither applies.
    ///
    /// Slots, EMPIRICAL (3,000 random layer .mtl files, file-name suffixes): TexSlot6 'spec' (292; TexSlot6 is 'diff' twice),
    /// TexSlot7 'detail' / 'udm' / 'tdm' (~370), with the PublicParams DetailTiling / DetailDiffuse / DetailBump / DetailGloss on
    /// the same files.  Gating, INFERRED from the permutation token names: the owner needs %USE_SPECULAR_MAPS for the specular map
    /// and %USE_DETAIL_MAPS for the detail map (on the Ironclad 2.2 M of 12.4 M triangles with a layer spec map lack the first
    /// token: those stay on the layer's Specular colour).  The specular colour is the layer Specular times the map (INFERRED: 104 of
    /// 150 sampled layers with a map have Specular 1.0, so the map is the F0 colour).  The detail map is applied as in the
    /// HardSurface pixel shader of the USE_DETAIL_MAPS build (CONFIRMED): a texel is (G, A, R, B) = bump x, bump y, diffuse,
    /// gloss; it is sampled at uv0 * the LOW half of the packed Tiling_DetailTiling (the layer file's DetailTiling; the HIGH
    /// half, LayerTiling * UVTiling, serves the other maps; which value the CPU packs into the low half is INFERRED); diffuse *=
    /// 1 + d * DetailDiffuse, gloss *= 1 + d * DetailGloss, the bump xy * DetailBump is reoriented onto the Primary normal (each
    /// scale is a byte of the packed layer, so 0 to 1).
    fn hs_layer_maps(&mut self, s: &Sub, f: Option<&Sub>) -> Map<String, Value> {
        let mut out = Map::new();
        let Some(f) = f else { return out };
        if !self.lazy_textures {
            return out;
        }
        let fp = &f.params;
        // (not "sm": that is the layer's shading model)
        if let Some(sp) = f.texture("TexSlot6") {
            if gen_has(&s.gen_mask, "USE_SPECULAR_MAPS") {
                let si = self.texture(sp, "");
                if si >= 0 {
                    out.insert("sp".into(), json!(si));
                }
            }
        }
        if let Some(dt) = f.texture("TexSlot7") {
            if gen_has(&s.gen_mask, "USE_DETAIL_MAPS") {
                let di = self.texture(dt, "");
                if di >= 0 {
                    out.insert(
                        "dt".into(),
                        json!({"t": di, "tile": num_param(fp, "DetailTiling", 1.0),
                               "s": [num_param(fp, "DetailDiffuse", 0.0), num_param(fp, "DetailBump", 0.0), num_param(fp, "DetailGloss", 0.0)]}),
                    );
                }
            }
        }
        out
    }

    /// Sub-material of a layer .mtl (the named sub-material, else the first), or None.
    fn layer_file(&mut self, path: &str, submtl: &str) -> Option<SubMaterial> {
        let p = path.replace('\\', "/");
        let stem = if p.to_lowercase().ends_with(".mtl") {
            p[..p.len() - 4].to_string()
        } else {
            p
        };
        let subs = self.load_mtl(&stem)?;
        if subs.is_empty() {
            return None;
        }
        Some(
            subs.iter()
                .find(|x| !submtl.is_empty() && x.name == submtl)
                .unwrap_or(&subs[0])
                .clone(),
        )
    }

    /// Description of one layer entry (a base or a wear layer) of a layered material, or None.
    fn layer_entry(&mut self, s: &Sub, l: Option<&Layer>) -> Option<Value> {
        let l = l?;
        if l.path.is_empty() {
            return None;
        }
        let f = self.layer_file(&l.path, &l.submtl);
        let empty: Vec<(String, String)> = vec![];
        let fp = f.as_ref().map_or(&empty, |f| &f.params);
        let (tiling, mode) = match (por(fp, "LayerTiling", 1.0), por(fp, "TintMode", 0.0)) {
            (Ok(t), Ok(m)) if m.is_finite() => (t * l.tiling, m as i64),
            _ => (l.tiling, 0),
        };
        let tint = layer_diffuse(
            mode,
            l.tint,
            f.as_ref().map_or([1.0; 3], |f| f.diffuse),
            s.diffuse,
        );
        let tex = f
            .as_ref()
            .and_then(|f| f.texture("TexSlot1"))
            .map(str::to_string);
        let nrm = f
            .as_ref()
            .and_then(|f| f.texture("TexSlot2"))
            .map(str::to_string);
        let ng = match &nrm {
            Some(n) if is_ddna(n) => self.texture(n, "ng"),
            _ => -1,
        };
        // EMPIRICAL guess: the layer's glossiness is its material Shininess / 255 (the layer files carry Shininess 160 and no
        // Glossiness attribute), multiplied by the entry's GlossMult (CONFIRMED)
        let gloss = match &f {
            Some(f) if f.shininess != 0.0 => f.shininess / SHININESS_MAX,
            _ => 0.5,
        } * l.gloss_mult;
        // PaletteTint (0..3): which palette entry tints the layer (CONFIRMED).  Whether the diffuse and / or the specular is tinted
        // follows the layer's TintMode, which is INFERRED (0 = both, 1 = diffuse, 2 = specular); `layer_specular` does the same
        // for the layer entry's own TintColor
        let tex_i = match &tex {
            Some(t) => self.texture(t, ""),
            None => -1,
        };
        Some(
            json!({"tint": g4(&tint), "tiling": rnd(tiling, 4), "pal": l.palette_tint,
                    "pd": if mode == 0 || mode == 1 { 1 } else { 0 }, "ps": if mode == 0 || mode == 2 { 1 } else { 0 },
                    "tex": tex_i, "ng": ng,
                    // how this layer wears where it is the base one: the falloff and the shading model of its wear mask (a byte each in the game's layer definition)
                    "fo": cl(num_param(fp, "WearDirtBlendFalloff", 1.0), 0.0, 1.0), "sm": num_param(fp, "ShadingModel", 0.0) as i64,
                    "spec": f.as_ref().map_or(json!([0.04, 0.04, 0.04]), |f| g4(&layer_specular(mode, l.tint, f.specular))),
                    "gloss": rnd(gloss.min(1.0), 3)}),
        )
    }

    /// Description of a LayerBlend_V2 / HardSurface material for the zone viewer, or None.
    ///
    /// What the viewer evaluates (from the shader SPIR-V in the shader cache pak; C = confirmed there, I = inferred):
    ///   * LayerBlend_V2: BlendMap (TexSlot12, sampled at UV0 * BlendMapTiling) gives hierarchical weights L1 = r, L2 = g(1-r), L3 =
    ///     b(1-r)(1-g), L4 = (1-r)(1-g)(1-b) (C); without a blend map only layer 1 (I).  Wear layers are left out: with no wear
    ///     state the wear weight is 0 (C).  TexSlot13 is HueAoLumMap (C): .y ambient occlusion and .z luminance (colour *= 0.8 + 0.4
    ///     z) are applied, .x (hue LUT) is not.
    ///   * HardSurface: with no wear amount the Primary layer alone shows (C).
    ///   * layer UV = UV0 * (layer file LayerTiling * material UVTiling) (C), (u, v) -> (v, -u) when RotateLayerUVs.
    ///   * TintMode 0 and 1: diffuse = TintColor * layer Diffuse * texture; 2 and above: untinted diffuse (C).  PaletteTint needs
    ///     an entity tint palette, which a bare model does not have: ignored (C).
    ///   * TexSlot3 is the normal map (DDNA); its tangent frame is derived in the viewer from UV derivatives and the green-channel
    ///     direction is a guess (I).
    ///
    /// Also evaluated now: per-layer normal maps (layer TexSlot2) and gloss (its alpha companion), the layer's Specular colour, the
    /// owner material's Diffuse as a multiplier on each layer's diffuse (C).
    /// Wear: WearLayer1..4 (their own TintColor / tiling / diffuse) and the wear map (TexSlot11) are sent; the viewer blends them in
    /// by a global wear amount (default 0).  The shader: base weight w(1-wf), wear weight w*wf, wf from the wear map's red channel, the
    /// instance wear amount and the layer's falloff; the viewer's wf = wear * (1 - wm^3) is an APPROXIMATION of that.  Not
    /// evaluated: dirt (per-object state), iridescence.
    /// Wear amount per shader (CONFIRMED in the SPIR-V of Engine/ShaderCache_Vulkan.pak): LayerBlend_V2 amount =
    /// clamp(instance wear byte 0 / 255) ONLY: no WearBlendBase, no vertex term, the mask is WearMap.r, wear 0 gives mask exactly 1
    /// for any blend value; %WEAR_DIRT_AO_VERTEX (GL 0x10000, TEXCOORD7 =
    /// COLOR0.rgb) does not change the wear: red squared times 0.95 comes off the dirt, green off the snow, blue multiplies the
    /// occlusion (`vao`); vertex alpha = 255 - sub-material index (min 32), with DECALS the rgb is a packed UV. The LayerBlend wear
    /// dict carries no `base`.  HardSurface amount = clamp(max(WearBlendBase,
    /// instance wear) - 0.95 * COLOR0.a [VERTCOLORS]); instance wear = byte 0 of instance dword 2 / 255 (+ byte 2 *
    /// DamagePerObjectWear with USE_DAMAGE_MAP: not modelled).  With no WearMap and wear > 0 the mask depends on the engine's
    /// default texture: INFERRED white (mask 1, the material never wears), the viewer still uses wm = 0.5 there (unchanged, no
    /// survey evidence).  A placed piece's instance wear is what its container files for it (`socpak::Entity::wear`, sent per instance);
    /// an item's default wear is its own (`itemwear`).  HardSurface has no DirtColor member: dirt colour comes only from the
    /// per-instance dirtColor, which the viewer does not have, so dirt stays off.
    /// Palette tints apply to each layer (base AND wear) with that layer's own PaletteTint (C: one LayerDefinition per
    /// mtl layer, so a wear layer has its own palette index and flags).
    pub fn layered(&mut self, s: &Sub) -> Option<Value> {
        let shader = s.shader.as_str();
        if shader != "LayerBlend_V2" && shader != "HardSurface" {
            return None;
        }
        if s.layers.is_empty() {
            return self.layerless_glow(s);
        }
        let lb = shader == "LayerBlend_V2";
        let names: &[&str] = if lb {
            &["BaseLayer1", "BaseLayer2", "BaseLayer3", "BaseLayer4"]
        } else {
            &["Primary"]
        };
        let mut by_name: HashMap<&str, &Layer> = HashMap::new();
        for l in &s.layers {
            by_name.insert(l.name.as_str(), l);
        }
        let p = &s.params;
        let rot = matches!(param(p, "RotateLayerUVs"), Some("1") | Some("true"));

        let mut layers: Vec<Value> = vec![];
        for nm in names {
            layers.push(
                self.layer_entry(s, by_name.get(nm).copied())
                    .unwrap_or(Value::Null),
            );
        }
        // the Primary layer brings its detail and specular maps (the Secondary's: `hs_secondary`)
        if !lb && !layers[0].is_null() {
            let prim = by_name["Primary"];
            let pf = self.layer_file(&prim.path, &prim.submtl);
            let extra = self.hs_layer_maps(s, pf.as_ref());
            if let Value::Object(m) = &mut layers[0] {
                m.extend(extra);
            }
        }
        let mut wear = Value::Null;
        if lb {
            let mut wl = vec![];
            for k in 1..=4 {
                wl.push(
                    self.layer_entry(s, by_name.get(format!("WearLayer{}", k).as_str()).copied())
                        .unwrap_or(Value::Null),
                );
            }
            if wl.iter().any(|w| !w.is_null()) {
                let wm = match s.texture("TexSlot11") {
                    Some(t) => self.texture(t, ""),
                    None => -1,
                };
                wear = json!({"map": wm, "layers": wl});
            }
        } else {
            // HardSurface Primary <-> Wear (HardSurface pixel shader, C): wearAmount = max(WearBlendBase, instance wear) - 0.95
            // * vertex colour alpha; the Primary layer weighs 1 - wf and the Wear layer wf.  Not evaluated: the falloff /
            // ShadingModel remap of wf and the Primary layer's blend map as a mask (the layer file slot is unresolved), so the
            // viewer uses wf = wearAmount, and only above a wear slider of 0.
            if let Some(wl) = self.layer_entry(s, by_name.get("Wear").copied()) {
                let base = por(p, "WearBlendBase", 0.0).unwrap_or(0.0);
                let mut w =
                    json!({"map": -1, "layers": [wl, null, null, null], "hs": true, "base": base});
                let prim = by_name.get("Primary").copied();
                let pf = match prim {
                    Some(pr) if !pr.path.is_empty() => self.layer_file(&pr.path, &pr.submtl),
                    _ => None,
                };
                if let (Some(pf), Some(prim)) = (&pf, prim) {
                    // Primary_Blend = TexSlot8 of the Primary LAYER file, sampled at uv0 * the HIGH half of its packed
                    // Tiling_DetailTiling (CONFIRMED in HardSurfacePS for the sampling; the CPU packs the high half as LayerTiling *
                    // UVTiling and DetailTiling only into the low half, CONFIRMED in the engine's layer packer; that the
                    // HardSurface builder uses the same packer is INFERRED) (LayerTiling * UVTiling; NOT times DetailTiling, which
                    // lives only in the low half); WearDirtBlendFalloff and ShadingModel are the layer file's params (a byte each in
                    // the packed definition).  Without a blend map (13% of layers) the mask is unresolved: wf = wear amount.
                    let fp = &pf.params;
                    let bm = pf.texture("TexSlot8");
                    let blend = match bm {
                        Some(b) => self.texture(b, ""),
                        None => -1,
                    };
                    w["hsb"] = json!({"blend": blend, "tile": rnd(num_param(fp, "LayerTiling", 1.0) * prim.tiling, 4),
                                      "falloff": cl(num_param(fp, "WearDirtBlendFalloff", 1.0), 0.0, 1.0), "sm": num_param(fp, "ShadingModel", 0.0) as i64});
                }
                wear = w;
            }
        }
        let sec = if !lb {
            self.hs_secondary(s, &by_name, &mut layers)
        } else {
            None
        };
        if layers.iter().all(Value::is_null) {
            return None;
        }

        let btile = por(p, "BlendMapTiling", 1.0).unwrap_or(1.0);
        let hal_path = if lb { s.texture("TexSlot13") } else { None };
        let mut hal = if lb {
            match s.texture("TexSlot13") {
                Some(t) => self.texture(t, ""),
                None => -1,
            }
        } else {
            -1
        };
        let mut norm = match s.texture("TexSlot3") {
            Some(t) if lb => self.texture(t, "ng"),
            _ => -1,
        };
        let (mut mtile, mut em) = (1.0, None);
        if !lb {
            // HardSurface macro maps.  EMPIRICAL (9,840 sampled sub-materials): TexSlot3 exists exactly when %MACRO_NORMAL_MAP (a
            // ddn / ddna normal map, 1,380 of 1,380), TexSlot1 exactly when %MACRO_AO_MAP (near-white grey: paint_largescale_diff,
            // *_ls_ao), TexSlot6 exactly when %MACRO_HEIGHT_MAP, TexSlot7 when %STENCIL_MAP, TexSlot14 when %MACRO_EMISSIVE_MAP; the
            // pixel shader's resources are named MacroNormalMap / MacroAOMap / MacroHeightMap / StencilMap / MacroEmissiveMap
            // (CONFIRMED).  Drawn (CONFIRMED): the normal map (the blended layer normal reoriented onto it; its gloss companion
            // multiplies the gloss) and the AO map (.r multiplies the diffuse AND the specular; carried in the hue/AO/luminance slot
            // with a neutral hue and luminance), both at uv * MacroTiling.  The vertex colour blue (a second AO factor) is not
            // applied: the vertex colour byte order is unconfirmed.  The macro height map is the POM height when
            // %MACRO_HEIGHT_MAP.  Not drawn: stencil.
            if let (true, Some(t)) = (
                gen_has(&s.gen_mask, "MACRO_NORMAL_MAP"),
                s.texture("TexSlot3"),
            ) {
                norm = self.texture(t, "ng");
            }
            if let (true, Some(t)) = (gen_has(&s.gen_mask, "MACRO_AO_MAP"), s.texture("TexSlot1")) {
                hal = self.texture(t, "ao");
            }
            mtile = por(p, "MacroTiling", 1.0).unwrap_or(1.0);
            em = self.macro_emissive(s);
        }
        if wear["map"].as_i64().is_some_and(|m| m >= 0) {
            // the wear map (TexSlot11, UV0 untiled like the hue/AO/luminance map) rides in the alpha of the packed hal image
            hal = self.texture(
                hal_path.unwrap_or(""),
                &format!("hw:{}", s.texture("TexSlot11").unwrap_or("")),
            );
            wear["map"] = json!(hal);
        }
        let mut pom = Value::Null;
        if !lb && gen_has(&s.gen_mask, "PARALLAX_OCCLUSION_MAPPING") {
            // HardSurface POM (CONFIRMED): height = the Primary layer's height (its layer file TexSlot3, red channel, at
            // the layer tiling) or, with %MACRO_HEIGHT_MAP, the macro height map (TexSlot6 at MacroTiling); PomDisplacement,
            // POMHeightBias.
            let prim = by_name.get("Primary").copied();
            let pf = match prim {
                Some(pr) if !pr.path.is_empty() => self.layer_file(&pr.path, &pr.submtl),
                _ => None,
            };
            let (h, ht);
            if let (true, Some(t6)) = (
                gen_has(&s.gen_mask, "MACRO_HEIGHT_MAP"),
                s.texture("TexSlot6"),
            ) {
                h = self.texture(t6, "");
                ht = mtile;
            } else if let Some((pf, prim)) = pf
                .as_ref()
                .zip(prim)
                .filter(|(pf, _)| pf.texture("TexSlot3").is_some())
            {
                let t3 = pf.texture("TexSlot3").unwrap().to_string();
                // CONFIRMED (HardSurfacePS, PARALLAX_OCCLUSION_MAPPING): sampled at uv0 * the HIGH half of the packed
                // tiling, as the blend map; DetailTiling is in the other half.
                ht = por(&pf.params, "LayerTiling", 1.0).map_or(prim.tiling, |a| a * prim.tiling);
                h = self.texture(&t3, "");
            } else {
                h = -1;
                ht = 1.0;
            }
            if h >= 0 {
                pom = json!({"h": h, "tile": rnd(ht, 4), "disp": num_param(p, "PomDisplacement", 0.025), "bias": num_param(p, "POMHeightBias", 0.5)});
            }
        }
        let blend = if lb && s.gen_mask.contains("BLEND_MAP") {
            match s.texture("TexSlot12") {
                Some(t) => self.texture(t, ""),
                None => -1,
            }
        } else {
            -1
        };
        let mut out = Map::new();
        out.insert("layers".into(), Value::Array(layers));
        out.insert("blend".into(), json!(blend));
        out.insert("btile".into(), json!(btile));
        out.insert("hal".into(), json!(hal));
        out.insert("norm".into(), json!(norm));
        out.insert("rot".into(), json!(rot));
        out.insert("wear".into(), wear);
        out.insert("hs".into(), json!(!lb));
        out.insert("mtile".into(), json!(mtile));
        out.insert("vcol".into(), json!(gen_has(&s.gen_mask, "VERTCOLORS")));
        // LayerBlend %WEAR_DIRT_AO_VERTEX: the pixel shader reads COLOR0.rgb (dirt held off, snow held off, occlusion); with
        // %DECALS the same bytes are the decal UV
        out.insert(
            "vao".into(),
            json!(lb && gen_has(&s.gen_mask, "WEAR_DIRT_AO_VERTEX") && !gen_has(&s.gen_mask, "DECALS")),
        );
        out.insert("pom".into(), pom);
        if let Some(e) = em {
            out.insert("em".into(), e);
        }
        if let Some(sc) = sec {
            out.insert("sec".into(), sc);
        }
        let ir = self.iridescence(s);
        if let Some(ir) = ir {
            out.insert("ir".into(), ir);
        }
        let dec = if lb {
            self.lb_decals(s, by_name.get("BaseLayer1").copied())
        } else {
            None
        };
        if let Some(d) = dec {
            out.insert("dec".into(), d);
        }
        if let Some(st) = (!lb).then(|| self.hs_stencil(s)).flatten() {
            out.insert("stencil".into(), st);
        }
        Some(Value::Object(out))
    }

    /// HardSurface %SECONDARY_LAYER: {blend, bc4, tile, bias, base, pfo, sfo, h} and layers[1] set to the Secondary layer, or None
    /// (layers untouched).
    ///
    /// From the HardSurface pixel shader (CONFIRMED arithmetic, the mapping of its inputs to .mtl names INFERRED where marked): the Secondary layer is a height blend against the
    /// Primary one, evaluated before the layers are shaded (evaluated in the zone viewer).  Primary height hP = 1 + HeightBias,
    /// softness sP = max(min(0.25 * falloff, 0.5) * HeightScale, 0.001); Secondary height hS = (r - 0.5) * HeightScale + HeightBias
    /// + 0.5 from its blend map's red, plus wearAmount + SecondaryLayerHeightBias, softness sS = max(min(g * 0.5 + 0.25 * falloff,
    ///
    /// min(1 - r, r)) * HeightScale, 0.001) with g the map's green; falloff is the layer file's WearDirtBlendFalloff byte,
    /// HeightBias / HeightScale the layer entry's (0 / 1 in all 19,000 ship entries).  The weights are the overlap areas of [h - s,
    /// h + s]: a_i = w_i * clamp(w_i / (2 s_i)) with w_P = max(hP + sP - m, 0), w_S = max(hS' + sS - m, 0), m = max(hP - sP, hS' -
    /// sS); Primary share = a_P / (a_P + a_S), Secondary share = a_S / (a_P + a_S).  The Secondary maps are sampled at uv * the
    /// layer's tiling (the same as its blend map, so the existing layer tiling, INFERRED to equal LayerTiling * UVTiling).  Needs
    /// the Secondary blend map (TexSlot8 of the layer file, BC1 / BC4 / BC5S in the ship files: a BC4 map has no green, which the
    /// engine reads as 0; the server shows BC4 as grey, so the viewer is told).
    /// WearMasksSecondaryLayer (`wm`; 19 of 330 ship materials; CONFIRMED in HardSurfacePS and the engine's layer-weight
    /// function): 1 gives shift = (wear + SecondaryLayerHeightBias)
    /// * primaryWearFraction, 0 gives shift = wear + SecondaryLayerHeightBias, the shift being what is added to hS above; weights
    ///
    /// primaryIntact = (1 - wf) * share, primaryWorn = wf * share, secondary = ws / (wp + ws).  A missing blend map
    /// (`blend` -1, 36 of 330 ship Secondary layers) is sampled as black, the INFERRED default texture.  Not drawn: POM materials
    /// (the Secondary diffuse and the POM height share a texture unit; 4 of 330).
    fn hs_secondary(
        &mut self,
        s: &Sub,
        by_name: &HashMap<&str, &Layer>,
        layers: &mut Vec<Value>,
    ) -> Option<Value> {
        if !gen_has(&s.gen_mask, "SECONDARY_LAYER") || !self.lazy_textures {
            return None;
        }
        let (sl, prim) = (
            by_name.get("Secondary").copied(),
            by_name.get("Primary").copied(),
        );
        let (sl, prim) = (sl?, prim?);
        if sl.path.is_empty() || prim.path.is_empty() || layers[0].is_null() {
            return None;
        }
        let sf = self.layer_file(&sl.path, &sl.submtl);
        let pf = self.layer_file(&prim.path, &prim.submtl);
        if !secondary_drawn(sf.as_ref()) || pf.is_none() {
            return None;
        }
        let (sf, pf) = (sf.unwrap(), pf.unwrap());
        let bm = sf.texture("TexSlot8");
        let blend = match bm {
            Some(b) => self.texture(b, ""), // -1: no blend map, the viewer samples black (INFERRED default texture)
            None => -1,
        };
        let mut fmt = None;
        if let Some(b) = bm {
            if let Some(ent) = self
                .p4k
                .find_path(&format!("{}.dds", texture_base(b)), ".dds")
            {
                fmt = DdsTexture::new(self.p4k, ent, false)
                    .ok()
                    .map(|t| t.format.name);
            }
        }
        let mut sec_layer = self.layer_entry(s, Some(sl))?;
        if let (Value::Object(m), Some(sp)) =
            (&mut sec_layer, self.hs_layer_maps(s, Some(&sf)).remove("sp"))
        {
            m.insert("sp".into(), sp);
        }
        while layers.len() < 2 {
            layers.push(Value::Null);
        }
        let tile = sec_layer["tiling"].clone();
        layers[1] = sec_layer;
        let p = &s.params;
        Some(
            json!({"blend": blend, "bc4": matches!(fmt, Some("bc4") | Some("bc4s")), "tile": tile,
                    "wm": if num_param(p, "WearMasksSecondaryLayer", 0.0) != 0.0 { 1 } else { 0 },
                    "bias": num_param(p, "SecondaryLayerHeightBias", 0.0), "base": num_param(p, "WearBlendBase", 0.0),
                    "pfo": cl(num_param(&pf.params, "WearDirtBlendFalloff", 1.0), 0.0, 1.0),
                    "sfo": cl(num_param(&sf.params, "WearDirtBlendFalloff", 1.0), 0.0, 1.0),
                    "h": [prim.height_scale, prim.height_bias, sl.height_scale, sl.height_bias]}),
        )
    }

    /// LayerBlend_V2 %DECALS (9,463 sub-materials: armor, clothing, FPS weapons, buildings; no ship .mtl has it).
    /// From LayerBlendPS (CONFIRMED unless marked): the decal UV DECAL_TC is baked into the vertex colour; the pixel shader picks one
    /// of three cells (stencil sticker, parallax decal, diffuse decal; evaluated in the viewer).  Slots: TexSlot9 DiffuseDecalMap (`diff`),
    /// parallax decal TexSlot1 diffuse (`pd`), TexSlot2 ddna (`pn`, packed normal + gloss), TexSlot4 specular and TexSlot8
    /// displacement (`ps`: the specular map with the height's red channel in its alpha when both exist; `hs` / `ph` say which halves
    /// are real), stencil TexSlot6 StencilMap / TexSlot7 StencilBreakup (`st`).  The diffuse decal's specular / gloss are
    /// PerMatData.decalParams bytes (b3, b2, b1 = specular rgb, b0 = gloss, / 255): EMPIRICAL mapping to the PublicParams
    /// DiffuseDecalSpec (rgb, 0..1) and DiffuseDecalGloss (0..255; 8,524 of 8,525 sampled armor %DECALS materials carry both).
    /// PomDisplacement / PomHeightBias drive the height march.  Stencil (60 of 8,525 sampled): StencilTiling / StencilBreakupTiling,
    /// StencilOpacity and StencilDiffuseBreakup are the packed-stencil bytes (byte to name mapping INFERRED from the order and the
    /// values), colours as in `stencil`.  The coverage of the decal comes from BaseLayer1's wear definition (`sm` ShadingModel and
    /// `fo` WearDirtBlendFalloff of the layer file, 1 without wear).  None without %DECALS or without any
    /// decal map.
    fn lb_decals(&mut self, s: &Sub, base1: Option<&Layer>) -> Option<Value> {
        if !gen_has(&s.gen_mask, "DECALS") {
            return None;
        }
        let p = &s.params;
        let t = |this: &mut Self, slot: &str, chan: &str| -> i64 {
            match s.texture(slot) {
                Some(f) => this.texture(f, chan),
                None => -1,
            }
        };
        let diff = t(self, "TexSlot9", "");
        let pd = t(self, "TexSlot1", "");
        let mut out = Map::new();
        out.insert("diff".into(), json!(diff));
        out.insert("pd".into(), json!(pd));
        out.insert("pn".into(), json!(-1));
        out.insert("ps".into(), json!(-1));
        out.insert("hs".into(), json!(false));
        out.insert("ph".into(), json!(false));
        out.insert(
            "spec".into(),
            g4(&vec3(p, "DiffuseDecalSpec").unwrap_or([0.04; 3])),
        );
        out.insert(
            "gloss".into(),
            json!(rnd(
                cl(num_param(p, "DiffuseDecalGloss", 128.0), 0.0, 255.0) / 255.0,
                4
            )),
        );
        out.insert("disp".into(), json!(num_param(p, "PomDisplacement", 0.0)));
        out.insert("bias".into(), json!(num_param(p, "PomHeightBias", 1.0)));
        if let Some(n) = s.texture("TexSlot2").filter(|n| pd >= 0 && is_ddna(n)) {
            let v = self.texture(n, "ng");
            out.insert("pn".into(), json!(v));
        }
        let (sp, h) = (s.texture("TexSlot4"), s.texture("TexSlot8"));
        if let (true, Some(h)) = (pd >= 0, h) {
            // specular rgb + height (red) in the alpha, one PNG (texserve build_hw)
            let v = self.texture(sp.unwrap_or(""), &format!("hw:{}", h));
            out.insert("ps".into(), json!(v));
            out.insert("hs".into(), json!(sp.is_some()));
            out.insert("ph".into(), json!(true));
        } else if let (true, Some(sp)) = (pd >= 0, sp) {
            let v = self.texture(sp, "");
            out.insert("ps".into(), json!(v));
            out.insert("hs".into(), json!(true));
        }
        if let Some(src) = s.texture("TexSlot6") {
            let pal = src.to_lowercase().starts_with("$tintpalettedecal");
            let tid = if pal { -1 } else { self.texture(src, "") };
            if pal || tid >= 0 {
                let col = |k: &str| g4(&vec3(p, k).unwrap_or([1.0; 3]));
                let br = t(self, "TexSlot7", "");
                out.insert(
                    "st".into(),
                    json!({"pal": pal, "tex": tid, "br": br, "tile": num_param(p, "StencilTiling", 1.0), "btile": num_param(p, "StencilBreakupTiling", 1.0),
                           "op": num_param(p, "StencilOpacity", 1.0), "brk": num_param(p, "StencilDiffuseBreakup", 0.0),
                           "tint": num_param(p, "StencilTintOverride", 0.0) as i64,
                           "col": [col("StencilDiffuseColor"), col("StencilDiffuseColor2"), col("StencilDiffuseColor3")]}),
                );
            }
        }
        if out["diff"].as_i64() < Some(0) && out["pd"].as_i64() < Some(0) && !out.contains_key("st")
        {
            return None;
        }
        if let Some(b) = base1.filter(|b| !b.path.is_empty()) {
            if let Some(f) = self.layer_file(&b.path, &b.submtl) {
                if let Ok(fo) = por(&f.params, "WearDirtBlendFalloff", 1.0) {
                    out.insert("fo".into(), json!(cl(fo, 0.0, 1.0)));
                    if let Ok(sm) = por(&f.params, "ShadingModel", 0.0) {
                        out.insert("sm".into(), json!(sm as i64));
                    }
                }
            }
        }
        Some(Value::Object(out))
    }

    /// `{"materials": [...], "textures": [...]}` of the scene JSON.
    pub fn export(&self) -> (Value, Value) {
        (
            Value::Array(self.materials.clone()),
            Value::Array(self.textures.clone()),
        )
    }
}

/// The diffuse colour of a layer of a layered material.  The layer file's own Diffuse always counts (the metal layers of an armour
/// helmet have TintMode 2 and Diffuse 0 0 0: the metal is dark and takes its colour from the palette's specular tint); the TintColor of
/// the material's layer entry only counts when the diffuse is tinted (TintMode 0 and 1).  The owner's Diffuse multiplies it (CONFIRMED).
fn layer_diffuse(mode: i64, entry_tint: [f64; 3], layer: [f64; 3], owner: [f64; 3]) -> [f64; 3] {
    let tinted = mode == 0 || mode == 1;
    std::array::from_fn(|k| if tinted { entry_tint[k] } else { 1.0 } * layer[k] * owner[k])
}

/// The TintMode of a metal layer file: its tint colours what the layer reflects, its diffuse stays its own.
const SPECULAR_TINT_MODE: i64 = 2;

/// The least a tinted metal layer reflects: what a non-metal does.
const MIN_TINTED_METAL_SPECULAR: f64 = 0.04;

/// The specular colour of a layer of a layered material: the layer file's own, times the TintColor of the material's layer entry
/// for a metal (TintMode 2).  INFERRED from the files: such a layer has a black Diffuse, and colour variants without a tint palette
/// give it a coloured TintColor (gilded armour: a gold tint on brushed iron; anodised parts: red, blue), which can show nowhere else.
///
/// A tint that would leave the metal reflecting less than a non-metal is not applied.  EMPIRICAL: a black or nearly black TintColor
/// sits on layers that materials name raw, bare, grey or aluminium metal (ship hulls among them), which are not black.
fn layer_specular(mode: i64, entry_tint: [f64; 3], layer: [f64; 3]) -> [f64; 3] {
    if mode != SPECULAR_TINT_MODE {
        return layer;
    }
    let tinted: [f64; 3] = std::array::from_fn(|k| entry_tint[k] * layer[k]);
    if tinted.iter().all(|c| *c < MIN_TINTED_METAL_SPECULAR) {
        layer
    } else {
        tinted
    }
}

/// A file of one material gives it to every slot; a file of several has only the slots it lists.
fn slot_is_missing(subs: usize, sub_idx: i64) -> bool {
    subs > 1 && usize::try_from(sub_idx).is_ok_and(|i| i >= subs)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_water_volume_material_gives_its_waves_and_scum() {
        let param = |k: &str, v: &str| (k.to_string(), v.to_string());
        let mut s = Sub {
            shader: WATER_VOLUME_SHADER.into(),
            params: vec![param("Tilling", "0.5"), param("WaveScale", "0.25"), param("DecalStrength", "0.8")],
            textures: vec![(WATER_SCUM_SLOT.to_string(), "a/scum.tif".to_string())],
            ..Default::default()
        };
        let (look, scum) = water_numbers(&s).unwrap();
        assert_eq!(look, json!({"tiling": 0.5, "wave": 0.25}));
        assert!(scum.is_none(), "without the flag the picture is not drawn");
        s.gen_mask = format!("%SSREFL{WATER_SCUM_FLAG}");
        let (_, scum) = water_numbers(&s).unwrap();
        assert_eq!(scum.unwrap(), ("a/scum.tif", json!({"tiling": 1.0, "strength": 0.8, "falloff": 1.0})));
        assert!(water_foam_numbers(&s).is_none(), "without the flag no foam");
        s.gen_mask = format!("%SSREFL{WATER_FOAM_FLAG}");
        s.params.push(param("ContactFoamAmount", "0.25"));
        let foam = water_foam_numbers(&s).unwrap();
        assert_eq!((&foam["contact"], &foam["amount"]), (&json!(0.25), &json!(1.0)));
        s.shader = "Illum".into();
        assert!(water_numbers(&s).is_none());
        assert!(water_foam_numbers(&s).is_none());
    }

    #[test]
    fn a_plant_is_coloured_by_its_table_unless_it_has_its_own_picture() {
        let mut s = SubMaterial {
            shader: "Vegetation".into(),
            gen_mask: "%DEBUG_SEASON".into(),
            textures: vec![
                ("TexSlot1".into(), "a/leaf_gradient.tif".into()),
                ("TexSlot3".into(), "a/leaf_index.tif".into()),
            ],
            params: vec![
                ("DebugSeason".into(), "0.25".into()),
                ("DebugHealth".into(), "0.5".into()),
            ],
            ..Default::default()
        };
        assert_eq!(
            plant(&s),
            Some(("a/leaf_index.tif", "a/leaf_gradient.tif", 0.25, 0.5))
        );
        s.gen_mask = String::new();
        assert_eq!(plant(&s).map(|p| p.3), Some(1.0));
        s.gen_mask = "%DISABLE_SEASON".into();
        assert_eq!(plant(&s), None);
    }

    #[test]
    fn a_decal_says_its_picture_is_shading_only_with_the_material_flag() {
        for (flags, want) in [(0x6300_00A0, json!({"cav": true})), (0x0300_00A0, json!({}))] {
            let mut out = Map::new();
            insert_cavity(&mut out, &Sub { flags, ..Sub::default() });
            assert_eq!(Value::Object(out), want);
        }
    }

    #[test]
    fn a_surface_without_maps_keeps_its_specular_colour_and_gloss() {
        let mut out = Map::new();
        insert_surface(&mut out, &Sub { specular: [1.0; 3], shininess: 51.0, ..Sub::default() });
        assert_eq!(Value::Object(out), json!({"specColor": [1.0, 1.0, 1.0], "gloss": 0.2}));
    }

    #[test]
    fn a_pane_gives_its_own_gloss_when_the_file_says_one() {
        let mut out = json!({});
        insert_pane_gloss(
            &mut out,
            &Sub {
                shininess: 127.5,
                ..Sub::default()
            },
        );
        assert_eq!(out, json!({"shine": 0.5}));
        let mut none = json!({});
        insert_pane_gloss(&mut none, &Sub::default());
        assert_eq!(none, json!({}));
    }

    #[test]
    fn only_a_pane_with_an_amount_and_a_map_has_condensation() {
        let mut s = Sub {
            gen_mask: "%CONDENSATION".into(),
            textures: vec![("TexSlot15".into(), "drops_ddna.tif".into())],
            params: vec![("Condensation".into(), "0".into())],
            ..Sub::default()
        };
        assert_eq!(glass_condensation(&s), None);
        s.params = vec![
            ("Condensation".into(), "0.5".into()),
            ("CondensationTiling".into(), "4".into()),
        ];
        assert_eq!(
            glass_condensation(&s),
            Some(("drops_ddna.tif", json!({"tile": 4.0, "amount": 0.5})))
        );
        s.textures.clear();
        assert_eq!(glass_condensation(&s), None);
    }

    #[test]
    fn only_a_file_of_several_materials_lacks_a_slot() {
        assert!(slot_is_missing(7, 7) && slot_is_missing(7, 13));
        assert!(!slot_is_missing(7, 6) && !slot_is_missing(1, 3) && !slot_is_missing(0, 0));
    }

    #[test]
    fn a_screen_gives_its_surface_and_the_reflection_depth_only_with_the_bit() {
        let mut s = Sub {
            gen_mask: "%EMISSIVE_MAP".into(),
            shininess: 127.5,
            params: vec![
                ("BackColour".into(), "0.1,0.2,0.3".into()),
                ("EmissiveDepth".into(), "0.2".into()),
                ("Thickness".into(), "0.02".into()),
                ("GlassTiling".into(), "0.5".into()),
                ("GlassVStretch".into(), "3".into()),
            ],
            ..Sub::default()
        };
        let mut mfx = json!({});
        display_surface(&s, &mut mfx);
        assert_eq!(mfx["bc"], json!([0.1, 0.2, 0.3]));
        assert_eq!(
            (&mfx["gl"], &mfx["th"], &mfx["ed"]),
            (&json!(0.5), &json!(0.02), &json!(0.0))
        );
        assert_eq!(mfx["gt"], json!([0.5, 1.5]));
        s.gen_mask = "%EMISSIVE_MAP%EMISSIVE_REFLECTION".into();
        display_surface(&s, &mut mfx);
        assert_eq!(mfx["ed"], json!(0.2));
    }

    #[test]
    fn only_a_refracting_pane_gives_its_refraction() {
        let mut s = Sub {
            gen_mask: "%NORMAL_MAP".into(),
            shininess: 127.5,
            ..Sub::default()
        };
        assert_eq!(glass_refraction(&s), None);
        s.gen_mask = "%REFRACTION".into();
        s.params = vec![
            ("RefractionDist".into(), "0.5".into()),
            ("Thickness".into(), "0.02".into()),
        ];
        assert_eq!(
            glass_refraction(&s),
            Some(
                json!({"dist": 0.5, "gloss": 1.0, "min": 0.0, "th": 0.02, "curv": 0.0, "glare": 0.0, "width": 0.0, "shine": 0.5})
            )
        );
    }

    #[test]
    fn a_pane_gives_its_wear_only_where_it_shows_and_its_decal_only_with_the_bit() {
        let mut s = Sub {
            textures: vec![
                ("TexSlot6".into(), "w.tif".into()),
                ("TexSlot13".into(), "d.tif".into()),
            ],
            params: vec![
                ("WearBlendBase".into(), "0.5".into()),
                ("WearBlendMask".into(), "0.25".into()),
            ],
            ..Sub::default()
        };
        assert_eq!(
            glass_wear(&s),
            Some((
                "w.tif",
                json!({"tile": 1.0, "base": 0.5, "mask": 0.25, "fall": 1.0})
            ))
        );
        s.params[1].1 = "1".into();
        assert_eq!(glass_wear(&s), None);
        assert_eq!(glass_decal(&s), None);
        s.gen_mask = "%DECAL".into();
        assert_eq!(
            glass_decal(&s),
            Some(("d.tif", json!({"tile": 1.0, "smooth": 1.0, "f0": 0.04})))
        );
    }

    #[test]
    fn a_planet_driven_layer_takes_the_soils_or_the_rocks_colour_by_its_amount() {
        let tint = [1.0, 0.5, 0.0];
        let mut fam = json!({"p": {"Layer1_TerrainBlendAmount": 0.0, "Layer2_UseGroundLUT": 1.0}, "layers": [{"tint": tint, "ldiff": [1.0, 1.0, 1.0]}, {"tint": tint}, {"tint": tint}]});
        ground_layers(
            &mut fam,
            PlanetColours {
                soil: [0.2; 3],
                bedrock: [0.05; 3],
                soil_gloss: 0.0,
            },
        );
        // the first layer takes none of it; the second the soil's, all of it (no amount named); the third names no table and takes the rock's
        let seen = |v: f64| r4s(&[v.powf(1.0 / 2.2); 3]);
        assert_eq!(fam["layers"][0]["tint"], r4s(&tint));
        assert_eq!(
            (&fam["layers"][1]["tint"], &fam["layers"][2]["tint"]),
            (&seen(0.2), &seen(0.05))
        );
        assert_eq!(fam["terrain"], r4s(&[0.2; 3]));
        assert_eq!(
            (
                fam["p"]["Layer1_TerrainBlendAmount"].as_f64(),
                fam["p"]["Layer2_TerrainBlendAmount"].as_f64()
            ),
            (Some(0.0), Some(0.0))
        );
    }

    #[test]
    fn an_outdoor_material_without_a_glow_gives_no_light_out() {
        let mut s = Sub {
            shader: "Organic".into(),
            emissive: [1.0; 3],
            ..Sub::default()
        };
        assert!(!unlit_emits(&s));
        s.glow = 0.1;
        assert!(unlit_emits(&s));
        s.shader = "Monitor".into();
        s.glow = 0.0;
        assert!(unlit_emits(&s));
    }

    #[test]
    fn a_pane_gives_out_light_only_through_an_emissive_map() {
        let mut s = SubMaterial {
            shader: "GlassPBR".into(),
            emissive: [1.0; 3],
            ..Sub::default()
        };
        assert_eq!(unlit_colour(&s), None);
        // a glow without the map changes nothing
        s.glow = 1.0;
        assert_eq!(unlit_colour(&s), None);
        s.gen_mask = "%NORMAL_MAP%EMISSIVE_MAP".into();
        assert_eq!(unlit_colour(&s), Some([1.0; 3]));
        // a faint glow marks only parts of a lens
        s.glow = 0.015;
        assert_eq!(unlit_colour(&s), None);
        s.glow = 0.0;
        s.shader = "Monitor".into();
        assert_eq!(unlit_colour(&s), Some([1.0; 3]));
    }

    #[test]
    fn a_terrain_blending_material_takes_the_grounds_colour_by_its_amounts() {
        let ground = PlanetColours {
            soil: [0.2; 3],
            bedrock: [0.05; 3],
            soil_gloss: 0.25,
        };
        let mut s = Sub::default();
        assert!(eco_blend(&s, ground).is_none());
        s.params = vec![("BlendEcoSystemColor".into(), "0.5".into())];
        assert_eq!(
            eco_blend(&s, ground),
            Some(json!({"c": r4s(&[0.2f64.powf(1.0 / 2.2); 3]), "a": 0.5, "l": 0.0, "g": 0.25}))
        );
    }

    #[test]
    fn a_tinted_material_asks_for_its_row_of_the_table() {
        let mut s = Sub {
            gen_mask: "%NORMAL_MAP%LUT_TINTING".into(),
            params: vec![("GradientIndex".into(), "34".into())],
            ..Sub::default()
        };
        assert_eq!(tint_channel(&s), "lut:34");
        s.gen_mask = "%NORMAL_MAP".into();
        assert_eq!(tint_channel(&s), "");
    }

    #[test]
    fn untinted_layers_keep_their_own_diffuse() {
        let (tint, white) = ([0.5, 0.4, 0.3], [1.0; 3]);
        assert_eq!(layer_diffuse(2, tint, [0.0; 3], white), [0.0; 3]); // a metal: dark, coloured by the palette's specular
        assert_eq!(layer_diffuse(2, tint, [0.5; 3], white), [0.5; 3]); // not multiplied by the entry's TintColor
        assert_eq!(
            layer_diffuse(1, tint, [0.5; 3], [0.5; 3]),
            [0.125, 0.1, 0.075]
        );
    }

    #[test]
    fn a_metal_layer_reflects_the_colour_of_its_tint() {
        let (gold, iron) = ([0.8, 0.5, 0.25], [0.5, 0.5, 0.5]);
        assert_eq!(layer_specular(2, gold, iron), [0.4, 0.25, 0.125]);
        assert_eq!(layer_specular(1, gold, iron), iron); // paint: the tint is its diffuse colour
        assert_eq!(layer_specular(0, gold, iron), iron);
        // black, or nearly so, would leave the metal reflecting nothing
        assert_eq!(layer_specular(2, [0.0; 3], iron), iron);
        assert_eq!(layer_specular(2, [0.008; 3], iron), iron);
    }

    #[test]
    fn rounding() {
        assert_eq!(rnd(0.5f64.powf(1.0 / 2.2), 4), 0.7297);
        assert_eq!(rnd(0.03125, 4), 0.0312); // exact tie: half to even
        assert_eq!(rnd(0.15625, 4), 0.1562);
        assert_eq!(rnd(-0.00001, 4), -0.0);
        assert_eq!(rnd(2.5, 0), 2.0);
        assert_eq!(rnd(1.0, 3), 1.0);
    }

    #[test]
    fn rounding_without_text_equals_the_text_path() {
        // a xorshift sweep over magnitudes and digit counts, plus values at and next to ties; bit patterns compared (-0.0 vs 0.0)
        let mut s = 0x9E3779B97F4A7C15u64;
        let mut next = || {
            s ^= s << 13;
            s ^= s >> 7;
            s ^= s << 17;
            s
        };
        let mut n = 0;
        for i in 0..400_000u32 {
            let u = (next() >> 11) as f64 / (1u64 << 53) as f64; // [0, 1)
            let mag = 10f64.powi((i % 19) as i32 - 9);
            let x = (u - 0.5) * 2.0 * mag;
            for nd in [0usize, 2, 3, 4, 5, 9] {
                assert_eq!(
                    rnd(x, nd).to_bits(),
                    rnd_text(x, nd).to_bits(),
                    "{} {}",
                    x,
                    nd
                );
                n += 1;
            }
        }
        for k in -2000i32..2000 {
            for nd in [0usize, 1, 3, 4] {
                let tie = (k as f64 + 0.5) / 10f64.powi(nd as i32);
                for x in [
                    tie,
                    f64::from_bits(tie.to_bits() + 1),
                    f64::from_bits(tie.to_bits() - 1),
                    k as f64 / 10f64.powi(nd as i32),
                    -0.0,
                    0.0,
                ] {
                    assert_eq!(
                        rnd(x, nd).to_bits(),
                        rnd_text(x, nd).to_bits(),
                        "{} {}",
                        x,
                        nd
                    );
                    n += 1;
                }
            }
        }
        assert!(n > 2_000_000);
        assert_eq!(rnd(1e300, 3), 1e300);
        assert_eq!(
            rnd(123456789012.3456, 2).to_bits(),
            rnd_text(123456789012.3456, 2).to_bits()
        );
    }

    #[test]
    fn slot_name_tests() {
        assert!(is_ddna("a/b_ddna.tif") && is_ddna("A_DDN.TIF") && !is_ddna("a_diff.tif"));
        assert!(is_ddna("a/trim_c_ddna_wear.tif") && !is_ddna("a_ddna/trim_diff.tif"));
        assert_eq!(suffix("Data\\x\\foo_Spec.tif"), "spec");
        assert_eq!(suffix("$TintPaletteDecal"), "");
        assert_eq!(name_tail("a_b.c.d"), "b");
    }

    #[test]
    fn variants_and_modes() {
        assert_eq!(
            decal_variant("MeshDecal", "%VERTCOLORS%NORMAL_MAP"),
            "MeshDecal | VERTCOLORS NORMAL_MAP"
        );
        assert_eq!(decal_variant("Illum", ""), "Illum | -");
        assert_eq!(vcol_mode("MeshDecal", "%VERTDATA"), VCOL_MDATA);
        assert_eq!(
            vcol_mode("Illum", "%VERTCOLORS%USE_DAMAGE_MAP"),
            VCOL_DAMAGE
        );
        assert_eq!(vcol_mode("HardSurface", "%VERTCOLORS"), VCOL_ALPHA);
        assert!(
            is_translucent("GlassPBR", 1.0, 1.0)
                && is_translucent("Illum", 0.5, 0.0)
                && !is_translucent("Illum", 0.5, 0.4)
        );
    }

    #[test]
    fn a_recoloured_hair_material_has_that_colour() {
        let mut materials = json!({"materials": [
            {"color": [0.0, 0.0, 0.0], "hair": {"mel": [0.6, 0.3, 1.0], "tint": [1.0, 1.0, 1.0], "mul": [0.0, 0.0, 0.0], "dye": [1.0, 0.0, 0.0, 0.0], "dcol": [1.0, 0.0, 0.0]}},
            {"color": [0.5, 0.5, 0.5]},
        ]});
        let rgb = [0.25, 0.125, 0.0625];
        recolor_hair(&mut materials, rgb);
        let hair = &materials["materials"][0]["hair"];
        let read = |k: &str| [0, 1, 2].map(|i| hair[k][i].as_f64().unwrap());
        let shaded = Hair {
            mel: read("mel"),
            tint: read("tint"),
            mul: read("mul"),
            dye: [0.0; 4],
            dcol: read("dcol"),
            cards: true,
            lit: [0.5, 0.0, 0.0, 1.0],
            mip: 0.0,
        };
        let got = hairpbr_albedo(&shaded, 0.5, 1.0);
        for i in 0..3 {
            assert!((got[i] - rgb[i]).abs() < 1e-9, "{got:?}");
        }
        assert_eq!(read("mel")[1], 0.3, "the strands still vary");
        assert_eq!(materials["materials"][1]["color"], json!([0.5, 0.5, 0.5]));
    }

    #[test]
    fn hair_albedo_default_is_dark_brown() {
        let h = Hair {
            mel: [0.5, 0.0, 0.0],
            tint: [1.0; 3],
            mul: [1.0; 3],
            dye: [0.0; 4],
            dcol: [1.0; 3],
            cards: false,
            lit: [0.5, 0.0, 0.0, 1.0],
            mip: 0.0,
        };
        let c = hairpbr_albedo(&h, 0.5, 1.0);
        assert!(c[0] > c[1] && c[1] > c[2] && c[0] < 0.99);
    }

    #[test]
    fn glow_conversion() {
        let mut s = mtl_stub();
        s.glow = 1.0;
        assert_eq!(glow_intensity(&s), 400.0);
        s.glow_amount = Some(1.0);
        assert!((glow_intensity(&s) - 4.0).abs() < 1e-12);
    }

    /// Real archive: the projected-decal parameters of a Decal material with a normal map (decals.md 6.3) and the MeshDecal DecalDiffuseOpacity.  Skips without the archive.
    #[test]
    fn real_archive_projected_decal_params() {
        let Ok(path) = std::env::var("P4K_PATH") else {
            return;
        };
        let Ok(p4k) = P4k::open(std::path::Path::new(&path)) else {
            return;
        };
        let mut reg = MatRegistry::with_options(&p4k, 256, false, true);
        let gi = reg.resolve("materials/decals/rocks/riverbankrocks", 0);
        assert!(gi >= 0);
        let d = reg.materials[gi as usize]["decal"].clone();
        for k in [
            "cb", "nb", "gb", "am", "nm", "sm", "ic", "ot", "dt", "nt", "sc", "norm",
        ] {
            assert!(d.get(k).is_some(), "decal.{} missing: {}", k, d);
        }
        assert!(
            d["norm"].as_i64().unwrap() >= 0,
            "TexSlot2 rock_01_ddna is the normal map: {}",
            d
        );
        assert_eq!(d["dt"].as_array().unwrap().len(), 4);
        assert!(d["cb"].as_f64().unwrap() > 0.0);
    }

    #[test]
    fn a_layer_material_keeps_its_specular_map_in_slot_6() {
        assert_eq!(
            (spec_slot("Layer"), spec_slot("Illum"), shader_fx("Layer")),
            ("TexSlot6", "TexSlot4", Some("illum"))
        );
    }

    #[test]
    fn family_shaders_are_not_the_programs() {
        for sh in FAMILY_SHADERS {
            assert!(
                ![
                    "Illum",
                    "MeshDecal",
                    "LayerBlend_V2",
                    "HardSurface",
                    "GlassPBR",
                    "NoDraw",
                    "DisplayScreen",
                    "UIPlane"
                ]
                .contains(&sh),
                "{}",
                sh
            );
        }
        for (sh, _) in SHADER_FX {
            assert!(
                FAMILY_SHADERS.contains(&sh),
                "the stand-in family {} has no module slot",
                sh
            );
        }
    }

    /// Real archive: a HardSurface stencil has its map, its breakup map and the uv set it is laid out on.  Skips without the archive.
    #[test]
    fn real_archive_hard_surface_stencil() {
        let Ok(path) = std::env::var("P4K_PATH") else {
            return;
        };
        let Ok(p4k) = P4k::open(std::path::Path::new(&path)) else {
            return;
        };
        let mut reg = MatRegistry::with_options(&p4k, 256, false, true);
        let mtl = "objects/spaceships/ships/rsi/perseus/rsi_perseus_g";
        let i = reg
            .load_mtl(mtl)
            .expect("the hull's materials")
            .iter()
            .position(|s| s.shader == "HardSurface" && gen_has(&s.gen_mask, "STENCIL_MAP"))
            .expect("a stencilled sub-material") as i64;
        let gi = reg.resolve(mtl, i);
        assert!(gi >= 0);
        let st = &reg.materials[gi as usize]["layered"]["stencil"];
        assert!(st["t"].as_i64().is_some_and(|t| t >= 0), "{st}");
        assert!(st["br"].is_i64() && st["uv2"].is_boolean(), "{st}");
        assert_eq!(st["spec"].as_array().map(Vec::len), Some(3));
    }

    /// Real archive: a stencil sticker of a livery's mesh decals has its breakup map and a gloss of its own.  Skips without the archive.
    #[test]
    fn real_archive_mesh_decal_stencil() {
        let Ok(path) = std::env::var("P4K_PATH") else {
            return;
        };
        let Ok(p4k) = P4k::open(std::path::Path::new(&path)) else {
            return;
        };
        let mut reg = MatRegistry::with_options(&p4k, 256, false, true);
        let mtl = "objects/spaceships/ships/orig/100i/orig_100i_exterior_luminalia_2952_white_blue";
        let i = reg
            .load_mtl(mtl)
            .expect("the livery's materials")
            .iter()
            .position(|s| {
                s.shader == "MeshDecal" && gen_has(&s.gen_mask, "STENCIL_AS_STICKER")
            })
            .expect("a stencil sticker") as i64;
        let gi = reg.resolve(mtl, i);
        assert!(gi >= 0);
        let st = &reg.materials[gi as usize]["md"]["st"];
        assert!(st["br"].as_i64().is_some_and(|t| t >= 0), "{st}");
        assert_eq!(st["sticker"], true);
        assert!(st["gloss"].is_number() && st["spec"].as_array().map(Vec::len) == Some(3));
    }

    /// Real archive: an Organic cave material carries the generic `fam` block (flags, numeric params, registered textures, layers); an Illum one does not.  Skips without the archive.
    #[test]
    fn real_archive_family_block() {
        let Ok(path) = std::env::var("P4K_PATH") else {
            return;
        };
        let Ok(p4k) = P4k::open(std::path::Path::new(&path)) else {
            return;
        };
        let mut reg = MatRegistry::with_options(&p4k, 256, false, true);
        let subs = reg
            .load_mtl("objects/planets/cave/rock01/rock01")
            .expect("rock01.mtl");
        let i = subs
            .iter()
            .position(|s| s.shader == "Organic")
            .expect("an Organic sub-material") as i64;
        let gi = reg.resolve("objects/planets/cave/rock01/rock01", i);
        assert!(gi >= 0);
        let f = reg.materials[gi as usize]["fam"].clone();
        assert!(
            f["flags"].as_array().is_some_and(|a| !a.is_empty()),
            "{}",
            f
        );
        assert!(
            f["p"]
                .as_object()
                .is_some_and(|p| p.values().any(Value::is_number)),
            "{}",
            f
        );
        assert!(
            f["tex"]
                .as_object()
                .is_some_and(|t| t.values().any(|v| v.as_i64().unwrap_or(-1) >= 0)),
            "{}",
            f
        );
        assert!(
            f["layers"].as_array().is_some_and(|a| !a.is_empty()),
            "{}",
            f
        );
        // the Organic layers carry their layer file's textures (blended by the zone viewer's organic module)
        let l0 = &f["layers"][0];
        assert!(
            l0["diff"].as_i64().unwrap_or(-1) >= 0
                && l0["ng"].as_i64().unwrap_or(-1) >= 0
                && l0["hgt"].as_i64().unwrap_or(-1) >= 0,
            "{}",
            l0
        );
        assert!(
            f["tex"]["L1.diff"].as_i64().unwrap_or(-1) >= 0
                && f["tex"]["L1.ng"].as_i64().unwrap_or(-1) >= 0
                && f["tex"]["L1.hgt"].is_number(),
            "{}",
            f["tex"]
        );
        assert!(
            l0["ltile"].as_f64().is_some_and(|t| t > 0.0)
                && l0["dt"]["tile"].is_number()
                && l0["lspec"].is_array(),
            "{}",
            l0
        );
        let gi = reg.resolve("materials/decals/rocks/riverbankrocks", 0);
        assert!(reg.materials[gi as usize].get("fam").is_none());
    }

    #[test]
    fn a_render_target_screen_without_glow_is_lit() {
        assert!(lit_screen(Some("screen"), "DisplayScreen", false, &[0.0; 3]).is_some());
        assert!(lit_screen(Some("screen"), "DisplayScreen", true, &[0.0; 3]).is_none());
        assert!(lit_screen(Some("screen"), "DisplayScreen", false, &[0.2, 0.0, 0.0]).is_none());
        assert!(lit_screen(Some("static"), "DisplayScreen", false, &[0.0; 3]).is_none());
        assert!(lit_screen(None, "Illum", false, &[0.0; 3]).is_none());
    }

    #[test]
    fn static_screen_picture_and_lb_iridescence_are_drawn() {
        let mut s = mtl_stub();
        s.shader = "DisplayScreen".into();
        s.gen_mask = "%EMISSIVE_MAP%MONITOREFFECTS_LOWTECH".into();
        s.textures = vec![("TexSlot9".into(), "a/pic_diff.tif".into())];
        assert_eq!(static_screen_pic(&s), Some("a/pic_diff.tif"));
        assert!(!undrawn_features(&s, &mut |_, _| None).contains(&"static-screen".to_string()));
        s.textures = vec![("TexSlot9".into(), "$RenderToTexture".into())];
        assert_eq!(static_screen_pic(&s), None);
        s.textures.clear();
        assert!(undrawn_features(&s, &mut |_, _| None).contains(&"static-screen".to_string()));
        let mut l = mtl_stub();
        l.shader = "LayerBlend_V2".into();
        l.gen_mask = "%IRIDESCENCE".into();
        assert!(!undrawn_features(&l, &mut |_, _| None).contains(&"lb-iridescence".to_string()));
    }

    #[test]
    fn organic_is_coloured_by_the_macro_diffuse_never_the_blend_map() {
        let mut o = mtl_stub();
        o.shader = "Organic".into();
        o.diffuse_tex = Some("rock/made_up_blend.dds".into());
        o.textures = vec![("TexSlot1".into(), "rock/made_up_blend.dds".into())];
        assert_eq!(colour_texture(&o, false), None);
        o.textures
            .push(("TexSlot11".into(), "rock/made_up_diff.dds".into()));
        assert_eq!(colour_texture(&o, false), Some("rock/made_up_diff.dds"));
        let mut h = mtl_stub();
        h.diffuse_tex = Some("plain_diff.dds".into());
        assert_eq!(colour_texture(&h, false), Some("plain_diff.dds"));
        assert_eq!(colour_texture(&h, true), None);
    }

    #[test]
    fn a_hair_material_hands_on_its_lobe_and_opacity_numbers() {
        let mut s = mtl_stub();
        s.shader = "HairPBR".into();
        s.params = [
            ("BaseMelanin", "0.5"),
            ("Smoothness", "0.6"),
            ("SpecularVariation", "0.25"),
            ("AmbientOcclusion", "2"),
            ("OpacityMipScale", "3"),
        ]
        .map(|(k, v)| (k.into(), v.into()))
        .to_vec();
        let h = hairpbr_params(&s).unwrap();
        assert_eq!((h.lit, h.mip), ([0.6, 0.0, 0.25, 2.0], 3.0));
    }

    fn mtl_stub() -> SubMaterial {
        SubMaterial {
            name: String::new(),
            shader: "Illum".into(),
            surface: String::new(),
            gen_mask: String::new(),
            textures: vec![],
            tiles: vec![],
            texmods: vec![],
            layers: vec![],
            params: vec![],
            diffuse: [1.0; 3],
            opacity: 1.0,
            emissive: [0.0; 3],
            specular: [0.04; 3],
            shininess: 0.0,
            alpha_test: 0.0,
            glow: 0.0,
            glow_amount: None,
            flags: 0,
            diffuse_tex: None,
            default_palette: String::new(),
            lone: false,
        }
    }
}

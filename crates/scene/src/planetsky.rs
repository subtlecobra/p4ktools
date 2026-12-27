//! Atmosphere, ocean and cloud parameters of a planet body, for the globe viewer.
//!
//! This module only gathers the parameters of the `.ale` definition (`atmoParams`, `oceanParams`, `cloudParams`, `volCloudParams`), the ocean
//! material's colours and the archive paths of the cloud maps.  It never invents a value: a missing block is `null`, a texture the archive
//! does not hold is reported in `missing`.

use p4k::P4k;
use p4k_formats::mtl;
use serde_json::{json, Map, Value};

/// A `.tif` / `.dds` name from the definition (`textures/planets/...`) as the archive path of the `.dds`, if it exists.
pub fn dds_path(p4k: &P4k, p: &str) -> Option<String> {
    let p = p.replace('\\', "/");
    if p.trim().is_empty() {
        return None;
    }
    let stem = p.rsplit_once('.').map_or(p.as_str(), |x| x.0);
    p4k.find_path(&format!("{}.dds", stem), ".dds")
        .map(|e| e.name.to_string())
}

/// The parameter blocks of a definition, without any archive lookups (pure, unit tested).
///
/// * `atmosphere`: `atmoParams` as is when `General.AtmoHeight > 0`, else `null`.
/// * `ocean`: `{enabled, frozen, oceanRadius, fogDensity, material}`; `oceanRadius` is read as metres relative to the zero of the height formula
///   (INFERRED, see the doc).
/// * `thin`: `cloudParams` when `General.Enabled`, else `null` (the thin global-map layer, engine pass `PlanetAtmospherics@CloudPassPS`).
/// * `vol`: `volCloudParams` when `General.Enabled`, else `null` (volumetric clouds, `PlanetVolumetricClouds@RaymarchPassCS`).
pub fn sky_params(def: &Value) -> Value {
    let d = &def["data"];
    let atmo = &d["atmoParams"];
    let atmosphere = if atmo["General"]["AtmoHeight"]
        .as_f64()
        .is_some_and(|h| h > 0.0)
    {
        atmo.clone()
    } else {
        Value::Null
    };
    let oc = &d["oceanParams"];
    let ocean = if oc["General"].is_object() {
        json!({
            "enabled": oc["General"]["Enabled"].as_bool().unwrap_or(false),
            "frozen": oc["General"]["Frozen"].as_bool().unwrap_or(false),
            "oceanRadius": oc["Geometry"]["OceanRadius"],
            "fogDensity": oc["Effects"]["fogDensity"],
            "material": oc["Geometry"]["MaterialOceanPlanet"],
        })
    } else {
        Value::Null
    };
    let on = |v: &Value| v["General"]["Enabled"].as_bool().unwrap_or(false);
    json!({
        "atmosphere": atmosphere,
        "ocean": ocean,
        "thin": if on(&d["cloudParams"]) { d["cloudParams"].clone() } else { Value::Null },
        "vol": if on(&d["volCloudParams"]) { d["volCloudParams"].clone() } else { Value::Null },
    })
}

/// A number of a material's public parameters; `null` when it gives none.
pub(crate) fn number(sm: &mtl::SubMaterial, key: &str) -> Value {
    sm.params
        .iter()
        .find(|(n, _)| n == key)
        .and_then(|(_, v)| v.trim().parse::<f64>().ok())
        .map_or(Value::Null, |v| json!(v))
}

/// A colour of a material's public parameters, `[r, g, b]`; `null` when it gives none.
pub(crate) fn colour(sm: &mtl::SubMaterial, key: &str) -> Value {
    let v: Vec<f64> = sm
        .params
        .iter()
        .find(|(n, _)| n == key)
        .map(|(_, v)| v.split(',').filter_map(|x| x.trim().parse().ok()).collect())
        .unwrap_or_default();
    if v.len() == 3 {
        json!(v)
    } else {
        Value::Null
    }
}

/// The shader of the material of a frozen ocean.
pub const FROZEN_OCEAN_SHADER: &str = "FrozenOcean";
/// The texture slots of a frozen ocean's material that hold the cracks of its ice and the noise its snow lies by.
pub const ICE_CRACKS_SLOT: &str = "TexSlot3";
pub const ICE_NOISE_SLOT: &str = "TexSlot12";

/// The ice numbers of a frozen ocean's material: `{ tiling, crack_opacity, roughness, snow_threshold, snow_falloff, snow_tint, distance_colour, cracks, noise }`
/// (`IceGroundTiling`, `CrackOpacity`, `IceRoughness`, `SnowMaskThreshold`, `SnowMaskFalloff`, `SnowTintColor`, `DistanceOceanColor`; a value the material does not give
/// is `null`), and the archive paths of the pictures in `ICE_CRACKS_SLOT` and `ICE_NOISE_SLOT` (`null` when it names none or the archive does not
/// hold one). `null` for a material of another shader.
pub fn ocean_ice(sm: &mtl::SubMaterial, cracks: Option<String>, noise: Option<String>) -> Value {
    if sm.shader != FROZEN_OCEAN_SHADER {
        return Value::Null;
    }
    let num = |k: &str| number(sm, k);
    json!({
        "tiling": num("IceGroundTiling"), "crack_opacity": num("CrackOpacity"), "roughness": num("IceRoughness"),
        "snow_threshold": num("SnowMaskThreshold"), "snow_falloff": num("SnowMaskFalloff"), "snow_tint": colour(sm, "SnowTintColor"),
        "distance_colour": colour(sm, "DistanceOceanColor"),
        "cracks": cracks, "noise": noise,
    })
}

/// The texture slot of the ocean material that holds its normal map (the material of a body that names none uses the shader's own).
pub const OCEAN_NORMAL_SLOT: &str = "TexSlot2";

/// The wave numbers of an ocean material: `{ tiling, intensity, detail_tiling, detail_strength, normal }` (`WaveTiling`, `WaveIntensityXY`,
/// `WaveDetailTiling`, `WaveDetailStrength`; a number the material does not give is `null`), and `normal`, the archive path of the normal map
/// the material names in `OCEAN_NORMAL_SLOT` (`null` when it names none or the archive does not hold it).
pub fn ocean_waves(sm: &mtl::SubMaterial, normal: Option<String>) -> Value {
    let num = |k: &str| number(sm, k);
    json!({"tiling": num("WaveTiling"), "intensity": num("WaveIntensityXY"), "detail_tiling": num("WaveDetailTiling"), "detail_strength": num("WaveDetailStrength"), "normal": normal})
}

/// The texture slot of the ocean material that holds its foam picture.
pub const OCEAN_FOAM_SLOT: &str = "TexSlot3";

/// The foam numbers of an ocean material: `{ global_amount, shore_amount, contact_amount, crest_amount, whiteness, uv_scale, bubbles_scale,
/// distance_falloff, texture }` (`FoamGlobalAmount`, `FoamShoreAmount`, `ContactFoamAmount`, `FoamCrestAmount`, `FoamWhiteness`, `UVScaleFoam`,
/// `UVScaleFoamBubbles`, `ShorelineDistanceFalloff`; a number the material does not give is `null`), and `texture`, the archive path of the foam
/// picture the material names in `OCEAN_FOAM_SLOT` (`null` when it names none or the archive does not hold it).
pub fn ocean_foam(sm: &mtl::SubMaterial, texture: Option<String>) -> Value {
    let num = |k: &str| number(sm, k);
    json!({
        "global_amount": num("FoamGlobalAmount"), "shore_amount": num("FoamShoreAmount"), "contact_amount": num("ContactFoamAmount"), "crest_amount": num("FoamCrestAmount"),
        "whiteness": num("FoamWhiteness"), "uv_scale": num("UVScaleFoam"), "bubbles_scale": num("UVScaleFoamBubbles"), "distance_falloff": num("ShorelineDistanceFalloff"),
        "texture": texture,
    })
}

/// `sky_params` plus archive lookups: `ocean.ice` (see `ocean_ice`), `ocean.colors` (the ocean material's `Diffuse`, `WaterShorelineTintColor`, `WaterSurfaceColorVariation`,
/// linear RGB as stored) and `maps` = `{thin, gpm, types}` archive paths (`null` when absent) with `missing` naming the ones the definition
/// names but the archive does not hold.
pub fn sky_info(p4k: &P4k, def: &Value) -> Value {
    let mut s = sky_params(def);
    let mut missing: Vec<String> = vec![];
    let mut maps = Map::new();
    let mut find = |key: &str, name: &Value| {
        let n = name.as_str().unwrap_or("");
        let r = dds_path(p4k, n);
        if r.is_none() && !n.is_empty() {
            missing.push(format!("{}: {}", key, n));
        }
        maps.insert(key.to_string(), json!(r));
    };
    if s["thin"].is_object() {
        find(
            "thin",
            &def["data"]["cloudParams"]["Textures"]["globalCloudsMap"],
        );
    }
    if s["vol"].is_object() {
        let t = &def["data"]["volCloudParams"]["Textures"];
        find("gpm", &t["GlobalPropertyMap"]);
        find("types", &t["CloudTypeMap"]);
    }
    if s["ocean"].is_object() {
        if let Some(path) = s["ocean"]["material"].as_str().filter(|p| !p.is_empty()) {
            // EMPIRICAL: the definition names the material with or without the `.mtl` extension
            let path_ext = if path.to_lowercase().ends_with(".mtl") {
                path.to_string()
            } else {
                format!("{}.mtl", path)
            };
            let sub = p4k
                .find_path(&path_ext, ".mtl")
                .and_then(|e| p4k.read(e).ok())
                .and_then(|b| mtl::parse_mtl(&b).ok())
                .and_then(|v| v.into_iter().next());
            match sub {
                Some(sm) => {
                    s["ocean"]["colors"] = json!({"diffuse": sm.diffuse, "shoreline": colour(&sm, "WaterShorelineTintColor"), "variation": colour(&sm, "WaterSurfaceColorVariation"), "shader": sm.shader});
                    s["ocean"]["waves"] = ocean_waves(
                        &sm,
                        dds_path(p4k, sm.texture(OCEAN_NORMAL_SLOT).unwrap_or("")),
                    );
                    s["ocean"]["foam"] = ocean_foam(
                        &sm,
                        dds_path(p4k, sm.texture(OCEAN_FOAM_SLOT).unwrap_or("")),
                    );
                    let slot = |name: &str| dds_path(p4k, sm.texture(name).unwrap_or(""));
                    s["ocean"]["ice"] = ocean_ice(&sm, slot(ICE_CRACKS_SLOT), slot(ICE_NOISE_SLOT));
                }
                None => missing.push(format!("ocean material: {}", path)),
            }
        }
    }
    s["maps"] = Value::Object(maps);
    s["missing"] = json!(missing);
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks_are_null_when_disabled_or_absent() {
        let d = json!({"data": {
            "atmoParams": {"General": {"AtmoHeight": 5.0}, "Rayleigh": {"Beta": [1.0, 2.0, 3.0]}},
            "oceanParams": {"General": {"Enabled": false, "Frozen": true}, "Geometry": {"OceanRadius": -366.0, "MaterialOceanPlanet": "a.mtl"}},
            "cloudParams": {"General": {"Enabled": false}},
            "volCloudParams": {"General": {"Enabled": true}, "Textures": {"GlobalPropertyMap": "x.tif"}},
        }});
        let s = sky_params(&d);
        assert_eq!(s["atmosphere"]["Rayleigh"]["Beta"][2], 3.0);
        assert_eq!(s["ocean"]["enabled"], false);
        assert_eq!(s["ocean"]["frozen"], true);
        assert_eq!(s["ocean"]["oceanRadius"], -366.0);
        assert!(s["thin"].is_null());
        assert!(s["vol"].is_object());
        let none = sky_params(&json!({"data": {"atmoParams": {"General": {"AtmoHeight": 0.0}}}}));
        assert!(
            none["atmosphere"].is_null()
                && none["ocean"].is_null()
                && none["thin"].is_null()
                && none["vol"].is_null()
        );
    }

    #[test]
    fn an_ocean_material_gives_its_wave_numbers() {
        let sm = mtl::SubMaterial {
            name: String::new(),
            shader: "PlanetOcean".into(),
            surface: String::new(),
            gen_mask: String::new(),
            textures: vec![
                (OCEAN_NORMAL_SLOT.into(), "a/b_ddn.tif".into()),
                (OCEAN_FOAM_SLOT.into(), "a/foam.tif".into()),
            ],
            tiles: vec![],
            texmods: vec![],
            layers: vec![],
            params: vec![
                ("WaveTiling".into(), "2.5".into()),
                ("WaveIntensityXY".into(), "0.7".into()),
                ("WaveDetailTiling".into(), "oops".into()),
                ("FoamShoreAmount".into(), "1.5".into()),
                ("FoamWhiteness".into(), "0.6".into()),
            ],
            diffuse: [0.1, 0.2, 0.3],
            opacity: 1.0,
            emissive: [0.0; 3],
            specular: [0.0; 3],
            shininess: 0.0,
            alpha_test: 0.0,
            glow: 0.0,
            glow_amount: None,
            flags: 0,
            diffuse_tex: None,
            default_palette: String::new(),
            lone: false,
        };
        assert_eq!(sm.texture(OCEAN_NORMAL_SLOT), Some("a/b_ddn.tif"));
        let w = ocean_waves(&sm, Some("x.dds".into()));
        assert_eq!(w["tiling"], 2.5);
        assert_eq!(w["intensity"], 0.7);
        assert!(w["detail_tiling"].is_null() && w["detail_strength"].is_null());
        assert_eq!(w["normal"], "x.dds");
    }

    #[test]
    fn an_ocean_material_gives_its_foam_numbers() {
        let sm = mtl::SubMaterial {
            name: String::new(),
            shader: "PlanetOcean".into(),
            surface: String::new(),
            gen_mask: String::new(),
            textures: vec![(OCEAN_FOAM_SLOT.into(), "a/foam.tif".into())],
            tiles: vec![],
            texmods: vec![],
            layers: vec![],
            params: vec![
                ("FoamShoreAmount".into(), "1.5".into()),
                ("FoamWhiteness".into(), "0.6".into()),
                ("UVScaleFoam".into(), "x".into()),
            ],
            diffuse: [0.0; 3],
            opacity: 1.0,
            emissive: [0.0; 3],
            specular: [0.0; 3],
            shininess: 0.0,
            alpha_test: 0.0,
            glow: 0.0,
            glow_amount: None,
            flags: 0,
            diffuse_tex: None,
            default_palette: String::new(),
            lone: false,
        };
        assert_eq!(sm.texture(OCEAN_FOAM_SLOT), Some("a/foam.tif"));
        let f = ocean_foam(&sm, Some("x.dds".into()));
        assert_eq!(f["shore_amount"], 1.5);
        assert_eq!(f["whiteness"], 0.6);
        assert!(f["uv_scale"].is_null() && f["global_amount"].is_null());
        assert_eq!(f["texture"], "x.dds");
    }

    #[test]
    fn a_frozen_ocean_material_gives_its_ice_numbers() {
        let mut sm = mtl::SubMaterial {
            name: String::new(),
            shader: FROZEN_OCEAN_SHADER.into(),
            surface: String::new(),
            gen_mask: String::new(),
            textures: vec![],
            tiles: vec![],
            texmods: vec![],
            layers: vec![],
            params: vec![
                ("IceGroundTiling".into(), "6".into()),
                ("SnowTintColor".into(), "0.5,0.5,0.5".into()),
            ],
            diffuse: [0.0; 3],
            opacity: 1.0,
            emissive: [0.0; 3],
            specular: [0.0; 3],
            shininess: 0.0,
            alpha_test: 0.0,
            glow: 0.0,
            glow_amount: None,
            flags: 0,
            diffuse_tex: None,
            default_palette: String::new(),
            lone: false,
        };
        let ice = ocean_ice(&sm, Some("c.dds".into()), None);
        assert_eq!(ice["tiling"], 6.0);
        assert_eq!(ice["snow_tint"], json!([0.5, 0.5, 0.5]));
        assert!(ice["roughness"].is_null() && ice["noise"].is_null());
        assert_eq!(ice["cracks"], "c.dds");
        sm.shader = "PlanetOcean".into();
        assert!(ocean_ice(&sm, None, None).is_null());
    }
}

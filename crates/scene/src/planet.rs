//! Planet bodies: where a body's definition, elevation and colour live, and the readers for them.
//!
//! Evidence (EMPIRICAL, live archive 2026-11, nothing here is checked against the engine unless a line says CONFIRMED):
//! * A body is the container `Data/ObjectContainers/PU/system/<system>/<id>.socpak` (`stanton2b` = Daymar), or `.../<id>/<id>.socpak`
//!   in a folder of its own (EMPIRICAL: Delamar).  Its `<id>.ale` member is the
//!   planet definition: a `CrChF` chunk file whose payload is one JSON document `{version, GUID, data: {General, atmoParams, cloudParams,
//!   volCloudParams, oceanParams, terrainHeightMapParams, areas, colour LUTs, splatMap ...}}` (version 21, 12 MB for Daymar).  `GUID` equals
//!   the `EntityCryGUID` of the body's `pivot.entxml` (ProceduralEntity).
//! * `General.tSphere.fPlanetTerrainRadius` is the radius in metres (295000 for Daymar, equal to `planetRadius` in the container XML).
//! * The global maps live in `Data/Textures/planets/global/<system>/<id>/<id>_global_<kind>.dds`: `elev` is a 512 x 512 R16 UNORM image
//!   (value 32767 = the lowest texel on Daymar; moons name it `<id>_global_elev`, big planets `<id>_elev`, found through the terrain material, see [`resolve_maps`]), `starmap_diff` a colour image, `clim` the climate map, `splat` a R8 index map, `ddn` a normal map.
//!   Equirectangular layout (longitude across, latitude down) is read from the image content (pole streaks), not from the engine.
//! * The metres per elevation unit are NOT known; the page treats `fScaleH` as an INFERRED guess (see the doc).
//!
//! `read_ale` / `ale_summary` / `list_bodies` are pure on bytes / names so they are unit tested without the archive.

use p4k::P4k;
use p4k_formats::dds;
use p4k_formats::png::png_rgba;
use p4k_formats::socpak::SocZip;
use serde_json::value::RawValue;
use serde_json::{json, Value};
use std::collections::BTreeMap;

use crate::textures::DdsTexture;

/// One body: a folder `planets/global/<system>/<id>/` in the textures.
#[derive(Debug, Clone, PartialEq)]
pub struct BodyFiles {
    /// lower case system key (`stanton`)
    pub system: String,
    /// lower case body id (`stanton2b`)
    pub id: String,
}

/// Where the system containers and the bodies are kept.
const SYSTEM_FOLDER: &str = "Data/ObjectContainers/PU/system";

impl BodyFiles {
    /// The body's container straight under its system's folder.
    pub fn container(&self) -> String {
        format!("{SYSTEM_FOLDER}/{}/{}.socpak", self.system, self.id)
    }

    /// Where the body's container may be, in the order they are looked for: [`BodyFiles::container`], then a folder of the body's own.
    pub fn containers(&self) -> [String; 2] {
        [
            self.container(),
            format!("{SYSTEM_FOLDER}/{}/{id}/{id}.socpak", self.system, id = self.id),
        ]
    }

    /// The body's container in the archive.
    pub(crate) fn entry<'a>(&self, p4k: &'a P4k) -> Result<&'a p4k::Entry, String> {
        let names = self.containers();
        names
            .iter()
            .find_map(|name| p4k.get(name))
            .ok_or_else(|| format!("{} is not in the archive", names.join(" or ")))
    }
}

/// Candidate bodies from archive paths: every `.../planets/global/<system>/<id>/<file>` folder (case-insensitive).  Folders that are not
/// bodies (`stanton4rivers`) are told apart by the caller through [`BodyFiles::container`].
pub fn list_bodies<'a>(names: impl Iterator<Item = &'a str>) -> Vec<BodyFiles> {
    let mut out: Vec<BodyFiles> = vec![];
    for n in names {
        let low = n.replace('\\', "/").to_lowercase();
        let Some(rest) = low.split("/planets/global/").nth(1) else {
            continue;
        };
        let parts: Vec<&str> = rest.split('/').collect();
        if parts.len() == 3 {
            out.push(BodyFiles {
                system: parts[0].to_string(),
                id: parts[1].to_string(),
            });
        }
    }
    out.sort_by(|a, b| (&a.system, &a.id).cmp(&(&b.system, &b.id)));
    out.dedup();
    out
}

/// The texture files a body's terrain material names, resolved against the archive (`None` = the material names a file that is not there,
/// or names none).  EMPIRICAL: `General.tSphere.sMaterialTerrainPlanet` is a `PlanetTerrain` material whose TexSlot3 = splat (R8 index map),
/// TexSlot4 = climate map, TexSlot8 = elevation (`<id>_global_elev` on moons, `<id>_elev` on big planets; Pyro's `pyro1_elev` is named but
/// absent, ArcCorp's material points at Daymar's file).  The colour map is the diffuse of the sibling `<id>_starmap.mtl`.
/// The terrain material's archive path, with `.mtl` added when the definition leaves it out (EMPIRICAL: Nyx 1, Pyro 5b and Ellis 3 name
/// their material without the extension; `P4k::find_path` needs the full name).
pub fn terrain_material_path(def: &Value) -> String {
    let p = def["data"]["General"]["tSphere"]["sMaterialTerrainPlanet"]
        .as_str()
        .unwrap_or("")
        .replace('\\', "/");
    if p.is_empty() || p.to_lowercase().ends_with(".mtl") {
        p
    } else {
        format!("{}.mtl", p)
    }
}

/// `(TexSlotN, file)` pairs of the body's terrain material (`General.tSphere.sMaterialTerrainPlanet`), empty when it cannot be read.
pub fn terrain_material_slots(p4k: &P4k, def: &Value) -> Vec<(String, String)> {
    let Some(e) = p4k.find_path(&terrain_material_path(def), ".mtl") else {
        return vec![];
    };
    let Ok(d) = p4k.read(e) else { return vec![] };
    p4k_formats::mtl::parse_mtl(&d)
        .map(|v| v.into_iter().flat_map(|m| m.textures).collect())
        .unwrap_or_default()
}

pub fn resolve_maps(p4k: &P4k, def: &Value, b: &BodyFiles) -> Value {
    let mtl_path = terrain_material_path(def);
    let full = |p: &str| -> Option<String> {
        let stem = p.rsplit_once('.').map_or(p, |x| x.0);
        p4k.find_path(&format!("{}.dds", stem), ".dds")
            .map(|e| e.name.to_string())
    };
    let slots = |mtl: &str| -> Vec<(String, String)> {
        let Some(e) = p4k.find_path(mtl, ".mtl") else {
            return vec![];
        };
        let Ok(d) = p4k.read(e) else { return vec![] };
        p4k_formats::mtl::parse_mtl(&d)
            .map(|v| v.into_iter().flat_map(|m| m.textures).collect())
            .unwrap_or_default()
    };
    let tex = terrain_material_slots(p4k, def);
    let get = |slot: &str| {
        tex.iter()
            .find(|(k, _)| k == slot)
            .and_then(|(_, f)| full(f))
    };
    // a definition of the older form has no elevation map in its material: it names a raw one itself (EMPIRICAL: Delamar)
    let raw_height = || {
        let name = def["data"]["General"]["tSphere"]["sHMWorld"]
            .as_str()
            .filter(|n| !n.is_empty())?;
        p4k.find_path(&name.replace('\\', "/"), RAW_HEIGHT)
            .map(|e| e.name.to_string())
    };
    let star_mtl = mtl_path
        .strip_suffix(".mtl")
        .map(|s| format!("{}_starmap.mtl", s))
        .unwrap_or_default();
    let star = slots(&star_mtl)
        .into_iter()
        .find(|(k, _)| k == "TexSlot1")
        .and_then(|(_, f)| full(&f));
    // a file in another body's folder is a borrowed placeholder (ArcCorp and Crusader name Daymar's elevation map): not this body's data
    let own = format!("/global/{}/{}/", b.system, b.id);
    let mut out = serde_json::Map::new();
    let mut borrowed = serde_json::Map::new();
    for (k, v) in [
        ("elev", get("TexSlot8").or_else(raw_height)),
        ("clim", get("TexSlot4")),
        ("splat", get("TexSlot3")),
        ("starmap", star),
    ] {
        match v {
            Some(p) if !p.to_lowercase().contains(&own) => {
                borrowed.insert(k.into(), json!(p));
                out.insert(k.into(), Value::Null);
            }
            v => {
                out.insert(k.into(), json!(v));
            }
        }
    }
    out.insert("borrowed".into(), Value::Object(borrowed));
    Value::Object(out)
}

fn u32_at(d: &[u8], o: usize) -> Option<usize> {
    Some(u32::from_le_bytes(d.get(o..o + 4)?.try_into().ok()?) as usize)
}

/// The JSON payload of a `CrChF` chunk file.  EMPIRICAL layout: `"CrChF"` + 3 bytes, u32 chunk count at 8, u32 table offset at 12 (0x10),
/// then 16-byte entries `{u16 type, u16 version, u32 id, u32 size, u32 offset}`; the planet definition is the chunk whose data starts with `{`.
pub fn read_ale(d: &[u8]) -> Result<Value, String> {
    serde_json::from_slice(json_chunk(d)?).map_err(|e| format!("planet JSON: {}", e))
}

/// [`read_ale`] without the keys of `data` named in `skip`, whose values are passed over unread: the splat map and the random offsets of the
/// biggest body are 42 million numbers, over a gigabyte as a `Value`.
pub fn read_ale_without(d: &[u8], skip: &[&str]) -> Result<Value, String> {
    type Raw<'a> = BTreeMap<&'a str, &'a RawValue>;
    let json = |e: serde_json::Error| format!("planet JSON: {}", e);
    let top: Raw = serde_json::from_slice(json_chunk(d)?).map_err(json)?;
    let mut out = serde_json::Map::new();
    for (key, raw) in top {
        let value = if key == "data" {
            let data: Raw = serde_json::from_str(raw.get()).map_err(json)?;
            let kept = data
                .into_iter()
                .filter(|(k, _)| !skip.contains(k))
                .map(|(k, v)| Ok((k.to_owned(), serde_json::from_str(v.get()).map_err(json)?)));
            Value::Object(kept.collect::<Result<_, String>>()?)
        } else {
            serde_json::from_str(raw.get()).map_err(json)?
        };
        out.insert(key.to_owned(), value);
    }
    Ok(Value::Object(out))
}

fn json_chunk(d: &[u8]) -> Result<&[u8], String> {
    if d.get(..5) != Some(b"CrChF") {
        return Err("not a CrChF file".into());
    }
    let (n, table) = (u32_at(d, 8).ok_or("short")?, u32_at(d, 12).ok_or("short")?);
    for i in 0..n.min(64) {
        let e = table + i * 16;
        let (size, off) = (
            u32_at(d, e + 8).ok_or("short table")?,
            u32_at(d, e + 12).ok_or("short table")?,
        );
        let Some(chunk) = d.get(off..off + size) else {
            continue;
        };
        if chunk.first() == Some(&b'{') {
            return Ok(chunk);
        }
    }
    Err("no JSON chunk".into())
}

/// The small, page-relevant part of a definition (the big arrays - splat map, LUTs, areas - stay out).
pub fn ale_summary(v: &Value) -> Value {
    let d = &v["data"];
    let g = &d["General"];
    let layers: Vec<Value> = g["textureLayers"]["groundLayers"]
        .as_array()
        .map(|a| a.iter().map(|l| json!({"texture": l["textureName"], "surface": l["surfaceTypeName"], "bedrock": l["bIsBedrock"]})).collect())
        .unwrap_or_default();
    let brushes: Vec<Value> = g["brushes"]
        .as_array()
        .map(|a| {
            a.iter()
                .map(|b| json!({"name": b["name"], "mode": b["paintMode"], "surfaceA": b["surfaceBrush"]["colorGradient"]["gradientColorA"], "surfaceB": b["surfaceBrush"]["colorGradient"]["gradientColorB"]}))
                .collect()
        })
        .unwrap_or_default();
    json!({
        "version": v["version"], "guid": v["GUID"],
        "sphere": g["tSphere"], "rotationSpeed": g["fRotationSpeed"], "temperatureRange": g["vTemperatureRange"], "rainfallRange": g["vAnnualRainfallRange"],
        "heightMap": d["terrainHeightMapParams"]["General"], "ocean": d["oceanParams"], "atmosphere": d["atmoParams"],
        "cloud": d["cloudParams"]["General"], "volCloud": d["volCloudParams"]["General"],
        "groundLayers": layers, "brushes": brushes, "areas": d["areas"].as_array().map_or(0, |a| a.len()),
        "ecosystems": g["uniqueEcoSystemsGUIDs"].as_array().map_or(0, |a| a.len()),
    })
}

/// Parsed definition of a body, or why there is none.
pub fn read_definition(p4k: &P4k, b: &BodyFiles) -> Result<Value, String> {
    read_ale(&ale_bytes(p4k, b)?)
}

/// The keys of a definition's `data` that hold its big per-texel arrays.
pub const BIG_ARRAYS: [&str; 2] = ["splatMap", "randomOffset"];

/// A definition with [`BIG_ARRAYS`] as bytes: the parameters as [`read_parameters`] gives them, then the splat map and the random offsets
/// (empty when absent). As a `Value` those two are gigabytes on the biggest body.
pub fn read_definition_packed(p4k: &P4k, b: &BodyFiles) -> Result<(Value, [Vec<u8>; 2]), String> {
    read_ale_packed(&ale_bytes(p4k, b)?)
}

/// [`read_definition_packed`] of a `CrChF` chunk file.
pub fn read_ale_packed(d: &[u8]) -> Result<(Value, [Vec<u8>; 2]), String> {
    let parameters = read_ale_without(d, &BIG_ARRAYS)?;
    let json = |e: serde_json::Error| format!("planet JSON: {}", e);
    let top: BTreeMap<&str, &RawValue> = serde_json::from_slice(json_chunk(d)?).map_err(json)?;
    let data: BTreeMap<&str, &RawValue> = match top.get("data") {
        Some(raw) => serde_json::from_str(raw.get()).map_err(json)?,
        None => BTreeMap::new(),
    };
    Ok((
        parameters,
        BIG_ARRAYS.map(|key| {
            data.get(key)
                .map_or_else(Vec::new, |raw| bytes_of(raw.get()))
        }),
    ))
}

/// The bytes of a flat JSON array of whole numbers, read from its text: what is no whole number from 0 is 0, what is over 255 is 255.
/// Empty when the text is no array.
fn bytes_of(text: &str) -> Vec<u8> {
    let Some(inner) = text
        .trim()
        .strip_prefix('[')
        .and_then(|t| t.strip_suffix(']'))
    else {
        return Vec::new();
    };
    if inner.trim().is_empty() {
        return Vec::new();
    }
    inner
        .split(',')
        .map(|v| v.trim().parse::<u64>().unwrap_or(0).min(u64::from(u8::MAX)) as u8)
        .collect()
}

/// [`read_definition`] without [`BIG_ARRAYS`], for what only needs the parameters, the tables and the map names.
pub fn read_parameters(p4k: &P4k, b: &BodyFiles) -> Result<Value, String> {
    read_ale_without(&ale_bytes(p4k, b)?, &BIG_ARRAYS)
}

fn ale_bytes(p4k: &P4k, b: &BodyFiles) -> Result<Vec<u8>, String> {
    let e = b.entry(p4k)?;
    let data = p4k.read(e).map_err(|e| e.to_string())?;
    let z = SocZip::open(&data).map_err(|e| e.to_string())?;
    let member = z
        .namelist()
        .find(|n| n.to_lowercase().ends_with(".ale"))
        .map(String::from)
        .ok_or("the container has no .ale member")?;
    z.read(&member).map_err(|e| e.to_string())
}

/// The extension of a height map without a header.
const RAW_HEIGHT: &str = ".r16";

/// A square raw height map, big-endian u16 (EMPIRICAL: read so, Delamar's placed wrecks and station lie on its ground), as
/// `(width, height, little-endian bytes)`.
fn raw_heights(bytes: &[u8]) -> Result<(usize, usize, Vec<u8>), String> {
    let side = (bytes.len() / 2).isqrt();
    if side == 0 || side * side * 2 != bytes.len() {
        return Err("the raw elevation map is not a square of u16".into());
    }
    Ok((
        side,
        side,
        bytes.as_chunks::<2>().0.iter().flat_map(|&[a, b]| [b, a]).collect(),
    ))
}

/// The elevation map as little-endian u16 bytes: `(width, height, bytes)`.
pub fn elevation(p4k: &P4k, path: &str) -> Result<(usize, usize, Vec<u8>), String> {
    let entry = p4k.get(path).ok_or("no elevation map")?;
    if path.to_ascii_lowercase().ends_with(RAW_HEIGHT) {
        return raw_heights(&p4k.read(entry).map_err(|e| e.to_string())?);
    }
    let tex = DdsTexture::new(p4k, entry, false)?;
    if tex.format.name != "r16" {
        return Err(format!("elevation map is {}, not r16", tex.format.name));
    }
    let i = (0..tex.dims.len())
        .find(|&i| tex.available(i))
        .ok_or("no mip")?;
    let (w, h) = tex.dims[i];
    let bytes = tex.level(i).ok_or("mip unreadable")?;
    if bytes.len() != w * h * 2 {
        return Err("elevation size mismatch".into());
    }
    Ok((w, h, bytes.to_vec()))
}

/// The structure containers a body declares (nested through its locations), each with its **world (body-frame)**
/// placement (the 3x4 `matrix`: pos at m[3]/m[7]/m[11]) and the socpak path of its geometry.
///
/// PROVEN (sc-45, 2026-11-22, follow-up to `5e5a101b`): a planet body's depth-0 `<Child>` are *locations*
/// (`RastarLocationEntity`) at surface radius in the planet-centre frame, and body-local -> planet-centre is the
/// **identity** (no stored surface anchor — the anchors *are* the locations).  Each location's depth-1 `<Child>` are
/// the structures with `pos`/`rot` **relative to the location**; the per-structure world transform is
/// `P = pos_loc + R(rot_loc)*pos_child ; Q = rot_loc*rot_child`.  Flattening `.//Child` mixes the two frames
/// (location vs. location-local) and is wrong — [`p4k_formats::socpak::read_nested_structures`] walks the tree
/// instead.  Daymar's `.altg` is empty, so the body gets no terrain-height re-snap and the authored values are final.
pub fn body_structures(p4k: &P4k, b: &BodyFiles) -> Result<Vec<Value>, String> {
    let e = b.entry(p4k)?;
    let data = p4k.read(e).map_err(|e| e.to_string())?;
    let z = SocZip::open(&data).map_err(|e| e.to_string())?;
    // the body's main metadata is the .xml whose basename matches the body id (e.g. stanton2b.xml)
    let main = z
        .namelist()
        .find(|n| {
            n.to_lowercase().replace('\\', "/").rsplit('/').next() == Some(&format!("{}.xml", b.id))
        })
        .ok_or("no main metadata in the container")?;
    let kids = p4k_formats::socpak::read_nested_structures(&z, main);
    Ok(kids
        .into_iter()
        .filter_map(|c| {
            c.container
                .map(|path| json!({ "path": path, "name": c.name, "guid": c.guid, "m": c.matrix }))
        })
        .collect())
}

/// The body's depth-0 locations (settlements, outposts, crash sites, orbital clusters ...) with their planet-centre-frame
/// placements and structure counts; see [`p4k_formats::socpak::read_locations`].
pub fn body_locations(p4k: &P4k, b: &BodyFiles) -> Result<Vec<Value>, String> {
    let e = b.entry(p4k)?;
    let data = p4k.read(e).map_err(|e| e.to_string())?;
    let z = SocZip::open(&data).map_err(|e| e.to_string())?;
    let main = z
        .namelist()
        .find(|n| {
            n.to_lowercase().replace('\\', "/").rsplit('/').next() == Some(&format!("{}.xml", b.id))
        })
        .ok_or("no main metadata in the container")?;
    Ok(p4k_formats::socpak::read_locations(&z, main))
}

/// A map from `resolve_maps` as PNG at the largest level up to `max` pixels.
pub fn map_png(p4k: &P4k, path: &str, max: usize) -> Option<Vec<u8>> {
    let (w, h, rgba) = map_rgba(p4k, path, max)?;
    Some(png_rgba(w as u32, h as u32, &rgba))
}

/// The pixels `map_png` encodes, as (width, height, RGBA).
pub(crate) fn map_rgba(p4k: &P4k, path: &str, max: usize) -> Option<(usize, usize, Vec<u8>)> {
    let tex = DdsTexture::new(p4k, p4k.get(path)?, false).ok()?;
    if !dds::DECODABLE.contains(&tex.format.name) {
        return None;
    }
    let i = (0..tex.dims.len())
        .find(|&i| tex.available(i) && tex.dims[i].0.max(tex.dims[i].1) <= max)
        .or_else(|| (0..tex.dims.len()).rev().find(|&i| tex.available(i)))?;
    let (w, h) = tex.dims[i];
    let rgba = dds::decode(tex.format.name, &tex.level(i)?, w, h).ok()?;
    Some((w, h, rgba))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terrain_material_path_adds_the_missing_extension() {
        let def =
            |p: &str| json!({"data": {"General": {"tSphere": {"sMaterialTerrainPlanet": p}}}});
        assert_eq!(
            terrain_material_path(&def("Textures/planets/global/nyx/nyx1/nyx1")),
            "Textures/planets/global/nyx/nyx1/nyx1.mtl"
        );
        assert_eq!(
            terrain_material_path(&def("textures\\a\\b.MTL")),
            "textures/a/b.MTL"
        );
        assert_eq!(terrain_material_path(&json!({})), "");
    }

    #[test]
    fn lists_body_folders() {
        let names = [
            "Data/Textures/planets/global/stanton/stanton2b/stanton2b_global_elev.dds",
            "Data/Textures/planets/global/stanton/stanton2b/stanton2b_global_clim.dds",
            "Data/Textures/planets/global/stanton/stanton4/stanton4_elev.dds",
            "Data/Textures/planets/global/default/default_global_elev.dds",
            "Data/Textures/planets/global_data_offset_512.dds",
        ];
        let v = list_bodies(names.iter().copied());
        assert_eq!(
            v.iter().map(|b| b.id.as_str()).collect::<Vec<_>>(),
            ["stanton2b", "stanton4"]
        );
        assert_eq!(
            v[0].container(),
            "Data/ObjectContainers/PU/system/stanton/stanton2b.socpak"
        );
    }

    #[test]
    fn a_body_may_be_filed_in_a_folder_of_its_own() {
        let body = BodyFiles {
            system: "nyx".into(),
            id: "delamar".into(),
        };
        assert_eq!(
            body.containers(),
            [
                "Data/ObjectContainers/PU/system/nyx/delamar.socpak",
                "Data/ObjectContainers/PU/system/nyx/delamar/delamar.socpak",
            ]
        );
    }

    #[test]
    fn a_raw_elevation_map_is_a_square_of_big_endian_values() {
        assert_eq!(
            raw_heights(&[1, 2, 3, 4, 5, 6, 7, 8]),
            Ok((2, 2, vec![2, 1, 4, 3, 6, 5, 8, 7]))
        );
        assert!(raw_heights(&[1, 2, 3, 4]).is_err());
        assert!(raw_heights(&[]).is_err());
    }

    fn chunk_file(json: &str) -> Vec<u8> {
        let mut d = b"CrChF\x07\0\0".to_vec();
        d.extend(1u32.to_le_bytes());
        d.extend(0x10u32.to_le_bytes());
        d.extend([0x11, 0, 0x15, 0]);
        d.extend(2u32.to_le_bytes());
        d.extend((json.len() as u32).to_le_bytes());
        d.extend(0x20u32.to_le_bytes());
        d.extend(json.as_bytes());
        d
    }

    #[test]
    fn skipped_arrays_are_not_read() {
        let file = chunk_file(r#"{"GUID":"g","data":{"splatMap":[1,2],"General":{"a":1}}}"#);
        assert_eq!(
            read_ale_without(&file, &BIG_ARRAYS).unwrap(),
            json!({"GUID":"g","data":{"General":{"a":1}}})
        );
    }

    #[test]
    fn the_big_arrays_are_read_as_bytes() {
        let file =
            chunk_file(r#"{"GUID":"g","data":{"splatMap":[1, 300,-2,1.5,7],"General":{"a":1}}}"#);
        let (v, [splat, offsets]) = read_ale_packed(&file).unwrap();
        assert_eq!(v, json!({"GUID":"g","data":{"General":{"a":1}}}));
        assert_eq!(splat, [1, 255, 0, 0, 7]);
        assert!(offsets.is_empty());
        assert_eq!(bytes_of("[ ]"), Vec::<u8>::new());
        assert_eq!(bytes_of("{}"), Vec::<u8>::new());
    }

    #[test]
    fn reads_the_json_chunk_and_summarises() {
        let j = r#"{"version":21,"GUID":"g","data":{"General":{"tSphere":{"fPlanetTerrainRadius":1000.0},"textureLayers":{"groundLayers":[{"textureName":"a/b.dds","surfaceTypeName":"sand","bIsBedrock":false}]}},"areas":[1,2]}}"#;
        let v = read_ale(&chunk_file(j)).unwrap();
        let s = ale_summary(&v);
        assert_eq!(s["sphere"]["fPlanetTerrainRadius"], 1000.0);
        assert_eq!(s["groundLayers"][0]["surface"], "sand");
        assert_eq!(s["areas"], 2);
        assert!(read_ale(b"nope").is_err());
    }
}

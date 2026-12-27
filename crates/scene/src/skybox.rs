//! The skybox of a star system: the nebula and star field brushes of `<system>_skybox.socpak`, read from the archive for a viewer to draw.
//!
//! The container has no `.soc`: its `.ale` is a CrChF file whose chunk type 0x10 is the same render-node table as a `.soc`
//! (decoded by `read_render_nodes`), about forty brushes `objects/space/2d/skybox/<system>/...cgf`. The brushes sit at a radius of about
//! 1e12 m, so only their directions matter. Their materials use the `DistanceNebula`, `Particleimposter` and `Starfield` shaders,
//! which are not evaluated here: the diffuse texture (`TexSlot1`) is given for the viewer to draw additively (a viewer choice).
//! The `Starfield` material of the system (`pu_starfield_<system>.mtl`) is given as its parameters and its density-mask cube map.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use p4k::P4k;
use p4k_formats::dds;
use p4k_formats::mtl;
use p4k_formats::png::png_rgba;
use p4k_formats::socpak::{read_render_nodes, SocZip};
use serde_json::{json, Map, Value};

use crate::builder::{self, Options};
use crate::materials::MatRegistry;
use crate::textures::DdsTexture;

/// A picture read once: unset until asked for, then the picture or nothing.
type CachedPicture = Option<Option<Arc<Vec<u8>>>>;

const SYSTEM_FOLDER: &str = "data/objectcontainers/pu/system/";
const CONTAINER_NEEDLE: &str = "skybox";
const CONTAINER_EXTENSION: &str = ".socpak";
const LAYOUT_EXTENSION: &str = ".ale";
const LAYOUT_MAGIC: &[u8] = b"CrChF";
const CHUNK_TABLE_COUNT_AT: usize = 8;
const CHUNK_TABLE_AT: usize = 12;
const CHUNK_ENTRY_BYTES: usize = 16;
const CHUNK_SIZE_AT: usize = 8;
const CHUNK_OFFSET_AT: usize = 12;
const CHUNK_RENDER_NODES: u16 = 0x10;
/// The most chunks of the layout file that are looked at.
const MAX_CHUNKS: usize = 64;
const STARFIELD_FOLDER: &str = "Data/Materials/starfield/pu/pu_starfield_";
const MATERIAL_EXTENSION: &str = ".mtl";
const TEXTURE_EXTENSION: &str = ".dds";
const SLOT_DIFFUSE: &str = "TexSlot1";
const SLOT_STARFIELD_CUBE: &str = "TexSlot9";
const SLOT_STARFIELD_BRIGHT: &str = "TexSlot4";
const SLOT_STARFIELD_TINT: &str = "TexSlot7";
/// Triangles a brush mesh is cut to.
const MAX_RENDER_TRIS: usize = 60_000;
/// The side in pixels a cube face is read at when the caller names no other.
pub const CUBE_FACE_PX: usize = 256;
/// The side in pixels a texture is read at when the caller names no other.
pub const TEXTURE_PX: usize = 1024;
const CUBE_FACES: usize = 6;
const VERTEX_FLOATS: usize = 5;
/// The colour of a vertex of a mesh with no vertex colours.
const WHITE: [u8; 4] = [u8::MAX; 4];

/// A brush of the skybox container.
#[derive(Debug, Clone, PartialEq)]
pub struct SkyNode {
    /// The geometry file, as the container names it.
    pub geometry: String,
    /// Row-major 3 x 4 placement in the system's frame.
    pub matrix: [f64; 12],
    /// The material file the brush overrides its geometry's with; empty for none.
    pub material: String,
    pub name: String,
}

impl SkyNode {
    pub fn to_json(&self) -> Value {
        json!({"geom": self.geometry, "m": self.matrix, "mtl": self.material, "name": self.name})
    }
}

/// One index range of a brush mesh with the material it is drawn in.
#[derive(Debug, Clone, PartialEq)]
pub struct SkyPart {
    pub first: u32,
    pub count: u32,
    pub shader: String,
    pub diffuse: [f64; 3],
    /// The archive path of the diffuse texture (`.dds`), empty when the material names none.
    pub texture: String,
    pub glow: f64,
    pub opacity: f64,
    pub name: String,
    /// The material's shader flags as it names them (`%ADDITIVE_BLENDING%LARGE_SCALE_SHADOWS`).
    pub mask: String,
    /// The material's public parameters (`DistFadeCloseStart`, `EdgeFadeWidth`, ...).
    pub params: Vec<(String, String)>,
    /// The diffuse texture is stored as sRGB (the game's sampler decodes it to linear; the blocks are served as stored).
    pub srgb: bool,
}

impl SkyPart {
    pub fn to_json(&self) -> Value {
        json!({"first": self.first, "count": self.count, "shader": self.shader, "diffuse": self.diffuse, "texture": self.texture, "glow": self.glow, "opacity": self.opacity, "name": self.name, "mask": self.mask,
            "params": self.params.iter().map(|(k, v)| (k.clone(), json!(v))).collect::<Map<String, Value>>(), "srgb": self.srgb})
    }
}

/// A brush mesh: `u32` vertex count, `u32` index count, per vertex three `f32` of position and two of texture coordinate, then the `u32` indices, then
/// per vertex four bytes of colour (RGBA, the shaders' `COLOR0`; white where the mesh has none).
#[derive(Debug)]
pub struct SkyMesh {
    pub bytes: Vec<u8>,
    pub parts: Vec<SkyPart>,
}

fn u32_at(d: &[u8], o: usize) -> Option<usize> {
    d.get(o..o.checked_add(4)?)
        .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize)
}

fn u16_at(d: &[u8], o: usize) -> Option<u16> {
    d.get(o..o.checked_add(2)?)
        .map(|b| u16::from_le_bytes([b[0], b[1]]))
}

/// The `.dds` archive path a material names a texture by (`.tif` or `.dds`, either slash).
pub fn texture_path(file: &str) -> String {
    let f = file.replace('\\', "/");
    format!(
        "{}{}",
        f.rsplit_once('.').map_or(f.as_str(), |x| x.0),
        TEXTURE_EXTENSION
    )
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// The brushes of `system`'s skybox container (`system` is the lower case key, `stanton`).
pub fn nodes(p4k: &P4k, system: &str) -> Result<Vec<SkyNode>, String> {
    static CACHE: OnceLock<Mutex<HashMap<String, Vec<SkyNode>>>> = OnceLock::new();
    let cache = CACHE.get_or_init(Default::default);
    if let Some(v) = lock(cache).get(system) {
        return Ok(v.clone());
    }
    let dir = format!("{SYSTEM_FOLDER}{system}/");
    let entry = p4k
        .find(CONTAINER_NEEDLE, &[CONTAINER_EXTENSION])
        .find(|e| e.name.to_lowercase().starts_with(&dir))
        .ok_or_else(|| format!("no skybox container for {system}"))?;
    let data = p4k.read(entry).map_err(|e| e.to_string())?;
    let zip = SocZip::open(&data).map_err(|e| e.to_string())?;
    let member = zip
        .namelist()
        .find(|n| n.to_lowercase().ends_with(LAYOUT_EXTENSION))
        .map(String::from)
        .ok_or("no layout member")?;
    let d = zip.read(&member).map_err(|e| e.to_string())?;
    if d.get(..LAYOUT_MAGIC.len()) != Some(LAYOUT_MAGIC) {
        return Err("not a CrChF file".into());
    }
    let (count, table) = (
        u32_at(&d, CHUNK_TABLE_COUNT_AT).ok_or("short")?,
        u32_at(&d, CHUNK_TABLE_AT).ok_or("short")?,
    );
    let mut out = vec![];
    for i in 0..count.min(MAX_CHUNKS) {
        let t = table + i * CHUNK_ENTRY_BYTES;
        let (Some(kind), Some(size), Some(off)) = (
            u16_at(&d, t),
            u32_at(&d, t + CHUNK_SIZE_AT),
            u32_at(&d, t + CHUNK_OFFSET_AT),
        ) else {
            continue;
        };
        if kind != CHUNK_RENDER_NODES {
            continue;
        }
        let Some(chunk) = d.get(off..off.saturating_add(size)) else {
            continue;
        };
        let (entities, _) = read_render_nodes(chunk);
        for e in entities {
            if let Some(geometry) = e.geometry {
                out.push(SkyNode {
                    geometry,
                    matrix: e.matrix,
                    material: e.mtl.unwrap_or_default(),
                    name: e.name,
                });
            }
        }
    }
    lock(cache).insert(system.to_string(), out.clone());
    Ok(out)
}

/// The material files read so far, by their names.
pub(crate) type MatFiles = HashMap<String, Vec<mtl::SubMaterial>>;

/// The sub-material a registry's key (material file and index) names.
pub(crate) fn sub_material<'a>(p4k: &P4k, (file, index): &(String, i64), files: &'a mut MatFiles) -> Option<&'a mtl::SubMaterial> {
    let list = files.entry(file.clone()).or_insert_with(|| {
        p4k.find_path(&format!("{}{MATERIAL_EXTENSION}", file.trim_end_matches(MATERIAL_EXTENSION)), MATERIAL_EXTENSION)
            .and_then(|e| p4k.read(e).ok())
            .and_then(|b| mtl::parse_mtl(&b).ok())
            .unwrap_or_default()
    });
    list.get((*index).max(0) as usize)
}

/// The archive path of a sub-material's diffuse texture, when it names one.
pub(crate) fn diffuse_texture(m: &mtl::SubMaterial) -> Option<String> {
    m.textures.iter().find(|(k, _)| k == SLOT_DIFFUSE).map(|(_, f)| texture_path(f))
}

/// The mesh of one brush geometry with its materials; `material` overrides the geometry's own (empty for none). Kept after the first read.
pub fn mesh(p4k: &P4k, path: &str, material: &str) -> Option<Arc<SkyMesh>> {
    static CACHE: OnceLock<Mutex<HashMap<String, Option<Arc<SkyMesh>>>>> = OnceLock::new();
    let cache = CACHE.get_or_init(Default::default);
    let key = format!("{path}|{material}");
    if let Some(v) = lock(cache).get(&key) {
        return v.clone();
    }
    let built = build(p4k, path, material).map(Arc::new);
    lock(cache).insert(key, built.clone());
    built
}

fn build(p4k: &P4k, path: &str, material: &str) -> Option<SkyMesh> {
    let ext = path.rfind('.').map_or(".cgf", |i| &path[i..]);
    let entry = p4k.find_path(path, ext)?;
    let opts = Options {
        with_render: true,
        with_collision: false,
        max_render_tris: Some(MAX_RENDER_TRIS),
        mtl_override: (!material.is_empty()).then(|| material.to_string()),
        with_frames: false,
    };
    let mut registry = MatRegistry::new(p4k);
    let (_info, parts) = builder::build_scene(p4k, entry, &opts, &mut registry).ok()?;
    let keys = registry.mat_keys();
    let mut files = MatFiles::new();
    let (mut vb, mut ib, mut cb) = (Vec::<u8>::new(), Vec::<u8>::new(), Vec::<u8>::new());
    let (mut nv, mut ni) = (0u32, 0u32);
    let mut out = vec![];
    for p in parts
        .iter()
        .filter(|p| p.kind == "render" && !p.verts.is_empty())
    {
        let (base, first) = (nv, ni);
        vb.reserve(p.verts.len() * VERTEX_FLOATS * 4);
        for (i, v) in p.verts.iter().enumerate() {
            let uv = p.uv.get(i).copied().unwrap_or([0.0, 0.0]);
            for f in [
                v[0] as f32,
                v[1] as f32,
                v[2] as f32,
                uv[0] as f32,
                uv[1] as f32,
            ] {
                vb.extend(f.to_le_bytes());
            }
            cb.extend(p.vc.get(i).copied().unwrap_or(WHITE));
            nv += 1;
        }
        for t in &p.tris {
            if t.iter().any(|&i| i as usize >= p.verts.len()) {
                continue;
            }
            for i in t {
                ib.extend((base + i).to_le_bytes());
                ni += 1;
            }
        }
        if ni == first {
            continue;
        }
        let mut part = SkyPart {
            first,
            count: ni - first,
            shader: String::new(),
            diffuse: [1.0; 3],
            texture: String::new(),
            glow: 0.0,
            opacity: 1.0,
            name: String::new(),
            mask: String::new(),
            params: Vec::new(),
            srgb: false,
        };
        if let Some(sm) = p.mat.and_then(|m| keys.get(&m)).and_then(|k| sub_material(p4k, k, &mut files)) {
            part.shader = sm.shader.clone();
            part.diffuse = sm.diffuse;
            part.opacity = sm.opacity;
            part.glow = sm.glow;
            part.name = sm.name.clone();
            part.mask = sm.gen_mask.clone();
            part.params = sm.params.clone();
            if let Some(texture) = diffuse_texture(sm) {
                part.srgb = stored_srgb(p4k, &texture);
                part.texture = texture;
            }
        }
        out.push(part);
    }
    if ni == 0 {
        return None;
    }
    let mut bytes = Vec::with_capacity(8 + vb.len() + ib.len() + cb.len());
    bytes.extend(nv.to_le_bytes());
    bytes.extend(ni.to_le_bytes());
    bytes.extend(vb);
    bytes.extend(ib);
    bytes.extend(cb);
    Some(SkyMesh { bytes, parts: out })
}

/// `{shader, params: {name: "value"}, cube, masks, bright, tint, glow}` of the system's `Starfield` material: its public parameters, the
/// archive path of its density-mask cube map (`TexSlot9`), of its star point masks (`TexSlot1`, a texture array), of its bright star map
/// (`TexSlot4`) and of its star tint map (`TexSlot7`), and the material's glow. `None` when the system has no such material.
pub fn starfield(p4k: &P4k, system: &str) -> Option<Value> {
    let entry = p4k.find_path(
        &format!("{STARFIELD_FOLDER}{system}{MATERIAL_EXTENSION}"),
        MATERIAL_EXTENSION,
    )?;
    let subs = mtl::parse_mtl(&p4k.read(entry).ok()?).ok()?;
    let m = subs.first()?;
    let params: Map<String, Value> = m
        .params
        .iter()
        .map(|(k, v)| (k.clone(), json!(v)))
        .collect();
    let slot = |name: &str| {
        m.textures
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, f)| texture_path(f))
    };
    Some(
        json!({"shader": m.shader, "params": params, "cube": slot(SLOT_STARFIELD_CUBE), "masks": slot(SLOT_DIFFUSE), "bright": slot(SLOT_STARFIELD_BRIGHT), "tint": slot(SLOT_STARFIELD_TINT), "glow": m.glow}),
    )
}

/// The star sphere of the game's `Starfield` shader: the same non-indexed mesh for every system (EMPIRICAL: 1280 triangles of three
/// vertices of their own, on a sphere of about 1e10 m).
const STAR_SPHERE: &str = "Data/Objects/starfield/default/Starfield_triSphere.cgf";
/// Triangles of the star sphere (a reservation, not a limit).
const STAR_SPHERE_TRIANGLES: usize = 1280;
/// Bytes of a star sphere vertex: three `f32` of unit direction, two of texture coordinate, four of colour (RGBA).
const STAR_VERTEX_BYTES: usize = 24;

/// The star sphere: `u32` vertex count, then per vertex three `f32` of direction (unit length, the radius is dropped), two `f32` of
/// texture coordinate (the layer of the star masks is the integer part of v) and four bytes of colour (RGBA, the shader's `COLOR0`).
/// Every three vertices make a triangle. `None` when the archive has no such mesh. Kept after the first read.
pub fn star_sphere(p4k: &P4k) -> Option<Arc<Vec<u8>>> {
    static CACHE: OnceLock<Mutex<CachedPicture>> = OnceLock::new();
    let cache = CACHE.get_or_init(Default::default);
    if let Some(v) = lock(cache).as_ref() {
        return v.clone();
    }
    let built = build_star_sphere(p4k).map(Arc::new);
    *lock(cache) = Some(built.clone());
    built
}

fn build_star_sphere(p4k: &P4k) -> Option<Vec<u8>> {
    let entry = p4k.find_path(STAR_SPHERE, ".cgf")?;
    let opts = Options {
        with_render: true,
        with_collision: false,
        max_render_tris: None,
        mtl_override: None,
        with_frames: false,
    };
    let mut registry = MatRegistry::new(p4k);
    let (_info, parts) = builder::build_scene(p4k, entry, &opts, &mut registry).ok()?;
    let mut tris = Vec::new();
    for p in parts.iter().filter(|p| p.kind == "render") {
        for t in &p.tris {
            tris.push(t.map(|i| {
                p.verts.get(i as usize).map(|v| {
                    (
                        *v,
                        p.uv.get(i as usize).copied().unwrap_or([0.0; 2]),
                        p.vc.get(i as usize).copied().unwrap_or([255; 4]),
                    )
                })
            }));
        }
    }
    Some(star_sphere_bytes(
        tris.iter().filter_map(|t| Some([t[0]?, t[1]?, t[2]?])),
    ))
}

/// The wire form of the star sphere for triangles of (position, uv, colour) vertices; a vertex of no length is written pointing up.
fn star_sphere_bytes(tris: impl Iterator<Item = [([f64; 3], [f64; 2], [u8; 4]); 3]>) -> Vec<u8> {
    let mut body = Vec::with_capacity(STAR_SPHERE_TRIANGLES * 3 * STAR_VERTEX_BYTES);
    let mut count = 0u32;
    for tri in tris {
        for (v, uv, c) in tri {
            let len = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
            let d = if len > 0.0 {
                [v[0] / len, v[1] / len, v[2] / len]
            } else {
                [0.0, 0.0, 1.0]
            };
            for f in [
                d[0] as f32,
                d[1] as f32,
                d[2] as f32,
                uv[0] as f32,
                uv[1] as f32,
            ] {
                body.extend(f.to_le_bytes());
            }
            body.extend(c);
            count += 1;
        }
    }
    let mut out = Vec::with_capacity(4 + body.len());
    out.extend(count.to_le_bytes());
    out.extend(body);
    out
}

/// One face of a cube map as PNG, at the largest level up to `max` pixels a side. `None` when the file is no cube map or cannot be decoded.
pub fn cube_face_png(p4k: &P4k, path: &str, face: usize, max: usize) -> Option<Vec<u8>> {
    let tex = DdsTexture::new(p4k, p4k.find_path(path, TEXTURE_EXTENSION)?, false).ok()?;
    if tex.faces < CUBE_FACES || face >= tex.faces {
        return None;
    }
    let i = (0..tex.mips)
        .find(|&i| tex.available(i) && tex.dims[i].0.max(tex.dims[i].1) <= max)
        .or_else(|| (0..tex.mips).rev().find(|&i| tex.available(i)))?;
    let (w, h) = tex.dims[i];
    let rgba = dds::decode(tex.format.name, &tex.level_slice(i, face)?, w, h).ok()?;
    Some(png_rgba(w as u32, h as u32, &rgba))
}

/// A texture of the skybox (or of anything else under `.dds`) as PNG, up to `max` pixels a side.
pub fn texture_png(p4k: &P4k, path: &str, max: usize) -> Option<Vec<u8>> {
    let name = p4k.find_path(path, TEXTURE_EXTENSION)?.name.to_string();
    crate::planet::map_png(p4k, &name, max)
}

/// The pixels `texture_png` encodes, as (width, height, RGBA).
pub(crate) fn texture_rgba(p4k: &P4k, path: &str, max: usize) -> Option<(usize, usize, Vec<u8>)> {
    let name = p4k.find_path(path, TEXTURE_EXTENSION)?.name.to_string();
    crate::planet::map_rgba(p4k, &name, max)
}

/// Smallest side of a level kept in a raw block-compressed chain: the viewer's graphics API wants whole blocks.
pub const RAW_MIN_SIDE: usize = 4;
/// The block formats served as they are (the GPU decodes them, so their high dynamic range and mip chain stay).
pub const RAW_FORMATS: [&str; 7] = ["bc6h", "bc6hs", "bc7", "bc3", "bc1", "rgba16f", "bgrx8"];

/// A texture as the game stores it: the compressed blocks of each mip from the largest one up to `max` pixels a side down to
/// the last whole-block level.
pub struct RawTexture {
    pub format: &'static str,
    pub width: usize,
    pub height: usize,
    /// The levels one after another, largest first.
    pub bytes: Vec<u8>,
    /// The byte size of each level.
    pub sizes: Vec<usize>,
    /// The size of the file's largest level, stored or not, and how many levels it has.
    pub native: (usize, usize),
    pub mips: usize,
    /// 1 for a plain picture, 6 for a cube map: each level then holds its six faces one after another (+X -X +Y -Y +Z -Z), `width` and
    /// `height` being those of one face. Another number above one is a texture array: each level holds its layers one after another.
    pub faces: usize,
    /// Whether the colours are stored as sRGB (the game's sampler decodes them to linear light).
    pub srgb: bool,
}

impl RawTexture {
    pub fn to_json(&self) -> Value {
        json!({"format": self.format, "w": self.width, "h": self.height, "sizes": self.sizes, "native": [self.native.0, self.native.1], "mips": self.mips, "faces": self.faces, "srgb": self.srgb})
    }
}

/// Whether the archive's texture is stored as sRGB (false when it cannot be read).
fn stored_srgb(p4k: &P4k, path: &str) -> bool {
    p4k.find_path(path, TEXTURE_EXTENSION)
        .and_then(|e| DdsTexture::new(p4k, e, false).ok())
        .is_some_and(|t| t.format.srgb)
}

/// What a texture is, in words (its format, faces, largest size and levels), for a reader who wonders why it is not served as blocks.
pub fn texture_describe(p4k: &P4k, path: &str) -> String {
    let Some(entry) = p4k.find_path(path, TEXTURE_EXTENSION) else {
        return "no such texture".into();
    };
    let name = entry.name.to_string();
    let Some(entry) = p4k.get(&name) else {
        return "not in the archive".into();
    };
    match DdsTexture::new(p4k, entry, false) {
        Ok(t) => format!(
            "{} with {} face(s), {}x{} and {} levels",
            t.format.name, t.faces, t.width, t.height, t.mips
        ),
        Err(e) => {
            let head = p4k.read(entry).unwrap_or_default();
            let word = |at: usize| {
                head.get(at..at + 4)
                    .map_or(0, |b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
            };
            format!("unreadable ({e}; pixel format flags {:#x}, fourcc {:#x}, {} bits, masks {:#x} {:#x} {:#x} {:#x})", word(80), word(84), word(88), word(92), word(96), word(100), word(104))
        }
    }
}

/// The block data of a texture of one of `RAW_FORMATS`, or None for another format or one with no stored level.
pub fn texture_raw(p4k: &P4k, path: &str, max: usize) -> Option<RawTexture> {
    let name = p4k.find_path(path, TEXTURE_EXTENSION)?.name.to_string();
    let tex = DdsTexture::new(p4k, p4k.get(&name)?, false).ok()?;
    // A cube map or a texture array is served whole (every face or layer of a level together).
    if !RAW_FORMATS.contains(&tex.format.name) {
        return None;
    }
    let first =
        (0..tex.mips).find(|&i| tex.available(i) && tex.dims[i].0.max(tex.dims[i].1) <= max)?;
    let (width, height) = tex.dims[first];
    let mut bytes = Vec::new();
    let mut sizes = Vec::new();
    for i in first..tex.mips {
        let (w, h) = tex.dims[i];
        if w.min(h) < RAW_MIN_SIDE || !tex.available(i) {
            break;
        }
        let Some(level) = tex.level(i) else { break };
        sizes.push(level.len());
        bytes.extend(level);
    }
    (!sizes.is_empty()).then_some(RawTexture {
        format: tex.format.name,
        width,
        height,
        bytes,
        sizes,
        native: (tex.width, tex.height),
        mips: tex.mips,
        faces: tex.faces,
        srgb: tex.format.srgb,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_star_sphere_is_written_as_unit_directions() {
        let v = |p: [f64; 3], c: u8| (p, [0.25, 1.5], [c, 2, 3, 4]);
        let bytes = star_sphere_bytes(
            [[
                v([0.0, 0.0, 10.0], 1),
                v([5.0, 0.0, 0.0], 2),
                v([0.0, 0.0, 0.0], 3),
            ]]
            .into_iter(),
        );
        assert_eq!(&bytes[..4], &3u32.to_le_bytes());
        assert_eq!(bytes.len(), 4 + 3 * STAR_VERTEX_BYTES);
        let f = |o: usize| f32::from_le_bytes([bytes[o], bytes[o + 1], bytes[o + 2], bytes[o + 3]]);
        assert_eq!((f(4), f(8), f(12)), (0.0, 0.0, 1.0));
        assert_eq!((f(16), f(20)), (0.25, 1.5));
        assert_eq!(&bytes[24..28], &[1, 2, 3, 4]);
        assert_eq!(f(4 + STAR_VERTEX_BYTES), 1.0);
        // a vertex of no length points up instead of dividing by zero
        assert_eq!(
            (
                f(4 + 2 * STAR_VERTEX_BYTES),
                f(8 + 2 * STAR_VERTEX_BYTES),
                f(12 + 2 * STAR_VERTEX_BYTES)
            ),
            (0.0, 0.0, 1.0)
        );
    }

    #[test]
    fn a_raw_texture_describes_its_levels() {
        let t = RawTexture {
            format: "bc6h",
            width: 8,
            height: 8,
            bytes: vec![0; 80],
            sizes: vec![64, 16],
            native: (16, 16),
            mips: 5,
            faces: 1,
            srgb: false,
        };
        let j = t.to_json();
        assert_eq!(j["format"], "bc6h");
        assert_eq!(j["w"], 8);
        assert_eq!(j["sizes"], json!([64, 16]));
        assert_eq!(j["faces"], 1);
        assert_eq!(j["srgb"], false);
        assert!(
            RAW_FORMATS.contains(&"bc6h")
                && RAW_FORMATS.contains(&"bgrx8")
                && !RAW_FORMATS.contains(&"rgba8")
        );
    }

    #[test]
    fn a_texture_name_becomes_its_dds_path() {
        assert_eq!(
            texture_path("textures\\sky\\Neb_01.tif"),
            "textures/sky/Neb_01.dds"
        );
        assert_eq!(texture_path("a/b.dds"), "a/b.dds");
        assert_eq!(texture_path("a/b"), "a/b.dds");
    }

    #[test]
    fn little_endian_reads_stop_at_the_end() {
        let d = [1u8, 0, 0, 0, 2, 0];
        assert_eq!(u32_at(&d, 0), Some(1));
        assert_eq!(u32_at(&d, 3), None);
        assert_eq!(u16_at(&d, 4), Some(2));
        assert_eq!(u16_at(&d, 5), None);
        assert_eq!(u32_at(&d, usize::MAX), None);
    }

    #[test]
    fn parts_and_nodes_have_the_names_the_viewer_reads() {
        let node = SkyNode {
            geometry: "a.cgf".into(),
            matrix: [0.0; 12],
            material: String::new(),
            name: "n".into(),
        };
        assert_eq!(node.to_json()["geom"], "a.cgf");
        let part = SkyPart {
            first: 3,
            count: 6,
            shader: "s".into(),
            diffuse: [1.0; 3],
            texture: "t.dds".into(),
            glow: 0.5,
            opacity: 1.0,
            name: "p".into(),
            mask: "%ADDITIVE_BLENDING".into(),
            params: vec![("EdgeFadeWidth".into(), "0.5".into())],
            srgb: true,
        };
        assert_eq!(part.to_json()["count"], 6);
        assert_eq!(part.to_json()["params"]["EdgeFadeWidth"], "0.5");
    }

    /// Real archive: a star field's density cube comes whole, six faces to a level, in the blocks the game stores. Skips without the archive.
    #[test]
    fn real_archive_cube_is_served_with_all_its_faces() {
        let Ok(path) = std::env::var("P4K_PATH") else {
            return;
        };
        let Ok(p4k) = P4k::open(std::path::Path::new(&path)) else {
            return;
        };
        let Some(raw) = texture_raw(
            &p4k,
            "textures/starfield/default/starfield_mask_cm.dds",
            4096,
        ) else {
            return;
        };
        assert_eq!(raw.faces, CUBE_FACES);
        assert_eq!(raw.format, "bc6h");
        assert_eq!(raw.sizes[0], raw.width * raw.height * CUBE_FACES);
        assert_eq!(raw.sizes.iter().sum::<usize>(), raw.bytes.len());
    }

    /// Real archive: the star point masks come as a three layer array and the star sphere as 1280 triangles. Skips without the archive.
    #[test]
    fn real_archive_star_masks_and_sphere() {
        let Ok(path) = std::env::var("P4K_PATH") else {
            return;
        };
        let Ok(p4k) = P4k::open(std::path::Path::new(&path)) else {
            return;
        };
        if let Some(raw) = texture_raw(&p4k, "textures/starfield/pu/starmasks.dds", 4096) {
            assert_eq!((raw.format, raw.faces), ("bgrx8", 3));
            assert_eq!(raw.sizes[0], raw.width * raw.height * 4 * 3);
            assert_eq!(raw.sizes.iter().sum::<usize>(), raw.bytes.len());
        }
        if let Some(mesh) = star_sphere(&p4k) {
            let count = u32::from_le_bytes([mesh[0], mesh[1], mesh[2], mesh[3]]) as usize;
            assert_eq!(count % 3, 0);
            assert_eq!(mesh.len(), 4 + count * STAR_VERTEX_BYTES);
        }
    }
}

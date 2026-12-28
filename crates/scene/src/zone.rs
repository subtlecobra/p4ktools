//! Zone compiler: a whole `.socpak` flattened into the data the zone viewer streams (the interaction catalog, the
//! elevator cars and the MFD / panel screen roles are in the `inter` submodule).
//!
//! A [`Zone`] is compiled once (instances + one bounding sphere per distinct geometry; the per-geometry sphere work runs on rayon) and
//! then serves, on demand and byte-compatibly with the viewer's `/zonedata/<file>?k=...` feed:
//!
//! * `info()`          JSON: geometries (name, sphere, LOD ids), bbox, notes, decal table, palettes ...;
//! * `instances()`     binary: u32 N, u32 gid[N], f32 mat[N][12] (row-major 3x4), then a byte each of palette slot (low), depth rank,
//!   palette slot (high) and wear; sorted by gid;
//! * `geometry(gid)`   binary mesh of one geometry (render parts only, merged by material), with the stored tangent frame;
//! * `collision(gid)`  binary collision / proxy meshes of a geometry (built together with its render mesh);
//! * `texture(...)`    raw BC mips or a PNG (`texserve`);
//! * `decals()`, `volumes()`, `lights()`, `palette(path)`, `palette_names()`, `hue_lut()`.
//!
//! [`ZoneJob`] is the background-thread wrapper with the progress status of `k=status`; [`ZoneJob::serve`] answers one feed request, so a
//! server only has to parse the query string.
//!
//! LODs: the archive stores `<stem>_lod1.cgf` ... next to `<stem>.cgf` (EMPIRICAL: 72 of the first 300 geometries of
//! asd_layout_facility_001 have a _lod1 sibling).  They are registered as extra geometries with the same sphere and listed in
//! `geoms[g]["lods"]`; the viewer chooses by distance.  Which LOD the engine would pick at which distance is NOT known here.
//!
//! Bounding spheres come from the .cgf node boxes (node-local, moved by the node's matrix) united with the mesh companion's header box
//! (see `compile_sphere`); the mesh file is not otherwise read at compile time.
//!
//! Doors / seats / turrets / panels / ladders (`k=inter`), the elevator cars (`k=elev`), the moving-part split of door and seat models
//! (`geoms[].sub`, per-instance `link`s and riders) and the MFD / panel screen roles of the geo mats are compiled when the zone has
//! item records and `ZoneSpec::no_catalog` is false (the server's behaviour).  A zone of a ship is given its `parts` / `hull` / `extras` /
//! `livery` (the caller computes them from the DataCore, see `ships::Ships::ship_zone_spec`), see [`ZoneSpec`].

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, Mutex, OnceLock, RwLock};

use p4k::P4k;
use p4k_formats::adb;
use p4k_formats::ivo::{self, Node};
use p4k_formats::socpak::{self, compose, IDENT};
use rayon::prelude::*;
use serde_json::{json, Map, Value};

use crate::bbmfd;
use crate::budget::{self, Budget, Demand};
use crate::builder::{
    self, companion_exts, lod_base, material_path, normalise_material_name, prepare_scene,
    resolve_material_path, GeoSource, Options, Prepared,
};
use crate::codec::{Reader, Writer};
use crate::coplanar;
use crate::elevator;
use crate::interact::{Catalog, Desc, Dg};
use crate::itemmaterials::ItemMaterials;
use crate::itemwear;
use crate::keep::Keep;
use crate::materials::{rnd, MatRegistry};
use crate::mfd;
use crate::overlay::Overlay;
use crate::panelstyle::PanelStyle;
use crate::planetsurface::PlanetColours;
use crate::socpak_scene::{
    collect_instances, collect_instances_cat, missing_geometry_note, no_geometry_note,
    prefetch_containers, prefetched_classes, summarise, Instance, Stats, Tag,
};

mod inter;
use crate::texserve::{self, TexRef, TextureHost};
use crate::tierank::{self, Box3};
use inter::{compile_elevators, compile_interactables, door_key, Car, Ctx, Leaf, Tagged};

/// Livery pictures by model and paint.
type Liveries = HashMap<(usize, Option<String>), Arc<Vec<u8>>>;

/// The numbers of the materials made for screens with a display canvas start here, above every material of a model.
const DISPLAY_MATERIALS: i64 = 1_000_000;

/// The longest chain of loadout items on items followed up to the hull.
const EXTRA_DEPTH: usize = 8;

/// per geometry; zones are drawn from the GPU.  EMPIRICAL: the ANVL Lightning F8 hull has 354,651 render triangles, and the former
/// 200,000 cut dropped the nodes at the end of the file (both wings)
pub const ZONE_RENDER_TRIS: usize = 4_000_000;
pub const LOD_MAX: usize = 4;
/// per-instance palette slot: 0 = none, `1..PAL_SLOTS - 1` = info.palslots; a station's hangar names a few hundred
pub const PAL_SLOTS: usize = 512;
/// serve the stored tangent frame in geo blobs (the viewer adopts it later)
pub const ZONE_FRAMES: bool = true;

type Mat = [f64; 12];
pub type Sphere = ([f64; 3], f64);

// ---------------------------------------------------------------------------------------------------------------------------
// helpers

/// Material path in a comparable form: lower case, no leading slash / 'data/', no extension.
pub fn mkey(path: &str) -> String {
    let p = path.replace('\\', "/").to_lowercase();
    let p = p.trim_start_matches('/');
    let p = p.strip_prefix("data/").unwrap_or(p);
    p.strip_suffix(".mtl").unwrap_or(p).to_string()
}

fn ok_box(b: &[f64]) -> bool {
    b.iter().all(|x| x.abs() < 1e6)
}

/// (centre, radius) of the cgf's nodes in object space, or None when no node carries a usable box.
pub fn sphere_of(nodes: &[Node]) -> Option<Sphere> {
    nodes_box(nodes).map(box_sphere)
}

/// The box of the cgf's nodes in object space, or None when no node carries a usable box.
fn nodes_box(nodes: &[Node]) -> Option<Box3> {
    let (mut lo, mut hi) = ([1e30f64; 3], [-1e30f64; 3]);
    for n in nodes {
        let b = n.bbox;
        if !ok_box(&b) || b[0] > b[3] || b[1] > b[4] || b[2] > b[5] {
            continue;
        }
        let gm = ivo::geometry_matrix(Some(n));
        for x in [b[0], b[3]] {
            for y in [b[1], b[4]] {
                for z in [b[2], b[5]] {
                    let w = ivo::xform(&gm, [x, y, z]);
                    for k in 0..3 {
                        lo[k] = lo[k].min(w[k]);
                        hi[k] = hi[k].max(w[k]);
                    }
                }
            }
        }
    }
    if lo[0] > hi[0] {
        return None;
    }
    Some([lo, hi])
}

/// (centre, radius) of the sphere about a box.
fn box_sphere([lo, hi]: Box3) -> Sphere {
    let c = [
        (lo[0] + hi[0]) / 2.0,
        (lo[1] + hi[1]) / 2.0,
        (lo[2] + hi[2]) / 2.0,
    ];
    let d: f64 = (0..3).map(|k| (hi[k] - lo[k]).powi(2)).sum::<f64>().sqrt() / 2.0;
    (c, d.max(0.05))
}

/// How the materials of the game's impostor cards are named: what the name holds, or how it starts.
const BILLBOARD_MARKS: [&str; 4] = ["billboard", "bboard", "imposter", "impostor"];
const BILLBOARD_PREFIX: &str = "bb_";

fn names_cards(material: &str) -> bool {
    let name = material.to_ascii_lowercase();
    name.starts_with(BILLBOARD_PREFIX) || BILLBOARD_MARKS.iter().any(|m| name.contains(m))
}

/// Whether every surface of `detail`, a detail file of the model `name` (drawn with `ov` in place of its own material), is an impostor card. EMPIRICAL: the
/// last detail file of a plant is a few quads in a material such as `billboard_*` or `bboard_*` (`names_cards`), which the engine turns towards the camera; drawn as
/// they are stored they lie about as black and white squares, so such a file is not taken as a level of detail.
fn billboard_only(
    src: &GeoSource,
    name: &str,
    detail: &str,
    ov: Option<&str>,
    items: Option<&dyn crate::items::ItemMaterialSource>,
) -> bool {
    let read = |n: &str| src.read(n).and_then(Result::ok);
    // a detail file names no material of its own: it is drawn with the model's
    let Some(data) = read(name) else { return false };
    let own = material_path(&data).ok().flatten();
    let Some(mtl) = resolve_material_path(src.p4k, name, ov.or(own.as_deref()), items).0 else {
        return false;
    };
    let Some(subs) = src
        .p4k
        .find_path(&format!("{mtl}.mtl"), ".mtl")
        .and_then(|e| src.p4k.read(e).ok())
        .and_then(|b| p4k_formats::mtl::parse_mtl(&b).ok())
    else {
        return false;
    };
    let Some(geometry) = src.companion(detail).and_then(|c| read(&c)) else {
        return false;
    };
    let Ok(meshes) = ivo::parse_cgfm(&geometry) else {
        return false;
    };
    let mut drawn = meshes
        .iter()
        .flat_map(|m| m.subsets.iter())
        .filter(|s| s.num_indices > 0)
        .peekable();
    drawn.peek().is_some()
        && drawn.all(|s| {
            subs.get((s.mat_id & 0xFFFF) as usize)
                .is_some_and(|m| names_cards(&m.name))
        })
}

/// (min, max) of the mesh companion's header box, or None.
fn mesh_box(src: &GeoSource, name: &str) -> Result<Option<[[f64; 3]; 2]>, String> {
    let stem = &name[..name.rfind('.').unwrap_or(name.len())];
    for ext in companion_exts(name) {
        // the model's own mesh file first (a .cga and a .cgf of one stem have different meshes)
        let cname = format!("{}{}", stem, ext);
        let Some(data) = src.read(&cname) else {
            continue;
        };
        let data = data?;
        let meshes = ivo::parse_cgfm(&data).map_err(|e| e.to_string())?;
        let Some(m) = meshes.first() else {
            return Ok(None);
        };
        let (lo, hi) = (m.bbox_min, m.bbox_max);
        let all: Vec<f64> = lo.iter().chain(hi.iter()).copied().collect();
        if ok_box(&all) && (0..3).all(|k| lo[k] <= hi[k]) {
            return Ok(Some([lo, hi]));
        }
    }
    Ok(None)
}

/// (centre, radius) from the mesh companion's header box, or None.  EMPIRICAL: many cgf files have no nodes at all (5,973 of 14,428
/// geometries of asd_layout_facility_001 incl. LODs) while the .cgfm header carries the bounds in object space for single-object
/// meshes; for multi-node files this ignores the node matrices (approximate).
pub fn mesh_sphere(src: &GeoSource, name: &str) -> Result<Option<Sphere>, String> {
    Ok(mesh_box(src, name)?.map(box_sphere))
}

/// How high the header box of the model at `path` (as a preset or an `Extra` writes it) is, when it has one.
pub fn model_height(p4k: &P4k, path: &str) -> Option<f64> {
    let entry = gidx_get(p4k, path)?;
    mesh_box(&GeoSource::new(p4k), &entry.name)
        .ok()
        .flatten()
        .map(|[lo, hi]| hi[2] - lo[2])
}

/// Smallest sphere enclosing two (centre, radius) spheres; None entries are ignored.
pub fn union_sphere(a: Option<Sphere>, b: Option<Sphere>) -> Option<Sphere> {
    let (Some((ca, ra)), Some((cb, rb))) = (a, b) else {
        return a.or(b);
    };
    let d = (0..3).map(|k| (ca[k] - cb[k]).powi(2)).sum::<f64>().sqrt();
    if d + rb <= ra {
        return a;
    }
    if d + ra <= rb {
        return b;
    }
    let r = (d + ra + rb) / 2.0;
    let t = (r - ra) / d;
    Some((
        [
            ca[0] + (cb[0] - ca[0]) * t,
            ca[1] + (cb[1] - ca[1]) * t,
            ca[2] + (cb[2] - ca[2]) * t,
        ],
        r,
    ))
}

/// Node-box sphere united with the mesh header sphere.  EMPIRICAL (Idris bridge: 107 of 195 geometries): a node box can be
/// degenerate or off (radius 0.1 for a 23 m window frame, centre 5 m away), which culled the piece whenever that point left the
/// screen; so the node box and the mesh header box are united.  Err = the file could not be read or parsed.
pub fn compile_sphere(src: &GeoSource, name: &str) -> Result<Option<Sphere>, String> {
    Ok(compile_bounds(src, name)?.0)
}

/// The sphere and the box of a geometry file, where it has them.
type Bounds = (Option<Sphere>, Option<Box3>);

/// `compile_sphere` and the box it is about: the node boxes and the mesh header box together.
fn compile_bounds(src: &GeoSource, name: &str) -> Result<Bounds, String> {
    let data = src
        .read(name)
        .ok_or_else(|| format!("KeyError: {}", name))??;
    let cgf = ivo::parse_cgf(&data, false).map_err(|e| e.to_string())?;
    let (nodes, mesh) = (nodes_box(&cgf.nodes), mesh_box(src, name)?);
    let sphere = union_sphere(nodes.map(box_sphere), mesh.map(box_sphere));
    let both = match (nodes, mesh) {
        (Some(a), Some(b)) => Some([
            std::array::from_fn(|k| a[0][k].min(b[0][k])),
            std::array::from_fn(|k| a[1][k].max(b[1][k])),
        ]),
        (a, b) => a.or(b),
    };
    Ok((sphere, both))
}

/// 8 bytes of the zone geo tangent frame for normal `n` and tangent `t` (x, y, z, handedness): int8 snorm normal x y z, handedness
/// (+-127; 0 = no tangent stream), int8 snorm tangent x y z, 0 (bitangent = handed * cross(normal, tangent)).
pub fn pack_frame(n: [f64; 3], t: [f64; 4]) -> [u8; 8] {
    let q = |c: f64| (c * 127.0).round_ties_even().clamp(-127.0, 127.0) as i8 as u8;
    [
        q(n[0]),
        q(n[1]),
        q(n[2]),
        ((t[3] as i64 * 127).clamp(-127, 127) as i8) as u8,
        q(t[0]),
        q(t[1]),
        q(t[2]),
        0,
    ]
}

fn pad4(v: &mut Vec<u8>) {
    while !v.len().is_multiple_of(4) {
        v.push(b' ');
    }
}

fn with_len(head: Vec<u8>, body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(4 + head.len() + body.len());
    out.extend((head.len() as u32).to_le_bytes());
    out.extend(head);
    out.extend_from_slice(body);
    out
}

fn r4(v: f64) -> Value {
    json!(rnd(v, 4))
}

fn r5(v: f64) -> Value {
    json!(rnd(v, 5))
}

fn arr_f(v: &Value) -> Vec<f64> {
    v.as_array()
        .map(|a| a.iter().map(|x| x.as_f64().unwrap_or(0.0)).collect())
        .unwrap_or_default()
}

fn m12(v: &Value) -> Mat {
    let a = arr_f(v);
    let mut m = IDENT;
    for (i, x) in a.iter().take(12).enumerate() {
        m[i] = *x;
    }
    m
}

fn v3(v: &Value) -> [f64; 3] {
    let a = arr_f(v);
    [
        a.first().copied().unwrap_or(0.0),
        a.get(1).copied().unwrap_or(0.0),
        a.get(2).copied().unwrap_or(0.0),
    ]
}

/// `round(v, 5)` of every entry of a matrix.
fn rm5(m: &Mat) -> Value {
    Value::Array(m.iter().map(|v| r5(*v)).collect())
}

// ---------------------------------------------------------------------------------------------------------------------------
// inputs and outputs

/// A livery: the palette is given to the hull, the loadout items and every container object that has none of its own;
/// its material replaces the hull model's.
#[derive(Debug, Clone, Default)]
pub struct Livery {
    pub id: Option<String>,
    pub palette: Option<String>,
    pub material: Option<String>,
}

/// A model drawn in addition to the containers (a ship's loadout item).
#[derive(Debug, Clone, Default)]
pub struct Extra {
    pub path: String,
    pub matrix: Mat,
    pub cls: Option<String>,
    pub port: Option<String>,
    pub uid: Option<i64>,
    pub parent: Option<i64>,
    pub helper: Option<String>,
    /// the item's own palette (`paints::class_palette`); the ship's livery palette applies when None
    pub pal: Option<String>,
    /// a material that replaces the model's own
    pub mtl: Option<String>,
}

/// What to compile: one container (`entry`), or a ship (`parts` placed by matrices, `hull` model at the origin, `extras`).
#[derive(Debug, Clone, Default)]
pub struct ZoneSpec {
    /// archive name of the `.socpak` (a plain zone)
    pub entry: Option<String>,
    pub max_instances: Option<usize>,
    pub only_soc: Option<String>,
    /// (container entry name, 3x4 matrix): a ship is several containers placed by offsets
    pub parts: Option<Vec<(String, Mat)>>,
    /// shown as the asset name
    pub title: Option<String>,
    /// archive path of the exterior model (drawn at the origin)
    pub hull: Option<String>,
    pub extras: Vec<Extra>,
    /// the planet's colours where a planet's scatter stands, see `MatRegistry::ground`
    pub ground: Option<PlanetColours>,
    /// Groups of hull parts (the CRC-32 of each part's node name, see `split`) that are compiled as geometries of their own,
    /// so that a viewer can take one off the hull or move it; the loadout items on a group go with it.
    pub splits: Vec<Vec<u32>>,
    /// Containers that place `entry` among others (its parent's file, a plain zone only): the containers they place at the very same
    /// spot as `entry` light it too, because the game places a room's shell and its lamps as sibling containers (see `companion_lights`).
    pub lights_in: Vec<String>,
    /// Containers seen in the world under `entry` (a plain zone only), with their place in its frame: the game adds modules to a
    /// place at run time (the shop of a station) that the files of the place do not name. One the files already place is left out.
    pub placed: Vec<(String, Mat)>,
    pub livery: Option<Livery>,
    /// lines the caller wants in the info notes
    pub extra_notes: Vec<String>,
    /// vehicle commands of a ship's Controller_* entities (ships.rs `ship_commands`): added to the commands of every seat
    pub ship_cmds: Vec<Value>,
    /// switch the interaction catalog, elevator cars and screen roles off (`k=inter` / `k=elev` then stay empty, nothing is split):
    /// for tests; the server never sets it
    pub no_catalog: bool,
}

impl ZoneSpec {
    /// From a `spec.json` (usable as a command line / test fixture):
    /// `{"kind": "container", "entry": ...}` or `{"kind": "ship", "parts": [[entry, [12 floats]]], "hull", "title", "extras": [...],
    /// "livery", "extra_notes"}`.
    pub fn from_json(s: &Value) -> ZoneSpec {
        let st = |v: &Value| v.as_str().map(str::to_string);
        if s["kind"] == "container" {
            return ZoneSpec {
                entry: st(&s["entry"]),
                ..Default::default()
            };
        }
        ZoneSpec {
            parts: Some(s["parts"].as_array().map_or(vec![], |a| {
                a.iter()
                    .map(|p| (p[0].as_str().unwrap_or("").to_string(), m12(&p[1])))
                    .collect()
            })),
            title: st(&s["title"]),
            hull: st(&s["hull"]),
            extras: s["extras"].as_array().map_or(vec![], |a| {
                a.iter()
                    .map(|x| Extra {
                        path: x["path"].as_str().unwrap_or("").to_string(),
                        matrix: m12(&x["matrix"]),
                        cls: st(&x["cls"]),
                        port: st(&x["port"]),
                        uid: x["uid"].as_i64(),
                        parent: x["parent"].as_i64(),
                        helper: st(&x["helper"]),
                        pal: st(&x["pal"]),
                        mtl: st(&x["mtl"]),
                    })
                    .collect()
            }),
            livery: s["livery"].as_object().map(|l| Livery {
                id: st(&l["id"]),
                palette: st(&l["palette"]),
                material: st(&l["material"]),
            }),
            extra_notes: s["extra_notes"].as_array().map_or(vec![], |a| {
                a.iter()
                    .filter_map(|n| n.as_str().map(str::to_string))
                    .collect()
            }),
            ship_cmds: s["ship_cmds"].as_array().cloned().unwrap_or_default(),
            ..Default::default()
        }
    }
}

#[derive(Debug, Clone)]
pub struct Geom {
    pub name: String,
    pub c: [f64; 3],
    pub r: f64,
    pub lods: Vec<usize>,
    pub n: usize,
    /// the base geometry of a LOD file (collision comes from the base); -1 for a base geometry
    pub p: i64,
    pub mtl: Option<String>,
    /// authored default wear / dirt (the viewer's 'auto' wear mode)
    pub wear: Option<(f64, f64)>,
    /// only these nodes (`inside` true) / all but these (false) of the model: a door's, seat's or turret's moving parts
    pub sub: Option<SubSpec>,
    /// the entity class whose default screen canvas (bbcanvas) the model's render-target screen shows; the same model of another class is another geometry
    pub ui: Option<String>,
}

/// The `sub` of a geometry entry: `(inside, node indices)`, JSON `["in" | "out", [nodes]]`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SubSpec {
    pub inside: bool,
    pub nodes: Vec<usize>,
    /// the group of hull parts these nodes are (`ZoneSpec::splits`), by its first hash
    pub part: Option<u32>,
}

impl SubSpec {
    /// Sort key text `('in', (n, ...))` of a part (the compile sorts the geometries by it).
    fn repr(s: &Option<SubSpec>) -> String {
        match s {
            None => "None".to_string(),
            Some(s) => {
                let t = match s.nodes.len() {
                    1 => format!("({},)", s.nodes[0]),
                    _ => format!(
                        "({})",
                        s.nodes
                            .iter()
                            .map(|n| n.to_string())
                            .collect::<Vec<_>>()
                            .join(", ")
                    ),
                };
                format!("('{}', {})", if s.inside { "in" } else { "out" }, t)
            }
        }
    }
}

impl Geom {
    pub fn to_json(&self) -> Value {
        let mut g = Map::new();
        g.insert("name".into(), json!(self.name));
        g.insert(
            "c".into(),
            Value::Array(self.c.iter().map(|v| r4(*v)).collect()),
        );
        g.insert("r".into(), r4(self.r));
        g.insert("lods".into(), json!(self.lods));
        g.insert("n".into(), json!(self.n));
        g.insert("p".into(), json!(self.p));
        if let Some(m) = &self.mtl {
            g.insert("mtl".into(), json!(m));
        }
        if let Some((w, d)) = self.wear {
            g.insert("w".into(), json!(w));
            g.insert("dt".into(), json!(d));
        }
        if let Some(s) = &self.sub {
            g.insert(
                "sub".into(),
                json!([if s.inside { "in" } else { "out" }, s.nodes]),
            );
        }
        if let Some(p) = self.sub.as_ref().and_then(|s| s.part) {
            g.insert("part".into(), json!(p));
        }
        if let Some(u) = &self.ui {
            g.insert("ui".into(), json!(u));
        }
        Value::Object(g)
    }
}

impl Geom {
    /// Inverse of [`Geom::to_json`] (the compile snapshot stores geometries that way); `None` when a field is missing.
    pub fn from_json(v: &Value) -> Option<Geom> {
        let c = v.get("c")?.as_array()?;
        let sub = match v.get("sub") {
            Some(s) => Some(SubSpec {
                inside: s.get(0)?.as_str()? == "in",
                nodes: s
                    .get(1)?
                    .as_array()?
                    .iter()
                    .map(|n| n.as_u64().map(|n| n as usize))
                    .collect::<Option<Vec<_>>>()?,
                part: v
                    .get("part")
                    .and_then(Value::as_u64)
                    .and_then(|p| u32::try_from(p).ok()),
            }),
            None => None,
        };
        Some(Geom {
            name: v.get("name")?.as_str()?.to_string(),
            c: [
                c.first()?.as_f64()?,
                c.get(1)?.as_f64()?,
                c.get(2)?.as_f64()?,
            ],
            r: v.get("r")?.as_f64()?,
            lods: v
                .get("lods")?
                .as_array()?
                .iter()
                .map(|n| n.as_u64().map(|n| n as usize))
                .collect::<Option<Vec<_>>>()?,
            n: v.get("n")?.as_u64()? as usize,
            p: v.get("p")?.as_i64()?,
            mtl: v.get("mtl").and_then(Value::as_str).map(str::to_string),
            wear: match (v.get("w"), v.get("dt")) {
                (Some(w), Some(d)) => Some((w.as_f64()?, d.as_f64()?)),
                _ => None,
            },
            sub,
            ui: v.get("ui").and_then(Value::as_str).map(str::to_string),
        })
    }
}

/// A built geometry: the mesh blob and the collision blob (None when it has none).
pub struct GeoBlobs {
    pub mesh: Vec<u8>,
    pub col: Option<Vec<u8>>,
}

/// One flattened record before grouping.
struct Rec {
    name: String,
    m: Mat,
    mtl: Option<String>,
    pal: Option<String>,
    /// how worn the placed thing is (`socpak::Entity::wear`)
    wear: u8,
    /// the interaction tag (door / seat / turret / panel), only with a catalog
    tag: Option<Tag>,
    /// the entity class when its screen shows a canvas of its own (`Instance::canvas`)
    canvas: Option<String>,
    /// the elevator car this record is a part of
    car: Option<usize>,
    /// a loadout item (hangs on a helper of its parent item) or an entity hung on a helper of another entity of its container
    ride: Option<RideRec>,
    /// the group of hull parts a loadout item goes with (`ZoneSpec::splits`)
    part: Option<u32>,
}

/// Identity of an entity / loadout item for the `ride` links: the loadout uid, or ("e", container instance, entity GUID).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Key {
    U(i64),
    E(usize, String),
}

/// A ride record: `{"uid", "parent", "helper"[, "att": true]}`.
#[derive(Debug, Clone)]
struct RideRec {
    uid: Key,
    parent: Option<Key>,
    helper: Option<String>,
    /// hung on a helper of another entity of its container: placed after its parent
    att: bool,
}

/// The turret joint an item follows: its parent's, or (turret entity, joint) of the helper it hangs on.
fn joint_under(
    rd: &RideRec,
    rider_root: &HashMap<Key, Option<(usize, usize)>>,
    ents_by_uid: &HashMap<Key, usize>,
    tagged: &[Tagged],
) -> Option<(usize, usize)> {
    let parent = rd.parent.as_ref()?;
    rider_root.get(parent).copied().flatten().or_else(|| {
        let &e = ents_by_uid.get(parent)?;
        let j = tagged[e]
            .dg
            .as_ref()?
            .jof
            .get(&rd.helper.clone().unwrap_or_default().to_lowercase())
            .copied()?;
        Some((e, j))
    })
}

/// Where the instance index of a split record is recorded (the target record and the instance index).
#[derive(Debug, Clone, Copy)]
enum LinkTo {
    /// `tagged[i].leaves`
    Leaves(usize),
    /// `tagged[i].riders`
    Riders(usize),
    /// `cars[i].leaves`
    Car(usize),
}

#[derive(Debug, Clone, Copy)]
struct Link {
    to: LinkTo,
    gi: Option<usize>,
}

/// (model file, material override, part of the model, class whose own screen picture the model's screen shows: `Geom::ui`)
type GKey = (String, Option<String>, Option<SubSpec>, Option<String>);
/// (geometry id, livery build?, material override) of one blob build
type BuildKey = (usize, bool, Option<String>);

/// Adds the time since its creation to a counter when dropped.
struct HoldTimer<'t>(&'t std::sync::atomic::AtomicU64, std::time::Instant);
impl Drop for HoldTimer<'_> {
    fn drop(&mut self) {
        self.0.fetch_add(
            self.1.elapsed().as_nanos() as u64,
            std::sync::atomic::Ordering::Relaxed,
        );
    }
}

/// Locks `m`, taking the guard back from a thread that panicked while holding it (a failed build must not make every later request fail).
fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Add the car container of every elevator (`elevator`) to `out` at its starting stop; each of its records carries the car index
/// so the compile can index its instances.  The car's decals, lights and volumes are dropped (they come from static feeds and would
/// hang in the shaft when the car leaves); its AreaBox gives the rider volume.
fn place_cars(
    p4k: &P4k,
    out: &mut Vec<Rec>,
    stats: &mut Stats,
    isrc: Option<&dyn crate::items::ItemMaterialSource>,
    cat: Option<&Catalog>,
) -> Vec<Car> {
    let mut cars: Vec<Car> = vec![];
    let plans = elevator::plan(
        &stats.transit,
        &stats.transit_ents,
        &stats.transit_doors,
        Some(p4k),
        None,
    );
    for pl in plans {
        let Some(cab) = p4k.find_path(
            &crate::socpak_scene::data_path(&pl.cab.replace('\\', "/").to_lowercase()),
            ".socpak",
        ) else {
            stats.notes.push(format!(
                "elevator car container {} is not in the archive",
                pl.cab
            ));
            continue;
        };
        let s0 = pl.stops[pl.at].m;
        let before = (stats.decals.len(), stats.lights.len(), stats.volumes.len());
        let mut recs: Vec<Instance> = vec![];
        collect_instances_cat(
            p4k,
            cab,
            &s0,
            0,
            &mut recs,
            stats,
            &HashSet::new(),
            None,
            isrc,
            cat,
        );
        let vols: Vec<(Value, Mat)> = stats.volumes[before.2.min(stats.volumes.len())..].to_vec();
        stats.decals.truncate(before.0);
        stats.lights.truncate(before.1);
        stats.volumes.truncate(before.2);
        let id = cars.len();
        let panel = elevator::car_geometry(
            &stats
                .cached_entities(&cab.name, None)
                .map(|e| e.to_vec())
                .unwrap_or_default(),
        );
        let n = recs.len();
        cars.push(Car {
            box_: elevator::car_box(&vols, &s0),
            plan: pl,
            leaves: vec![],
            id,
            panel,
            n,
        });
        for r in recs {
            out.push(Rec {
                name: r.geometry,
                m: r.matrix,
                mtl: r.mtl,
                pal: r.pal,
                wear: r.wear,
                tag: r.tag,
                canvas: r.canvas,
                car: Some(id),
                ride: None,
                part: None,
            });
        }
    }
    cars
}

/// `(wear, dirt)` floors rounded (ties to even), None when both are zero.
fn floors_pair(fl: [f64; 4]) -> Option<(f64, f64)> {
    (fl[0] > 0.0 || fl[1] > 0.0).then(|| (rnd(fl[0], 3), rnd(fl[1], 3)))
}

fn gidx_get<'a>(p4k: &'a P4k, path: &str) -> Option<&'a p4k::Entry> {
    let key = path.replace('\\', "/").to_lowercase();
    let key = key.trim_start_matches('/').to_string();
    for k in [key.clone(), format!("data/{}", key)] {
        for ext in [".cgf", ".cga", ".skin"] {
            if let Some(&i) = p4k.lower_index(ext).map.get(k.as_str()) {
                return Some(&p4k.entries[i]);
            }
        }
    }
    None
}

// ---------------------------------------------------------------------------------------------------------------------------
// the zone

/// The entries of `geoms` cut from the model of `gid` with its material override: `gid` first, then the others.
fn same_model(geoms: &[Geom], gid: usize) -> Vec<usize> {
    let Some(of) = geoms.get(gid) else {
        return vec![gid];
    };
    let others = geoms
        .iter()
        .enumerate()
        .filter(|(i, g)| *i != gid && g.name == of.name && g.mtl == of.mtl);
    std::iter::once(gid).chain(others.map(|(i, _)| i)).collect()
}

/// A build holds up to about twenty times the bytes of its geometry files while it runs (an asteroid of 75 MB: 1.9 GB), so the
/// builds running at once, in every zone together, may read no more than this. Without it a browser asking for many pieces at
/// once took the server past sixteen gigabytes.
/// The least of that budget, and the most when memory is plentiful (see `set_spare_memory`).
const BUILD_INPUT_BYTES: u64 = 64 << 20;
const BUILD_INPUT_BYTES_MOST: u64 = 128 << 20;
/// Builds may hold at most one in this many of the bytes of memory to spare.
const BUILD_MEMORY_SHARE: u64 = 8;
/// What a build holds for each byte it reads.
const BUILD_BYTES_PER_INPUT_BYTE: u64 = 20;
static BUILDS: Budget = Budget::new(BUILD_INPUT_BYTES);
/// Models that read at least this much are kept prepared for a while: the hull of a large ship is in the zone of the ship and in
/// its outside, two zones, and reading and walking it is most of what a build of it takes.
const KEPT_PREPARED_MIN_BYTES: u64 = 64 << 20;
/// How long the second zone has to ask for it.
const KEPT_PREPARED_FOR: std::time::Duration = std::time::Duration::from_secs(60);
/// What a preparation is told apart by: the archive, the items, the model, the material override and the triangle budget.
type PreparedKey = (usize, usize, String, Option<String>, Option<usize>);
static PREPARED: Keep<PreparedKey, Result<Prepared, String>> = Keep::new(KEPT_PREPARED_FOR);

/// The error of a build that was left because nobody wanted it any more (see `with_demand`).
pub const BUILD_LEFT: &str = "the build was left: nobody waits for it";

/// The bytes the builds may read at once on a machine with `available` bytes of memory to spare.
fn input_limit(available: u64) -> u64 {
    (available / BUILD_MEMORY_SHARE / BUILD_BYTES_PER_INPUT_BYTE)
        .clamp(BUILD_INPUT_BYTES, BUILD_INPUT_BYTES_MOST)
}

/// Lets as many large builds run at once as `available` bytes of memory to spare allow.
pub fn set_spare_memory(available: u64) {
    BUILDS.set_limit(input_limit(available));
}

/// One geometry being built: who builds holds `running`, and everyone who waits for it says in `demands` how urgently.
#[derive(Default)]
struct Slot {
    running: Mutex<()>,
    demands: Mutex<Vec<Demand>>,
}

impl Slot {
    fn demands(&self) -> Vec<Demand> {
        lock(&self.demands).clone()
    }
}
/// Geometry files up to this size count against a budget of their own: they build in milliseconds, and in line behind the large
/// ones they waited seconds. It adds its limit to what builds may read at once.
const SMALL_INPUT_MAX_BYTES: u64 = 2 << 20;
const SMALL_BUILD_INPUT_BYTES: u64 = 8 << 20;
static SMALL_BUILDS: Budget = Budget::new(SMALL_BUILD_INPUT_BYTES);

/// The budget a build that reads `bytes` waits in.
fn builds_for(bytes: u64) -> &'static Budget {
    if bytes <= SMALL_INPUT_MAX_BYTES {
        &SMALL_BUILDS
    } else {
        &BUILDS
    }
}

const SNAP_MAGIC: &[u8; 4] = b"ZSN7";
/// The served documents a snapshot holds (`info` to `ambience`).
const SNAP_DOCS: usize = 8;

pub struct Zone<'a> {
    p4k: &'a P4k,
    items: Option<&'a ItemMaterials>,
    spec: ZoneSpec,
    overlay: Overlay,
    registry: Mutex<MatRegistry<'a>>,
    texhost: TextureHost<'a>,
    geoms: RwLock<Vec<Geom>>,
    gid_of: Mutex<HashMap<GKey, usize>>,
    own: Mutex<HashMap<String, Option<String>>>,
    info: Vec<u8>,
    inst: Vec<u8>,
    decals: Vec<u8>,
    volumes: Vec<u8>,
    lights: Vec<u8>,
    inter: Vec<u8>,
    elev: Vec<u8>,
    ambience: Vec<u8>,
    /// geometry key (`mfd::geo_key`) -> does the panel model have a display (set by the compile, `inter::panel_display`)
    panel_geos: HashMap<String, bool>,
    pal_slots: Vec<String>,
    livery_gids: Vec<usize>,
    geo_cache: Mutex<HashMap<usize, Arc<GeoBlobs>>>,
    liv_cache: Mutex<Liveries>,
    /// Builds in progress, one slot per (geometry, material override, livery): a second request for the same blob waits on the slot of
    /// the first and finds it cached instead of building it again; different blobs build in parallel (see `blobs`).
    building: Mutex<HashMap<BuildKey, Arc<Slot>>>,
    /// Geometries in the order their registry phase ran (the order that decided the material / texture ids); see `build_order`.
    reg_order: Mutex<Vec<usize>>,
    /// nanoseconds the registry phases of the builds waited for the registry / held it (`registry_phase_ns`)
    reg_ns: [std::sync::atomic::AtomicU64; 2],
    instance_count: usize,
}

const DRAWN_NOTE: &str = "Drawn: Illum diffuse / normal / specular / gloss maps, the BLENDLAYER second layer, detail maps and parallax occlusion mapping; LayerBlend_V2 and HardSurface base layers, blend map, tints, AO, layer normals, gloss and specular, the hue shift table, tint palettes (per object, base and wear layers), wear layers behind the Wear slider (LayerBlend's wear mask is approximate, HardSurface follows the engine's formula), HardSurface macro AO / normal / gloss / emissive maps, POM and the Primary layer's specular and detail maps; GlassPBR as absorption + fresnel, with the scene behind refracted and blurred, its worn (frosted, smudged) gloss, painted decal layer and condensation droplets (no thin film, emissive, cracks, frost); mesh decals (MeshDecal and Illum %DECAL: opacity shaping, vertex colour / data, glow, normal / specular maps, POM, wear, palette tints, stencil marks with their breakup and a sticker's sheen). Not drawn: dirt and stains (they need per-object state the data does not have), damage maps, the HardSurface Secondary layer, iridescence";

/// Counts in order of first appearance (insertion order; a stable sort by descending count keeps it for ties).
/// The palettes that get a slot, the most used first, as (lower-case name -> slot, the names in slot order). The data
/// spells one record both `generic/` and `Generic/`: those are one palette, listed by its most used spelling.
fn palette_slots(counted: &[(&str, usize)]) -> (HashMap<String, usize>, Vec<String>) {
    let mut merged: Vec<(String, &str, usize)> = vec![];
    let mut at: HashMap<String, usize> = HashMap::new();
    for &(name, n) in counted {
        let low = name.to_ascii_lowercase();
        match at.get(&low) {
            Some(&i) => merged[i].2 += n,
            None => {
                at.insert(low.clone(), merged.len());
                merged.push((low, name, n));
            }
        }
    }
    merged.sort_by_key(|x| std::cmp::Reverse(x.2));
    merged.truncate(PAL_SLOTS - 1);
    let names = merged.iter().map(|x| x.1.to_string()).collect();
    let slots = merged
        .into_iter()
        .enumerate()
        .map(|(i, x)| (x.0, i + 1))
        .collect();
    (slots, names)
}

#[derive(Default)]
struct Counts {
    order: Vec<String>,
    n: HashMap<String, usize>,
}

impl Counts {
    fn add(&mut self, k: &str) {
        let e = self.n.entry(k.to_string()).or_insert(0);
        if *e == 0 {
            self.order.push(k.to_string());
        }
        *e += 1;
    }

    fn sorted_desc(&self) -> Vec<(&str, usize)> {
        let mut v: Vec<(&str, usize)> =
            self.order.iter().map(|k| (k.as_str(), self.n[k])).collect();
        v.sort_by_key(|x| std::cmp::Reverse(x.1));
        v
    }

    fn to_json(&self) -> Value {
        Value::Object(
            self.order
                .iter()
                .map(|k| (k.clone(), json!(self.n[k])))
                .collect(),
        )
    }
}

struct VolOut {
    grades: Grades,
    json: Vec<u8>,
    counts: Value,
    boxes: usize,
    rooms: usize,
    shapes: usize,
    fogs: usize,
    actions: usize,
    navs: usize,
    rconns: usize,
    ledges: usize,
    covers: usize,
    dboxes: usize,
    splines: usize,
    markers: Counts,
    /// The surfaces of the water volumes, in the zone's frame (see `water_surface`).
    water: Vec<Value>,
}

/// A water volume placed in the zone: its surface outline in the zone's frame, how far the water reaches below it (metres) and what
/// the game says of its colour (`socpak::volume_info`, `"water"`).  `look` is added from its material (`MatRegistry::water_look`).
fn water_surface(vol: &Value, m: &Mat) -> Value {
    let pts: Vec<[f64; 3]> = vol["pts"]
        .as_array()
        .map(|a| a.iter().map(|p| ivo::xform(m, v3(p))).collect())
        .unwrap_or_default();
    let pts: Vec<Value> = pts
        .iter()
        .map(|p| json!([r4(p[0]), r4(p[1]), r4(p[2])]))
        .collect();
    json!({"pts": pts, "depth": vol["depth"], "fog": vol["fog"], "density": vol["density"], "uv": vol["uv"], "material": vol["material"]})
}

/// The colour charts of a place (`ColorGradient` entities): each file once, and where each entity that names one stands, with its rank.
#[derive(Default)]
struct Grades {
    charts: Vec<String>,
    /// [x, y, z, index into `charts`, priority]
    at: Vec<Value>,
}

impl Grades {
    fn add(&mut self, vol: &Value, m: &Mat) {
        let Some(chart) = vol["chart"].as_str() else {
            return;
        };
        let i = self.charts.iter().position(|c| c == chart).unwrap_or_else(|| {
            self.charts.push(chart.to_owned());
            self.charts.len() - 1
        });
        self.at.push(json!([rnd(m[3], 3), rnd(m[7], 3), rnd(m[11], 3), i, vol["priority"]]));
    }

    fn to_json(&self) -> Value {
        json!({"charts": self.charts, "at": self.at})
    }
}

/// The names of rooms as the game's map writes them: where each is, and its English and Spanish text; a key without text is left out.
fn room_labels(p4k: &P4k, named: &[(String, [Value; 3])]) -> Vec<Value> {
    if named.is_empty() {
        return vec![];
    }
    let wanted = named.iter().map(|(k, _)| k.clone()).collect();
    let en = elevator::ini_texts(p4k, elevator::ENGLISH_INI, &wanted);
    let es = elevator::SPANISH_INIS
        .iter()
        .map(|p| elevator::ini_texts(p4k, p, &wanted))
        .find(|t| !t.is_empty())
        .unwrap_or_default();
    named
        .iter()
        .filter_map(|(k, at)| {
            let en = en.get(k)?;
            Some(json!({"at": at, "en": en, "es": es.get(k).unwrap_or(en)}))
        })
        .collect()
}

/// AreaBox boxes (12 floats each: the matrix taking the unit cube [-1, 1]^3 to the world box), Room spheres (the matrix taking the
/// unit sphere to the entity's bounding Radius) and AreaShape prisms (world-space line segments).  See `socpak::volume_info` for what
/// each class stores and what is guessed.
/// The feed of the sounds placed in a zone.
fn ambience(sounds: &[(Value, [f64; 3])]) -> Vec<u8> {
    let spots: Vec<Value> = sounds
        .iter()
        .map(|(spot, at)| {
            let mut spot = spot.clone();
            spot["at"] = json!(at.map(|v| rnd(v, 2)));
            spot
        })
        .collect();
    serde_json::to_vec(&serde_json::json!({ "spots": spots })).unwrap_or_default()
}

fn compile_volumes(p4k: &P4k, stats: &Stats) -> VolOut {
    let (mut boxes, mut rooms, mut shapes, mut nshapes) = (vec![], vec![], vec![], 0usize);
    let mut fogp: Vec<Value> = vec![];
    let (mut fogs, mut actions, mut navs, mut markers, mut nnavs) =
        (vec![], vec![], vec![], vec![], 0usize);
    let (mut rconns, mut ledges, mut covers, mut nledges, mut ncovers) =
        (vec![], vec![], vec![], 0usize, 0usize);
    let (mut dboxes, mut splines, mut nsplines) = (vec![], vec![], 0usize);
    let seg = |out: &mut Vec<Value>, base: &[[f64; 3]], top: &[[f64; 3]]| {
        for i in 0..base.len() {
            let j = (i + 1) % base.len();
            for (a, b) in [(base[i], base[j]), (top[i], top[j]), (base[i], top[i])] {
                for v in a.iter().chain(b.iter()) {
                    out.push(r4(*v));
                }
            }
        }
    };
    let half = |v: &Value, floor: f64| -> [f64; 3] {
        let s = v3(v);
        [
            (s[0] / 2.0).max(floor),
            (s[1] / 2.0).max(floor),
            (s[2] / 2.0).max(floor),
        ]
    };
    let radius_row = |r: f64, m: &Mat| {
        json!([
            r,
            0,
            0,
            rnd(m[3], 5),
            0,
            r,
            0,
            rnd(m[7], 5),
            0,
            0,
            r,
            rnd(m[11], 5)
        ])
    };
    let mut water = vec![];
    let mut grades = Grades::default();
    // the rooms the game names: (localisation key without its `@`, lowercase; where)
    let mut named: Vec<(String, [Value; 3])> = vec![];
    for (vol, m) in &stats.volumes {
        grades.add(vol, m);
        match vol["kind"].as_str().unwrap_or("") {
            "areabox" => {
                let (lo, hi) = (v3(&vol["box"][0]), v3(&vol["box"][1]));
                let c = [
                    (lo[0] + hi[0]) / 2.0,
                    (lo[1] + hi[1]) / 2.0,
                    (lo[2] + hi[2]) / 2.0,
                ];
                let h = [
                    ((hi[0] - lo[0]) / 2.0).max(1e-4),
                    ((hi[1] - lo[1]) / 2.0).max(1e-4),
                    ((hi[2] - lo[2]) / 2.0).max(1e-4),
                ];
                let unit = [
                    h[0], 0.0, 0.0, c[0], 0.0, h[1], 0.0, c[1], 0.0, 0.0, h[2], c[2],
                ];
                boxes.push(rm5(&compose(m, &compose(&m12(&vol["local"]), &unit))));
            }
            "room" => {
                if let Some(key) = vol["name"].as_str().and_then(|n| n.strip_prefix('@')) {
                    named.push((key.to_lowercase(), [r4(m[3]), r4(m[7]), r4(m[11])]));
                }
                let r = vol["radius"].as_f64().unwrap_or(0.0);
                if r > 0.0 {
                    rooms.push(radius_row(r, m));
                }
            }
            k @ ("areashape" | "navarea") => {
                let full = compose(m, &m12(&vol["local"]));
                let h = vol["height"].as_f64().unwrap_or(0.0);
                let pts: Vec<[f64; 3]> = vol["pts"]
                    .as_array()
                    .map(|a| a.iter().map(v3).collect())
                    .unwrap_or_default();
                let base: Vec<[f64; 3]> = pts.iter().map(|p| ivo::xform(&full, *p)).collect();
                let top: Vec<[f64; 3]> = pts
                    .iter()
                    .map(|p| ivo::xform(&full, [p[0], p[1], p[2] + h]))
                    .collect();
                if k == "areashape" {
                    nshapes += 1;
                    seg(&mut shapes, &base, &top);
                } else {
                    nnavs += 1;
                    seg(&mut navs, &base, &top);
                }
            }
            "actionarea" => {
                let r = vol["radius"].as_f64().unwrap_or(0.0);
                if r > 0.0 {
                    actions.push(radius_row(r, m));
                }
            }
            "water" => water.push(water_surface(vol, m)),
            "fog" => {
                let h = half(&vol["size"], 1e-3);
                fogs.push(rm5(&compose(
                    m,
                    &[
                        h[0], 0.0, 0.0, 0.0, 0.0, h[1], 0.0, 0.0, 0.0, 0.0, h[2], 0.0,
                    ],
                )));
                fogp.push(json!([
                    vol["dens"],
                    vol["rs"],
                    vol["re"],
                    vol["ri"],
                    vol["area"]
                ]));
            }
            "roomconnector" => {
                let h = half(&vol["size"], 1e-3);
                let o = v3(&vol["offset"]);
                rconns.push(rm5(&compose(
                    m,
                    &[
                        h[0], 0.0, 0.0, o[0], 0.0, h[1], 0.0, o[1], 0.0, 0.0, h[2], o[2],
                    ],
                )));
            }
            "ledge" => {
                nledges += 1;
                let h = vol["height"].as_f64().unwrap_or(0.0);
                let pts: Vec<[f64; 3]> = vol["pts"]
                    .as_array()
                    .map(|a| a.iter().map(v3).collect())
                    .unwrap_or_default();
                let base: Vec<[f64; 3]> = pts.iter().map(|p| ivo::xform(m, *p)).collect();
                let top: Vec<[f64; 3]> = pts
                    .iter()
                    .map(|p| ivo::xform(m, [p[0], p[1], p[2] + h]))
                    .collect();
                seg(&mut ledges, &base, &top);
            }
            "cover" => {
                ncovers += 1;
                let samples: Vec<Vec<f64>> = vol["samples"]
                    .as_array()
                    .map(|a| a.iter().map(arr_f).collect())
                    .unwrap_or_default();
                let pts: Vec<([f64; 3], [f64; 3])> = samples
                    .iter()
                    .map(|s| {
                        (
                            ivo::xform(m, [s[0], s[1], s[2]]),
                            ivo::xform(m, [s[0], s[1], s[2] + s[3]]),
                        )
                    })
                    .collect();
                for (i, (lo, hi)) in pts.iter().enumerate() {
                    for v in lo.iter().chain(hi.iter()) {
                        covers.push(r4(*v)); // the sample's height
                    }
                    if i > 0 {
                        for v in pts[i - 1].1.iter().chain(hi.iter()) {
                            covers.push(r4(*v)); // along the tops
                        }
                    }
                }
            }
            "sizedbox" => {
                let h = half(&vol["size"], 1e-3);
                dboxes.push(rm5(&compose(
                    m,
                    &[
                        h[0], 0.0, 0.0, 0.0, 0.0, h[1], 0.0, 0.0, 0.0, 0.0, h[2], 0.0,
                    ],
                )));
            }
            "spline" => {
                nsplines += 1;
                let pts: Vec<[f64; 3]> = vol["pts"]
                    .as_array()
                    .map(|a| a.iter().map(|p| ivo::xform(m, v3(p))).collect())
                    .unwrap_or_default();
                for w in pts.windows(2) {
                    for v in w[0].iter().chain(w[1].iter()) {
                        splines.push(r4(*v));
                    }
                }
            }
            "marker" => {
                // EMPIRICAL: a LightGroup's members are embedded "baked-in" light records without a position of their own (625 member
                // GUIDs, 7 light entities in ugf_lta_a_int_0001), so only their number is shown
                markers.push(json!({"c": vol["cls"], "m": rm5(m), "n": vol["members"].as_array().map_or(0, |a| a.len())}));
            }
            _ => {}
        }
    }
    let mut lboxes = vec![]; // LightBox: box (min, max) through the entity transform (the engine's light box)
    for (light, _name, m) in &stats.lights {
        if light["kind"] == "lightbox" {
            let (lo, hi) = (v3(&light["box"][0]), v3(&light["box"][1]));
            let c = [
                (lo[0] + hi[0]) / 2.0,
                (lo[1] + hi[1]) / 2.0,
                (lo[2] + hi[2]) / 2.0,
            ];
            let h = [
                ((hi[0] - lo[0]) / 2.0).max(1e-4),
                ((hi[1] - lo[1]) / 2.0).max(1e-4),
                ((hi[2] - lo[2]) / 2.0).max(1e-4),
            ];
            lboxes.push(rm5(&compose(
                m,
                &[
                    h[0], 0.0, 0.0, c[0], 0.0, h[1], 0.0, c[1], 0.0, 0.0, h[2], c[2],
                ],
            )));
        }
    }
    let mut mk = Counts::default();
    for x in &markers {
        mk.add(x["c"].as_str().unwrap_or(""));
    }
    let labels = room_labels(p4k, &named);
    let json = serde_json::to_vec(&json!({"labels": labels, "boxes": boxes, "rooms": rooms, "shapes": shapes, "lightboxes": lboxes, "fogs": fogs, "fogp": fogp,
        "actions": actions, "navs": navs, "markers": markers, "rconns": rconns, "ledges": ledges,
        "covers": covers, "dboxes": dboxes, "splines": splines}))
    .unwrap();
    let counts = json!({"boxes": boxes.len(), "rooms": rooms.len(), "shapes": nshapes, "lightboxes": lboxes.len(),
        "fogs": fogs.len(), "actions": actions.len(), "navs": nnavs, "markers": mk.to_json(), "rconns": rconns.len(),
        "ledges": nledges, "covers": ncovers, "dboxes": dboxes.len(), "splines": nsplines});
    VolOut {
        grades,
        water,
        json,
        counts,
        boxes: boxes.len(),
        rooms: rooms.len(),
        shapes: nshapes,
        fogs: fogs.len(),
        actions: actions.len(),
        navs: nnavs,
        rconns: rconns.len(),
        ledges: nledges,
        covers: ncovers,
        dboxes: dboxes.len(),
        splines: nsplines,
        markers: mk,
    }
}

/// How far beyond the pieces of a room a companion's light still counts as the room's (metres): the pieces are placed by their corner.
const COMPANION_LIGHT_MARGIN: f64 = 4.0;

/// The point is within `margin` of the box around `places`.
fn within_margin(places: &[[f64; 3]], p: [f64; 3], margin: f64) -> bool {
    (0..3).all(|a| {
        let lo = places.iter().map(|q| q[a]).fold(f64::MAX, f64::min);
        let hi = places.iter().map(|q| q[a]).fold(f64::MIN, f64::max);
        p[a] >= lo - margin && p[a] <= hi + margin
    })
}

/// The most container files read looking for the siblings of a room.
const COMPANION_SEARCH_FILES: usize = 400;
/// The deepest the search goes down the containers of containers.
const COMPANION_SEARCH_DEPTH: usize = 6;
/// Two placements this near (metres, matrix entries) are the same place.
const SAME_SPOT: f64 = 0.01;

/// A container entity of a container file: its file (as the archive names it) and where it stands in that container.
struct Placed {
    file: String,
    m: [f64; 12],
}

fn placed_in(p4k: &P4k, entry: &p4k::Entry) -> Vec<Placed> {
    let Ok(data) = p4k.read(entry) else {
        return vec![];
    };
    let Ok((ents, _)) = socpak::read_entities(&data, None, None) else {
        return vec![];
    };
    ents.iter()
        .filter_map(|e| {
            Some(Placed {
                file: e.container.as_deref()?.to_lowercase().replace('\\', "/"),
                m: e.matrix,
            })
        })
        .collect()
}

fn same_file(a: &str, b: &str) -> bool {
    a.trim_start_matches("data/") == b.trim_start_matches("data/")
}

/// The inverse of a placement made of a turn and a move (no scale).
fn rigid_inverse(m: &[f64; 12]) -> [f64; 12] {
    let mut out = [0.0; 12];
    for i in 0..3 {
        for j in 0..3 {
            out[4 * i + j] = m[4 * j + i];
        }
        out[4 * i + 3] = -(0..3).map(|j| out[4 * i + j] * m[4 * j + 3]).sum::<f64>();
    }
    out
}

/// The containers among `kids` standing at the same spot as a placement of `entry`, each with the matrix that takes its inside to the
/// inside of `entry` (the two need not be turned alike: the lamps of the medbay are turned half a round from the room);
/// `None` when `entry` is not among them.  A floor places the same room many times, each with its lamps beside it, and a capture does not
/// say which of them it is, so the first placement found with each container is the one: they are placed alike every time.
fn siblings_of(kids: &[Placed], entry: &str) -> Option<Vec<(String, [f64; 12])>> {
    let rooms: Vec<&Placed> = kids.iter().filter(|k| same_file(&k.file, entry)).collect();
    if rooms.is_empty() {
        return None;
    }
    let mut out: Vec<(String, [f64; 12])> = vec![];
    for me in rooms {
        let back = rigid_inverse(&me.m);
        for k in kids.iter().filter(|k| {
            !same_file(&k.file, entry)
                && (0..3).all(|a| (k.m[4 * a + 3] - me.m[4 * a + 3]).abs() <= SAME_SPOT)
        }) {
            if !out.iter().any(|(f, _)| *f == k.file) {
                out.push((k.file.clone(), compose(&back, &k.m)));
            }
        }
    }
    Some(out)
}

/// The containers that stand at the same spot as `entry` (see `siblings_of`), in the first container down from `roots` that places it.
fn companions_of(p4k: &P4k, entry: &str, roots: &[String]) -> Vec<(String, [f64; 12])> {
    let mut seen = HashSet::new();
    let mut pending: Vec<(String, usize)> = roots
        .iter()
        .map(|r| (r.to_lowercase().replace('\\', "/"), 0))
        .collect();
    pending.reverse();
    while let Some((name, depth)) = pending.pop() {
        if seen.len() >= COMPANION_SEARCH_FILES || !seen.insert(name.clone()) {
            continue;
        }
        let Some(file) = p4k.find_path(&name, ".socpak") else {
            continue;
        };
        let kids = placed_in(p4k, file);
        if let Some(beside) = siblings_of(&kids, entry) {
            return beside;
        }
        if depth < COMPANION_SEARCH_DEPTH {
            pending.extend(kids.into_iter().rev().map(|k| (k.file, depth + 1)));
        }
    }
    vec![]
}

/// The lights and probes of the containers that stand beside `entry` (see `companions_of`, searched from `roots`), kept when they stand within
/// the bounds of the zone's own instances `out`.
///
/// EMPIRICAL: the medbay of Ruin Station (`rstop_medroom_rundown_1`) has no light entity at all, and its lamps (22 light group members)
/// are in `rstop_medrooom_rundown_1_occu_001`, which the floor container places at the very same position, as a sibling.  The capture
/// has the lamps' container only for other floors, so it is the archive that says which one belongs.  Only the lights are taken (the
/// sibling's props are a place of their own), and only those inside the bounds, so that containers that all stand at their parent's
/// origin do not light each other.
fn companion_lights(
    p4k: &P4k,
    entry: &str,
    roots: &[String],
    out: &[Rec],
    max: usize,
    items: Option<&dyn crate::items::ItemMaterialSource>,
) -> Vec<(Value, String, [f64; 12])> {
    if out.is_empty() || roots.is_empty() {
        return vec![];
    }
    let places: Vec<[f64; 3]> = out.iter().map(|r| [r.m[3], r.m[7], r.m[11]]).collect();
    let inside =
        |m: &[f64; 12]| within_margin(&places, [m[3], m[7], m[11]], COMPANION_LIGHT_MARGIN);
    let mut found = vec![];
    for (name, to_room) in companions_of(p4k, &entry.to_lowercase().replace('\\', "/"), roots) {
        let Some(file) = p4k.find_path(&name, ".socpak") else {
            continue;
        };
        let mut scratch = Stats::with_max(max);
        collect_instances(
            p4k,
            file,
            &to_room,
            0,
            &mut vec![],
            &mut scratch,
            &HashSet::new(),
            None,
            items,
        );
        found.extend(scratch.lights.into_iter().filter(|(_, _, m)| inside(m)));
    }
    found
}

/// What a light does as its loading platform moves: the platform's item of the interaction feed, whether the light rides it and,
/// for each of the platform's three situations, the light's values when that state differs from its default (else null). None for a
/// light that no platform manager switches, or whose platform is not in the feed.
fn platform_of(
    light: &Value,
    managers: &[(usize, Value)],
    door_of: &HashMap<(usize, String), usize>,
) -> Option<Value> {
    let group = light.get("group")?;
    let (scope, guid) = (group[0].as_u64()? as usize, group[1].as_str()?);
    let (_, info) = managers
        .iter()
        .find(|(s, info)| *s == scope && info["group"] == guid)?;
    let platform = info["platform"].as_str()?;
    let item = door_of
        .iter()
        .find(|((s, g), _)| *s == scope && g.eq_ignore_ascii_case(platform))
        .map(|(_, id)| *id)?;
    let values = |when: &str| {
        info[when]
            .as_str()
            .and_then(|name| light["states"].get(name))
            .cloned()
            .unwrap_or(Value::Null)
    };
    Some(
        json!({"item": item, "ride": light["attached"] == true, "moving": values("moving"), "up": values("up"), "down": values("down")}),
    )
}

/// Light entities for the editor-style icons and gizmos (see `socpak::light_info`).  LightBox entities become boxes in the volumes
/// feed; EnvironmentLight becomes an icon-only 'Env' light.
fn compile_lights(stats: &Stats, door_of: &HashMap<(usize, String), usize>) -> (Vec<u8>, Counts) {
    let mut out = vec![];
    let mut counts = Counts::default();
    for (light, name, m) in &stats.lights {
        let k = light["kind"].as_str().unwrap_or("");
        if k == "lightbox" {
            continue;
        }
        let platform = platform_of(light, &stats.platform_lights, door_of);
        if platform.is_none() && light["attached"] == true {
            continue;
        }
        let t = if k == "envlight" || k == "envprobe" {
            "Env".to_string()
        } else {
            light["type"].as_str().unwrap_or("None").to_string()
        };
        counts.add(&t);
        let r = light["radius"].as_f64().unwrap_or(0.0);
        let plane = arr_f(&light["plane"]);
        let (pw, ph) = if plane.len() >= 2 {
            (plane[0], plane[1])
        } else {
            (1.0, 1.0)
        };
        let mut entry = json!({
            "t": t, "n": name, "r": r4(r.min(9.9e11)), "b": r4(light["bulb"].as_f64().unwrap_or(0.0)),
            "c": if light["color"].is_array() { Value::Array(arr_f(&light["color"]).iter().map(|v| r4(*v)).collect()) } else { Value::Null },
            "k": light.get("temp").cloned().unwrap_or(Value::Null),
            "f": light.get("fov").cloned().unwrap_or(json!(90.0)),
            "w": pw, "h": ph,
            "a": light.get("active").is_none_or(|v| !matches!(v, Value::Bool(false) | Value::Null)),
            "i": light.get("intensity").cloned().unwrap_or(json!(1.0)), "fm": light.get("fogm").cloned().unwrap_or(json!(1.0)),
            "at": light.get("att").cloned().unwrap_or(json!(1.0)), "ob": light.get("obj").cloned().unwrap_or(json!(true)),
            "sz": light.get("size").cloned().unwrap_or(Value::Null), "pi": light.get("intensity").cloned().unwrap_or(Value::Null),
            "sc": light["shadow"].as_bool().unwrap_or(false), "sn": light.get("shadowNear").cloned().unwrap_or(json!(0.0)), "sd": light.get("shadowDist").cloned().unwrap_or(json!(0.0)),
            "fl": light["flare"].as_bool().unwrap_or(false),
            "m": rm5(m)
        });
        if let Some(platform) = platform {
            entry["pl"] = platform;
        }
        out.push(entry);
    }
    (serde_json::to_vec(&out).unwrap(), counts)
}

/// Decal render nodes (.soc chunk 0x10, type 0x10) grouped by material.  In the engine (and its SPIR-V shaders): a deferred projected decal, a box
/// of half-extent = node scale, rotated and placed by the node pose, depth-tested against the scene; alpha = (1 - |axis
/// coordinate|^AlphaFalloff) * smoothstep(AngleFadeThreshold, 1, n.axis) * texture alpha * material opacity; TexSlot1 is the diffuse
/// map.  The projection axis is not pinned down by the engine analysis; EMPIRICAL (38 decals of ugf_lta_a_int_0001 rendered with each
/// axis in a browser, pixels changed against no decals): local Z changes 4x more pixels than X or Y for every material tried, so the
/// viewer defaults to local Z.  Returns (binary, table, skipped).
fn compile_decals(stats: &Stats, reg: &mut MatRegistry) -> (Vec<u8>, Vec<Value>, usize) {
    type Rec<'r> = (&'r Mat, u32, u8);
    let mut by_mat: HashMap<&str, Vec<Rec>> = HashMap::new();
    let mut order: Vec<&str> = vec![];
    for (path, m, sort, depth) in &stats.decals {
        by_mat.entry(path).or_insert_with(|| {
            order.push(path);
            vec![]
        });
        by_mat
            .get_mut(path.as_str())
            .unwrap()
            .push((m, *sort, *depth));
    }
    // draw order: the engine's sortPriority (u32 at node +0x84; probably the draw order of overlapping boxes, INFERRED); the materials are drawn one after the
    // other (instanced), so the group order is that of the lowest priority of each material, ties in order of first appearance (stable sort)
    order.sort_by_key(|p| by_mat[p].iter().map(|r| r.1).min().unwrap_or(0));
    let (mut mids, mut mats, mut table, mut sorts, mut depths) =
        (vec![], vec![], vec![], vec![], vec![]);
    for path in order {
        let gi = reg.resolve(path, 0);
        let Some(mat) = (gi >= 0).then(|| reg.materials[gi as usize].clone()) else {
            continue;
        };
        let masked = mat["decal"]["opac"].as_i64().is_some_and(|v| v >= 0);
        if mat["tex"].as_i64().unwrap_or(-1) < 0 && !masked {
            continue; // nothing to draw (no material file, or no diffuse map in the archive)
        }
        let d = mat
            .get("decal")
            .cloned()
            .unwrap_or(json!({"falloff": 1.0, "angle": 0.0, "opac": -1}));
        let mut row = json!({"path": path, "tex": mat["tex"], "opacity": mat["opacity"], "falloff": d["falloff"],
            "angle": d["angle"], "opac": d.get("opac").cloned().unwrap_or(json!(-1)), "color": mat["color"], "n": by_mat[path].len()});
        // the projected-decal pixel shader's other inputs (materials.rs projected_decal_params): factors, blend modes, cull masks, tile / offset, maps
        for k in [
            "cb", "nb", "gb", "am", "nm", "sm", "ic", "ot", "dt", "nt", "norm", "spec", "sc", "gl",
            "h", "disp", "bias", "water",
        ] {
            if let Some(v) = d.get(k) {
                row[k] = v.clone();
            }
        }
        table.push(row);
        for (m, sort, depth) in &by_mat[path] {
            mids.push(table.len() as u32 - 1);
            mats.extend(m.iter().map(|v| *v as f32));
            sorts.push(*sort);
            depths.push(*depth);
        }
    }
    let skipped = stats.decals.len() - mids.len();
    let mut bin = (mids.len() as u32).to_le_bytes().to_vec();
    for v in &mids {
        bin.extend(v.to_le_bytes());
    }
    for v in &mats {
        bin.extend(v.to_le_bytes());
    }
    // appended after the matrices (older readers stop at 4 + 52 N bytes): u32 sortPriority[N], u8 depth byte[N]
    for v in &sorts {
        bin.extend(v.to_le_bytes());
    }
    bin.extend(&depths);
    (bin, table, skipped)
}

/// Builds, ahead of the first zone, the tables that the first compile of a process would otherwise build inside its own time: the
/// archive's path indexes for the extensions a compile looks up, the DataCore's record / GUID indexes and wear paths, and the index
/// of the animation databases.  They are built once per process whoever asks first; this only moves them out of the first request
/// (a server calls it on a background thread after start; ~0.2 s there).  EMPIRICAL (Idris M as the first zone of a process):
/// ship spec + compile 0.83 s without, 0.40 s after it.
pub fn warm(p4k: &P4k, items: Option<&ItemMaterials>) {
    let t0 = std::time::Instant::now();
    const EXTS: [&str; 14] = [
        ".cgf",
        ".cgfm",
        ".cga",
        ".cgam",
        ".skin",
        ".skinm",
        ".caf",
        ".dds",
        ".mtl",
        ".xml",
        ".socpak",
        ".chrparams",
        ".adb",
        ".dba",
    ];
    rayon::join(
        || {
            EXTS.par_iter().for_each(|x| {
                p4k.lower_index(x);
            })
        },
        || {
            let Some(items) = items else { return };
            let Some(d) = items.datacore() else { return };
            d.record_index();
            items.guid_record("");
            itemwear::floor_paths(d);
            Catalog::new(items, p4k).clip_index();
        },
    );
    p4k::timing::note("zone tables built ahead", t0.elapsed().as_secs_f64());
}

/// Moves apart the faces of different materials of one mesh that lie in one plane (see `coplanar`): the solid ones only, a decal or a
/// pane is drawn over what it lies on.
fn separate_coplanar(parts: &mut [builder::Part], used: &HashMap<i64, Value>) {
    let solid = |m: i64| {
        used.get(&m).is_none_or(|m| {
            m.get("md").is_none()
                && !m.get("trans").is_some_and(truthy)
                && !m.get("hide").is_some_and(truthy)
                && m.get("gl").is_none()
        })
    };
    let mut by_mat: BTreeMap<i64, coplanar::Surface> = BTreeMap::new();
    for pt in parts.iter_mut() {
        let m = pt.mat.unwrap_or(-1);
        if pt.kind == "render" && solid(m) {
            by_mat
                .entry(m)
                .or_insert_with(|| coplanar::Surface { parts: vec![] })
                .parts
                .push((&mut pt.verts, &pt.tris));
        }
    }
    let mut surfaces: Vec<coplanar::Surface> = by_mat.into_values().collect();
    if surfaces.len() > 1 {
        coplanar::separate(&mut surfaces);
    }
}

impl<'a> Zone<'a> {
    /// Compiles a zone.  `progress` is told the phase ("collecting instances", "bounding spheres", "done").
    pub fn compile(
        p4k: &'a P4k,
        items: Option<&'a ItemMaterials>,
        spec: ZoneSpec,
        progress: &dyn Fn(&str),
    ) -> Result<Zone<'a>, String> {
        let t0 = std::time::Instant::now();
        let mut st = p4k::timing::Stages::new("zone compile");
        progress("collecting instances");
        let isrc: Option<&dyn crate::items::ItemMaterialSource> =
            items.map(|i| i as &dyn crate::items::ItemMaterialSource);
        let mut stats = Stats::with_max(spec.max_instances.unwrap_or(usize::MAX));
        // the interaction catalog (set only when the item records are there and it is ready)
        let catalog = items
            .filter(|_| !spec.no_catalog)
            .map(|i| Catalog::new(i, p4k))
            .filter(|c| c.ready());
        let cat = catalog.as_ref();
        st.mark("catalog");
        let mut wear_floor: HashMap<String, Option<(f64, f64)>> = HashMap::new(); // geometry name -> (wear, dirt) authored on a loadout item's record
        let ship_pal = spec.livery.as_ref().and_then(|l| l.palette.clone());
        let mut out: Vec<Rec> = vec![];
        // the hull compiled in pieces (`ZoneSpec::splits`): its record's name and its nodes' groups
        let mut cut: Option<(String, crate::split::Split)> = None;
        let to_rec = |i: Instance| Rec {
            part: None,
            name: i.geometry,
            m: i.matrix,
            mtl: i.mtl,
            pal: i.pal,
            wear: i.wear,
            tag: i.tag,
            canvas: i.canvas,
            car: None,
            ride: i.ride.map(|r| RideRec {
                uid: Key::E(r.uid.0, r.uid.1),
                parent: Some(Key::E(r.parent.0, r.parent.1)),
                helper: Some(r.helper),
                att: true,
            }),
        };
        let mut collected: Vec<Instance> = vec![];
        {
            // Read ahead, in parallel, what the sequential walk below asks for one item at a time: the containers (decompressed and
            // parsed), the descriptions of their entity classes and the models of the classes placed without a path.  The walk finds
            // them cached; what it records, and in which order, is unchanged.
            let roots: Vec<&p4k::Entry> = match &spec.parts {
                None => spec
                    .entry
                    .as_deref()
                    .into_iter()
                    .chain(spec.placed.iter().map(|(n, _)| n.as_str()))
                    .filter_map(|n| p4k.get(n))
                    .collect(),
                Some(parts) => parts.iter().filter_map(|(n, _)| p4k.get(n)).collect(),
            };
            if spec.max_instances.is_none() {
                // (with an instance limit the walk stops early: reading every nested container ahead would undo the limit's purpose)
                prefetch_containers(
                    p4k,
                    &roots,
                    if spec.parts.is_none() {
                        spec.only_soc.as_deref()
                    } else {
                        None
                    },
                    &mut stats,
                );
            }
            st.mark("read containers ahead");
            let (mut dcls, gcls) = prefetched_classes(&stats);
            let mut xcls: Vec<String> = if spec.parts.is_some() {
                spec.extras
                    .iter()
                    .filter_map(|x| x.cls.clone())
                    .filter(|c| !c.is_empty())
                    .collect()
            } else {
                vec![]
            };
            xcls.sort();
            xcls.dedup();
            let seen: HashSet<&str> = dcls.iter().map(String::as_str).collect();
            let more: Vec<String> = xcls
                .iter()
                .filter(|c| !seen.contains(c.as_str()))
                .cloned()
                .collect();
            dcls.extend(more);
            rayon::join(
                || {
                    if let Some(c) = cat {
                        rayon::join(|| c.describe_ahead(&dcls), || c.access_skips_ahead(&xcls));
                    }
                },
                || {
                    if let Some(i) = isrc {
                        gcls.par_iter().for_each(|c| {
                            i.class_geometry(c);
                        });
                    }
                },
            );
            st.mark("describe classes ahead");
        }
        match &spec.parts {
            None => {
                let name = spec.entry.as_deref().ok_or("no container given")?;
                let entry = p4k.get(name).ok_or_else(|| format!("KeyError: {}", name))?;
                collect_instances_cat(
                    p4k,
                    entry,
                    &IDENT,
                    0,
                    &mut collected,
                    &mut stats,
                    &HashSet::new(),
                    spec.only_soc.as_deref(),
                    isrc,
                    cat,
                );
                let mut added = 0;
                for (name, m) in &spec.placed {
                    match p4k.get(name) {
                        Some(e) if !stats.has_container(&e.name, [m[3], m[7], m[11]]) => {
                            added += 1;
                            collect_instances_cat(
                                p4k,
                                e,
                                m,
                                1,
                                &mut collected,
                                &mut stats,
                                &HashSet::new(),
                                None,
                                isrc,
                                cat,
                            );
                        }
                        Some(_) => {}
                        None => stats.notes.push(format!(
                            "the container {name} seen in the place is not in the archive"
                        )),
                    }
                }
                if added > 0 {
                    stats.notes.push(format!(
                        "{added} containers seen in the place that its files do not name"
                    ));
                }
                out.extend(collected.drain(..).map(to_rec));
                let near = companion_lights(
                    p4k,
                    name,
                    &spec.lights_in,
                    &out,
                    spec.max_instances.unwrap_or(usize::MAX),
                    isrc,
                );
                if !near.is_empty() {
                    stats.notes.push(format!(
                        "{} lights and probes of the containers beside it",
                        near.len()
                    ));
                }
                stats.lights.extend(near);
                // models added to a container by the caller (the loot map's crates): plain instances of the zone, so they go through the
                // zone's one material registry and are drawn by the viewer's own pipeline (layered shaders, MeshDecal, palettes).  Nothing
                // interactive (no catalog tag).  The palette is the caller's (the class's own TintPaletteRef): the branding sticker of a loot
                // crate is a STENCIL_AS_STICKER MeshDecal whose stencil map comes from it (EMPIRICAL: with it the Weapons crate turns orange
                // and gets its logo, without it a grey placeholder).
                for x in &spec.extras {
                    match gidx_get(p4k, &x.path) {
                        Some(ge) => out.push(Rec {
                            name: ge.name.to_string(),
                            m: x.matrix,
                            mtl: x.mtl.clone(),
                            pal: x.pal.clone().filter(|p| !p.is_empty()),
                            wear: 0,
                            tag: None,
                            canvas: None,
                            car: None,
                            ride: None,
                            part: None,
                        }),
                        None => stats
                            .notes
                            .push(format!("the added model {} is not in the archive", x.path)),
                    }
                }
            }
            Some(parts) => {
                for (name, matrix) in parts {
                    let entry = p4k.get(name).ok_or_else(|| format!("KeyError: {}", name))?;
                    collect_instances_cat(
                        p4k,
                        entry,
                        matrix,
                        0,
                        &mut collected,
                        &mut stats,
                        &HashSet::new(),
                        None,
                        isrc,
                        cat,
                    );
                }
                out.extend(collected.drain(..).map(to_rec));
                st.mark("collect instances");
                if let Some(sp) = &ship_pal {
                    // INFERRED: the vehicle's palette is the default of every object of the ship that names none
                    for r in out.iter_mut() {
                        if r.pal.as_deref().is_none_or(str::is_empty) {
                            r.pal = Some(sp.clone());
                        }
                    }
                }
                let hull = spec
                    .hull
                    .as_deref()
                    .filter(|h| !h.is_empty())
                    .and_then(|h| gidx_get(p4k, h));
                // a hull compiled in pieces: which group each of its nodes, and so each item hung on them, belongs to
                cut = hull.filter(|_| !spec.splits.is_empty()).and_then(|h| {
                    let cgf = ivo::parse_cgf(&p4k.read(h).ok()?, false).ok()?;
                    Some((
                        h.name.to_string(),
                        crate::split::Split::new(&cgf.nodes, &spec.splits),
                    ))
                });
                let part_of = |x: &Extra| -> Option<u32> {
                    let (_, split) = cut.as_ref()?;
                    let mut top = x;
                    for _ in 0..EXTRA_DEPTH {
                        match top
                            .parent
                            .and_then(|p| spec.extras.iter().find(|o| o.uid == Some(p)))
                        {
                            Some(up) => top = up,
                            None => break,
                        }
                    }
                    [&top.helper, &top.port]
                        .into_iter()
                        .flatten()
                        .find_map(|n| split.group_at(n))
                };
                if let Some(h) = hull {
                    out.push(Rec {
                        name: h.name.to_string(),
                        m: IDENT,
                        mtl: spec.livery.as_ref().and_then(|l| l.material.clone()),
                        pal: ship_pal.clone(),
                        wear: 0,
                        tag: None,
                        canvas: None,
                        car: None,
                        ride: None,
                        part: None,
                    });
                } else if let Some(h) = spec.hull.as_deref().filter(|h| !h.is_empty()) {
                    stats
                        .notes
                        .push(format!("the ship's hull model {} is not in the archive", h));
                }
                for x in &spec.extras {
                    let Some(ge) = gidx_get(p4k, &x.path) else {
                        continue;
                    };
                    let cls = x.cls.as_deref().filter(|c| !c.is_empty());
                    if let (Some(cls), Some(_)) = (cls, items) {
                        if !wear_floor.contains_key(ge.name.as_ref()) {
                            // per geometry entry: one model shared by items with other floors keeps the first; None = looked up, all zero
                            wear_floor.insert(
                                ge.name.to_string(),
                                floors_pair(itemwear::class_floors_for(items, cls, &x.path)),
                            );
                        }
                    }
                    let desc = cat
                        .zip(cls)
                        .and_then(|(c, cl)| c.describe(cl))
                        .filter(|d| d.kind != "ladder");
                    // uid / parent / helper: the item hangs on a helper node of its parent item (ships::loadout_items); a gun on a turret's
                    // pitch joint turns with it in the viewer, see `riders` below
                    let ride = x.uid.map(|u| RideRec {
                        uid: Key::U(u),
                        parent: x.parent.map(Key::U),
                        helper: x.helper.clone(),
                        att: false,
                    });
                    let tag = desc.map(|d| Tag {
                        cls: cls.unwrap().to_string(),
                        name: x.port.clone(),
                        d,
                        scope: None,
                        guid: None,
                        links: vec![],
                        uid: x.uid,
                        parent: x.parent,
                    });
                    let ipal = x
                        .pal
                        .clone()
                        .filter(|p| !p.is_empty())
                        .or_else(|| ship_pal.clone()); // an item's own palette first
                    out.push(Rec {
                        name: ge.name.to_string(),
                        m: x.matrix,
                        mtl: x.mtl.clone(),
                        pal: ipal,
                        wear: 0,
                        tag,
                        canvas: None,
                        car: None,
                        ride,
                        part: part_of(x),
                    });
                }
            }
        }
        st.mark(if spec.parts.is_some() {
            "loadout items (describe, wear)"
        } else {
            "collect instances"
        });
        if items.is_some() {
            // entities of the containers: the class of the first entity that places each model
            for (gname, (gcls, gpath)) in &stats.geo_cls {
                if !wear_floor.contains_key(gname) {
                    wear_floor.insert(
                        gname.clone(),
                        floors_pair(itemwear::class_floors_for(items, gcls, gpath)),
                    );
                }
            }
        }
        st.mark("wear floors");
        // elevator cars (`elevator`): the car container of every elevator, drawn at its starting stop
        let mut cars: Vec<Car> = if spec.no_catalog {
            vec![]
        } else {
            place_cars(p4k, &mut out, &mut stats, isrc, cat)
        };
        st.mark("elevator cars");
        let overlay = std::mem::take(&mut stats.overlay);
        let src = GeoSource::with_overlay(p4k, &overlay);
        let mut registry = MatRegistry::with_options(p4k, 256, true, true);
        registry.items = isrc;
        registry.ground = spec.ground;
        progress("bounding spheres");

        // A render node may carry its own material (replacing the cgf's) and a tint palette.  A geometry file with an override that
        // differs from the file's own material becomes its own geometry entry; the palette is a per-instance slot.
        let own: Mutex<HashMap<String, Option<String>>> = Mutex::new(HashMap::new());
        let zone_stub = OwnMaterial {
            src,
            items: isrc,
            cache: &own,
        };

        // seat access entities of the ship decide which of the Deploy / Retract clips play for each seat (adb.rs skip states)
        let mut port_skip: HashMap<String, Vec<(adb::Skip, adb::Skip)>> = HashMap::new();
        if let Some(cat) = cat {
            for x in &spec.extras {
                if let Some(c) = x.cls.as_deref().filter(|c| !c.is_empty()) {
                    for (port, es, xs) in cat.access_skips(c) {
                        port_skip
                            .entry(port.to_lowercase())
                            .or_default()
                            .push((es, xs));
                    }
                }
            }
        }
        st.mark("seat access skips");
        // an entity hung on a helper of another entity of its container (a sign on a door, ParentEntityCryGUID) is placed after its parent
        out.sort_by_key(|r| r.ride.as_ref().is_some_and(|x| x.att));
        let mut by_key: HashMap<GKey, Vec<(usize, Option<Link>)>> = HashMap::new();
        let mut pal_count = Counts::default();
        // the models that have a render-target screen, asked for the entities that show a canvas (`Rec::canvas`)
        let mut screen_geos: HashMap<String, bool> = HashMap::new();
        // interactive entities (doors, seats, turrets): see interact.rs and inter.rs
        let mut tagged: Vec<Tagged> = vec![];
        let mut grips: Vec<Value> = vec![];
        let mut ents_by_uid: HashMap<Key, usize> = HashMap::new(); // loadout item uid / entity key -> its split entity
        let mut rider_root: HashMap<Key, Option<(usize, usize)>> = HashMap::new(); // uid -> (turret entity, joint) of items that ride a turret joint
        let (mut static_doors, mut static_guids) = (0usize, HashSet::<(usize, String)>::new());
        // the tag of every record, with the seat's entrance states filled in
        let tags: Vec<Option<Tag>> = out
            .iter()
            .map(|r| {
                let mut tag = r.tag.clone();
                if let Some(t) = tag.as_mut() {
                    if matches!(t.d.kind, "seat" | "turret") {
                        if let Some(pairs) = t
                            .name
                            .as_deref()
                            .filter(|n| !n.is_empty())
                            .and_then(|n| port_skip.get(&n.to_lowercase()))
                            .filter(|p| !p.is_empty())
                        {
                            // INFERRED: entrances of one seat differ now and then (MPUV): the commonest pair (the first of equals)
                            let mut best = &pairs[0];
                            let mut best_n = pairs.iter().filter(|p| *p == best).count();
                            for p in &pairs[1..] {
                                let n = pairs.iter().filter(|q| *q == p).count();
                                if n > best_n {
                                    best = p;
                                    best_n = n;
                                }
                            }
                            let mut d: Desc = (*t.d).clone();
                            d.ent = Some(best.clone());
                            t.d = Arc::new(d);
                        }
                    }
                }
                tag
            })
            .collect();
        {
            // Ahead of the sequential split below, in parallel: the own material of every model placed with a material override, and
            // the moving parts of every door / seat / turret model (their node tables, .chrparams, animation databases).  Each answer
            // depends only on its key (the model, or the model and the seat description) and is cached under it, so the loop below
            // gets what it would have computed itself.
            let mut ov_names: Vec<&str> = out
                .iter()
                .filter(|r| r.mtl.as_deref().is_some_and(|m| !m.is_empty()))
                .map(|r| r.name.as_str())
                .collect();
            ov_names.sort_unstable();
            ov_names.dedup();
            let (mut doors, mut seats): (Vec<&str>, Vec<(&str, &Arc<Desc>)>) = (vec![], vec![]);
            // one seat per cache key (`Catalog::seat_key`)
            let mut seen_seat: HashSet<String> = HashSet::new();
            for (r, t) in out.iter().zip(&tags) {
                match t {
                    Some(t) if t.d.kind == "door" => doors.push(r.name.as_str()),
                    Some(t)
                        if matches!(t.d.kind, "seat" | "turret" | "aim")
                            && seen_seat.insert(Catalog::seat_key(&r.name, &t.d)) =>
                    {
                        seats.push((r.name.as_str(), &t.d))
                    }
                    _ => {}
                }
            }
            doors.sort_unstable();
            doors.dedup();
            if let Some(c) = cat.filter(|_| !doors.is_empty() || !seats.is_empty()) {
                // The index of every animation database is built here, by this one thread (once per process), before the workers
                // ask for it: it is built without a lock, so workers that all find it missing each build a copy (EMPIRICAL: 2.5 s
                // in the first compile of a process instead of 0.07 s).  Models that name no clip by file never ask for it, so a
                // zone of such doors alone builds it for nothing, once.
                c.clip_index();
            }
            rayon::join(
                || {
                    ov_names.par_iter().for_each(|n| {
                        zone_stub.get(n);
                    })
                },
                || {
                    if let Some(c) = cat {
                        rayon::join(
                            || {
                                doors.par_iter().for_each(|n| {
                                    c.door_groups(&src, n);
                                })
                            },
                            || {
                                seats.par_iter().for_each(|(n, d)| {
                                    c.seat_groups(&src, n, d);
                                })
                            },
                        );
                    }
                },
            );
        }
        st.mark("split: models ahead");
        for (i, (r, tag)) in out.iter().zip(tags).enumerate() {
            let clink = r.car.map(|c| Link {
                to: LinkTo::Car(c),
                gi: None,
            });
            let ov = zone_stub.material_override(&r.name, r.mtl.as_deref());
            // an entity whose class shows a canvas of its own on a screen of its model: the model is a geometry of its own per class
            let ui: Option<String> = r.canvas.clone().filter(|_| {
                inter::has_screen(&src, &mut registry, &zone_stub, &r.name, &mut screen_geos)
            });
            if let Some(p) = r.pal.as_deref().filter(|p| !p.is_empty()) {
                pal_count.add(p);
            }
            // a ship's hull has parts that move by clips of its own (canopy, VTOL engines, wings): each a piece of its own
            let parts_of_hull: Vec<(&str, Arc<Dg>)> = match cat {
                Some(c)
                    if spec.parts.is_some()
                        && spec.hull.as_deref().and_then(|h| gidx_get(p4k, h)).is_some_and(|h| h.name.as_ref() == r.name)
                        && r.ride.is_none()
                        && r.part.is_none()
                        && tag.is_none()
                        && r.m == IDENT =>
                {
                    c.part_groups(&src, &r.name)
                }
                _ => Vec::new(),
            };
            let mut apart: Vec<usize> = Vec::new();
            for (kind, dg) in parts_of_hull {
                let ei = tagged.len();
                for (gi, grp) in dg.groups.iter().enumerate() {
                    let sub = Some(SubSpec {
                        inside: true,
                        nodes: grp.nodes.clone(),
                        part: None,
                    });
                    by_key
                        .entry((r.name.clone(), ov.clone(), sub, ui.clone()))
                        .or_default()
                        .push((i, Some(Link { to: LinkTo::Leaves(ei), gi: Some(gi) })));
                }
                apart.extend(dg.moving.iter().copied());
                tagged.push(Tagged {
                    tag: inter::part_tag(spec.title.as_deref().unwrap_or_default(), kind),
                    m: r.m,
                    geo: r.name.clone(),
                    dg: Some(dg),
                    leaves: vec![],
                    car: None,
                    riders: vec![],
                });
            }
            apart.sort_unstable();
            if let Some((_, split)) = cut.as_ref().filter(|(name, _)| {
                *name == r.name
                    && r.part.is_none()
                    && r.ride.is_none()
                    && tag.is_none()
                    && r.m == IDENT
            }) {
                // the hull in pieces: a geometry for each group of parts and one for what is in none
                for (part, nodes) in split.groups() {
                    let sub = Some(SubSpec {
                        inside: true,
                        nodes,
                        part: Some(part),
                    });
                    by_key
                        .entry((r.name.clone(), ov.clone(), sub, ui.clone()))
                        .or_default()
                        .push((i, clink));
                }
                let mut grouped = split.grouped();
                grouped.extend(apart);
                grouped.sort_unstable();
                grouped.dedup();
                let rest = Some(SubSpec {
                    inside: false,
                    nodes: grouped,
                    part: None,
                });
                by_key
                    .entry((r.name.clone(), ov.clone(), rest, ui.clone()))
                    .or_default()
                    .push((i, clink));
                continue;
            }
            if !apart.is_empty() {
                let rest = Some(SubSpec {
                    inside: false,
                    nodes: apart,
                    part: None,
                });
                by_key
                    .entry((r.name.clone(), ov.clone(), rest, ui.clone()))
                    .or_default()
                    .push((i, clink));
                continue;
            }
            let dg: Option<Arc<Dg>> = match (&tag, cat) {
                (Some(t), Some(c)) if t.d.kind == "door" => c.door_groups(&src, &r.name),
                (Some(t), Some(c)) if matches!(t.d.kind, "seat" | "turret" | "aim") => {
                    c.seat_groups(&src, &r.name, &t.d)
                } // a seat whose model has a chair part that moves, or a turret's rotating joints
                _ => None,
            };
            // a dashboard is no interaction of its own: its class says nothing (or that it is a panel), its model has the animation
            let dash = match cat {
                // (one on a turret joint stays whole: it has to turn with the joint)
                Some(c)
                    if tag.as_ref().is_none_or(|t| t.d.kind == "panel")
                        && r.name.to_lowercase().ends_with(".cga")
                        && !r.ride.as_ref().is_some_and(|rd| {
                            joint_under(rd, &rider_root, &ents_by_uid, &tagged).is_some()
                        }) =>
                {
                    // (a panel stays one unless its model is a dashboard with hand targets)
                    c.dash_groups(&src, &r.name)
                        .filter(|dg| tag.is_none() || dg.hands.iter().any(Option::is_some))
                }
                _ => None,
            };
            // a model that stays put for the controls still says where the hands go (a seat's moving chair says it in its item)
            let moving_seat = dg.as_ref().is_some_and(|dg| dg.turret.is_none())
                && tag.as_ref().is_some_and(|t| t.d.kind == "seat");
            if let Some(c) = cat.filter(|_| {
                dash.is_none() && !moving_seat && r.name.to_lowercase().ends_with(".cga")
            }) {
                let hands = c.hand_helpers(&src, &r.name);
                if hands.iter().any(Option::is_some) {
                    grips.push(json!({ "hands": inter::hand_poses(&r.m, &hands) }));
                }
            }
            let tag = dash.as_ref().map(|_| inter::dash_tag(&r.name)).or(tag);
            let dg = dg.or(dash);
            if let Some(dg) = dg {
                // a door (or seat, or dashboard) with an animation: its moving parts become instances of their own (same matrix), the rest stays
                let t = tag.unwrap();
                let ei = tagged.len();
                if let Some(rd) = &r.ride {
                    ents_by_uid.insert(rd.uid.clone(), ei);
                }
                if let Some(g) = t.guid.as_deref().filter(|g| !g.is_empty()) {
                    // container entities that carry attachments name their parent by GUID (scope = the container instance)
                    ents_by_uid.insert(Key::E(t.scope.unwrap_or(0), g.to_lowercase()), ei);
                }
                for (gi, grp) in dg.groups.iter().enumerate() {
                    let sub = Some(SubSpec {
                        inside: true,
                        nodes: grp.nodes.clone(),
                        part: r.part,
                    });
                    by_key
                        .entry((r.name.clone(), ov.clone(), sub, ui.clone()))
                        .or_default()
                        .push((
                            i,
                            Some(Link {
                                to: LinkTo::Leaves(ei),
                                gi: Some(gi),
                            }),
                        ));
                }
                if dg.rest.as_ref().is_some_and(|v| !v.is_empty()) {
                    let sub = Some(SubSpec {
                        inside: false,
                        nodes: dg.moving.clone(),
                        part: r.part,
                    });
                    by_key
                        .entry((r.name.clone(), ov.clone(), sub, ui.clone()))
                        .or_default()
                        .push((i, clink));
                }
                tagged.push(Tagged {
                    tag: t,
                    m: r.m,
                    geo: r.name.clone(),
                    dg: Some(dg),
                    leaves: vec![],
                    car: r.car,
                    riders: vec![],
                });
                continue;
            }
            if let Some(t) = tag {
                if t.d.kind == "door" {
                    static_doors += 1;
                    if let Some(k) = door_key(&t) {
                        static_guids.insert(k); // a panel linked to it can only say so
                    }
                } else {
                    tagged.push(Tagged {
                        tag: t,
                        m: r.m,
                        geo: r.name.clone(),
                        dg: None,
                        leaves: vec![],
                        car: r.car,
                        riders: vec![],
                    });
                }
            }
            let mut link = clink;
            if let Some(rd) = &r.ride {
                if rd.parent.is_some() {
                    // an item on a turret joint (a gun on the pitch joint) follows that joint
                    let root = joint_under(rd, &rider_root, &ents_by_uid, &tagged);
                    rider_root.insert(rd.uid.clone(), root);
                    if let Some((e, j)) = root {
                        link = Some(Link {
                            to: LinkTo::Riders(e),
                            gi: Some(j),
                        });
                    }
                }
            }
            let whole = r.part.map(|p| SubSpec {
                inside: false,
                nodes: Vec::new(),
                part: Some(p),
            });
            by_key
                .entry((r.name.clone(), ov.clone(), whole, ui.clone()))
                .or_default()
                .push((i, link));
        }
        st.mark("split (overrides, door/seat groups)");
        // a name the records do not hold (some objects name a palette that was never made) gets no slot: nothing to ask for
        let mut counted = pal_count.sorted_desc();
        counted.retain(|&(name, _)| items.is_some_and(|i| i.has_palette(name)));
        let (slots, pal_slots) = palette_slots(&counted);

        // one geometry entry per (file, material override, part): sorted by (name, override or "", key text of sub): "('in', ..."
        // sorts before "None"
        let mut keys: Vec<GKey> = by_key.keys().cloned().collect();
        keys.sort_by(|a, b| {
            (
                a.0.as_str(),
                a.1.as_deref().unwrap_or(""),
                SubSpec::repr(&a.2),
                a.3.as_deref().unwrap_or(""),
            )
                .cmp(&(
                    b.0.as_str(),
                    b.1.as_deref().unwrap_or(""),
                    SubSpec::repr(&b.2),
                    b.3.as_deref().unwrap_or(""),
                ))
        });
        let mut names: Vec<&str> = keys.iter().map(|k| k.0.as_str()).collect();
        names.dedup();

        let mut geoms: Vec<Geom> = vec![];
        let mut geom_key: Vec<usize> = vec![]; // per geometry entry: the key (index in `keys`) whose file gives its bounding sphere
        let mut gid_of: HashMap<GKey, usize> = HashMap::new();
        let (mut livery_gids, mut hull_shared) = (vec![], false);
        let total = out.len();
        let (mut ids, mut mats, mut pals) = (
            Vec::with_capacity(4 + total * 4),
            Vec::with_capacity(total * 48),
            Vec::with_capacity(total),
        );
        let mut wears: Vec<u8> = Vec::with_capacity(total);
        let mut n_inst = 0usize;
        // the geometry and matrix of every instance, for its depth rank
        let mut placed: Vec<(usize, [f64; 12])> = Vec::with_capacity(total);
        let (mut decals, mut decal_table, mut decal_skipped) = (vec![], vec![], 0usize);
        let mut vol: Option<VolOut> = None;
        let (mut lights, mut light_counts) = (vec![], Counts::default());
        // the interaction feed (k=inter) and the elevator feed (k=elev); without a catalog they are the empty documents
        let mut inter_json =
            br#"{"items":[],"models":[],"ladders":[],"turrets":[],"opsets":[],"approx":""}"#
                .to_vec();
        let mut elev_json = br#"{"elevators":[]}"#.to_vec();
        let mut ambience_json = br#"{"spots":[]}"#.to_vec();
        let mut inter_notes: Vec<String> = vec![];
        let mut panel_geos: HashMap<String, bool> = HashMap::new();

        // The detail files of each key, in order up to the first that is missing or holds only cards.  Telling that reads the model,
        // its material and the detail mesh, which for a scatter of dozens of plants was most of the compile: one key a task.
        let lods_of: Vec<Vec<String>> = keys
            .par_iter()
            .map(|(name, ov, sub, _)| {
                let dot = name.rfind('.').unwrap_or(name.len());
                let (stem, ext) = (&name[..dot], &name[dot + 1..]);
                // (the groups of a hull in pieces are told by node numbers, which a detail file need not share)
                let grouped = sub.is_some() && cut.as_ref().is_some_and(|c| c.0 == *name);
                (1..=if grouped { 0 } else { LOD_MAX })
                    .map(|k| format!("{stem}_lod{k}.{ext}"))
                    .take_while(|lod| {
                        src.contains(lod) && !billboard_only(&src, name, lod, ov.as_deref(), isrc)
                    })
                    .collect()
            })
            .collect();
        st.mark("detail files");

        // The bounding spheres (one per distinct geometry file: its .cgf and its mesh file are decompressed, which is most of what
        // is left of a compile once the rest is prepared ahead) are computed on the pool WHILE this thread builds the geometry
        // table, the instance buffer and the feeds: none of those needs a sphere.  The ids, the order of the instances and every
        // feed depend on the keys alone; the spheres are written into the table afterwards, with the bounding box.
        let (sphere_res, ()) = rayon::join(
            || -> HashMap<&str, Result<Bounds, String>> {
                names
                    .par_iter()
                    .map(|n| (*n, compile_bounds(&src, n)))
                    .collect()
            },
            || {
                for (ki, key) in keys.iter().enumerate() {
                    let (name, ov, sub, ui) = (&key.0, &key.1, &key.2, &key.3);
                    let n = by_key[key].len();
                    let wf = |nm: &str| -> Option<(f64, f64)> {
                        wear_floor.get(nm).copied().flatten().or_else(|| {
                            lod_base(nm).and_then(|b| wear_floor.get(&b).copied().flatten())
                        })
                    };
                    let mut register =
                        |nm: &str, count: usize, parent: i64, geoms: &mut Vec<Geom>| -> usize {
                            gid_of.insert(
                                (nm.to_string(), ov.clone(), sub.clone(), ui.clone()),
                                geoms.len(),
                            );
                            geom_key.push(ki);
                            // "p": the base geometry of a LOD file (collision comes from the base); `c` / `r` are filled in below
                            geoms.push(Geom {
                                name: nm.to_string(),
                                c: [0.0; 3],
                                r: 0.0,
                                lods: vec![],
                                n: count,
                                p: parent,
                                mtl: ov.clone(),
                                wear: wf(nm), // LOD files wear like their base file
                                sub: sub.clone(),
                                ui: ui.clone(),
                            });
                            geoms.len() - 1
                        };
                    let g = register(name, n, -1, &mut geoms);
                    for lod in &lods_of[ki] {
                        let lg = register(lod, 0, g as i64, &mut geoms);
                        geoms[g].lods.push(lg);
                    }
                }
                st.mark("geometry table (LOD files)");
                // the geometry entries a livery's material applies to (the hull model and its LOD files): they can be rebuilt with
                // another material without recompiling, see livery_override / livery_geometry.  `hull_shared`: other instances of
                // the hull file use the same entry.
                if spec.parts.is_some() {
                    if let Some(h) = spec.hull.as_deref().filter(|h| !h.is_empty()) {
                        if let Some(hg) = gidx_get(p4k, h) {
                            let ov = zone_stub.material_override(
                                &hg.name,
                                spec.livery.as_ref().and_then(|l| l.material.as_deref()),
                            );
                            let hkey: GKey = (hg.name.to_string(), ov, None, None);
                            if let Some(&g) = gid_of.get(&hkey) {
                                livery_gids = std::iter::once(g)
                                    .chain(geoms[g].lods.iter().copied())
                                    .collect();
                                hull_shared = by_key[&hkey].len() > 1;
                            } else {
                                // a hull in pieces: every piece takes the livery
                                let mut pieces: Vec<usize> = gid_of
                                    .iter()
                                    .filter(|(k, _)| k.0 == hkey.0 && k.1 == hkey.1 && k.3.is_none())
                                    .flat_map(|(_, &g)| std::iter::once(g).chain(geoms[g].lods.iter().copied()))
                                    .collect();
                                pieces.sort_unstable();
                                livery_gids = pieces;
                            }
                        }
                    }
                }
                let mut order: Vec<&GKey> = keys.iter().collect();
                order.sort_by_key(|k| gid_of[*k]);
                for key in &order {
                    let gid = gid_of[*key];
                    for &(ri, link) in &by_key[*key] {
                        let r = &out[ri];
                        if let Some(l) = link {
                            let leaf = Leaf {
                                i: n_inst,
                                gi: l.gi,
                            };
                            match l.to {
                                LinkTo::Leaves(e) => tagged[e].leaves.push(leaf),
                                LinkTo::Riders(e) => tagged[e].riders.push(leaf),
                                LinkTo::Car(c) => cars[c].leaves.push(leaf),
                            }
                        }
                        ids.extend((gid as u32).to_le_bytes());
                        for v in &r.m {
                            mats.extend((*v as f32).to_le_bytes());
                        }
                        pals.push(
                            r.pal
                                .as_deref()
                                .and_then(|p| slots.get(&p.to_ascii_lowercase()))
                                .copied()
                                .unwrap_or(0) as u16,
                        );
                        wears.push(r.wear);
                        placed.push((gid, r.m));
                        n_inst += 1;
                    }
                }
                st.mark("instance buffer");
                (decals, decal_table, decal_skipped) = compile_decals(&stats, &mut registry);
                st.mark("decals");
                let mut volumes = compile_volumes(p4k, &stats);
                for w in &mut volumes.water {
                    let material = w["material"].as_str().unwrap_or("").to_string();
                    if let Some(look) = registry.water_look(&material) {
                        w["look"] = look;
                    }
                }
                vol = Some(volumes);
                st.mark("volumes");
                let mut door_of = HashMap::new();
                if let Some(cat) = cat {
                    let panel_style = PanelStyle::new(p4k);
                    let mut ctx = Ctx {
                        cat,
                        src: &src,
                        registry: &mut registry,
                        own: &zone_stub,
                        panel_style: &panel_style,
                        hull: spec.hull.as_deref(),
                        title: spec.title.as_deref(),
                        ship_cmds: &spec.ship_cmds,
                        panel_geos: &mut panel_geos,
                    };
                    let io = compile_interactables(
                        &mut ctx,
                        &tagged,
                        &stats.ladders,
                        &stats.links,
                        static_doors,
                        &static_guids,
                        &grips,
                    );
                    inter_json = io.json;
                    inter_notes = io.notes;
                    st.mark("interactables");
                    let (doc, en) = compile_elevators(&io.items, &tagged, &cars);
                    if let Some(d) = doc {
                        elev_json = d;
                    }
                    inter_notes.extend(en);
                    st.mark("elevators");
                    door_of = io.door_of;
                }
                (lights, light_counts) = compile_lights(&stats, &door_of);
                st.mark("lights");
                ambience_json = ambience(&stats.sounds);
            },
        );
        st.mark("bounding spheres (the wait left)");
        let vol = vol.expect("set by the closure above");

        // the spheres go into the table: a LOD file has the sphere of its base file
        let mut bad = 0usize;
        let mut counted: HashSet<&str> = HashSet::new();
        let sphere_of_key: Vec<Option<Sphere>> = keys
            .iter()
            .map(|key| match &sphere_res[key.0.as_str()] {
                Ok((s, _)) => *s,
                Err(_) => {
                    // an unreadable cgf still gets instances (drawn once its mesh loads, or never)
                    if counted.insert(key.0.as_str()) {
                        bad += 1;
                    }
                    None
                }
            })
            .collect();
        for (g, &ki) in geoms.iter_mut().zip(&geom_key) {
            let (c, r) = sphere_of_key[ki].unwrap_or(([0.0; 3], 10.0));
            g.c = [rnd(c[0], 4), rnd(c[1], 4), rnd(c[2], 4)];
            g.r = rnd(r, 4);
        }
        let mut by_name_count: HashSet<&str> = HashSet::new();
        for k in &keys {
            by_name_count.insert(&k.0);
        }
        // the zone's bounding box: every instance's sphere
        let (mut mn, mut mx) = ([1e30f64; 3], [-1e30f64; 3]);
        for key in &keys {
            let g = &geoms[gid_of[key]];
            let (gc, gr) = (g.c, g.r);
            for &(ri, _) in &by_key[key] {
                let r = &out[ri];
                let c = ivo::xform(&r.m, gc);
                let s = (0..3)
                    .map(|j| (0..3).map(|i| r.m[i * 4 + j].powi(2)).sum::<f64>().sqrt())
                    .fold(f64::MIN, f64::max);
                for k in 0..3 {
                    mn[k] = mn[k].min(c[k] - gr * s);
                    mx[k] = mx[k].max(c[k] + gr * s);
                }
            }
        }
        if mn[0] > mx[0] {
            mn = [-1.0; 3];
            mx = [1.0; 3];
        }
        let mut inst = (n_inst as u32).to_le_bytes().to_vec();
        inst.extend(ids);
        inst.extend(mats);
        inst.extend(pals.iter().map(|p| p.to_le_bytes()[0])); // + the palette slot's low byte per instance
                           // + one depth rank byte per instance: pieces whose boxes touch differ (see `tierank`); a LOD file has the box of its base file
        let boxes: Vec<Option<Box3>> = placed
            .iter()
            .map(|(gid, m)| {
                sphere_res[keys[geom_key[*gid]].0.as_str()]
                    .as_ref()
                    .ok()
                    .and_then(|(_, b)| b.map(|b| tierank::placed_box(m, b)))
            })
            .collect();
        inst.extend(tierank::ranks(&boxes));
        // + the palette slot's high byte per instance, after the ranks so that the blocks before it stay where they were
        inst.extend(pals.iter().map(|p| p.to_le_bytes()[1]));
        inst.extend(wears); // + how worn each one is, last for the same reason
        st.mark("depth ranks");
        st.mark("spheres into the table, bounding box");
        let mut palettes: Vec<(&str, usize)> = stats
            .palette_order
            .iter()
            .map(|p| (p.as_str(), stats.palettes[p]))
            .collect();
        palettes.sort_by_key(|x| std::cmp::Reverse(x.1));

        let n_lods: usize = geoms.iter().map(|g| g.lods.len()).sum();
        let mut notes = vec![
            format!("{} instances, {} distinct geometry files (+{} LOD files), compiled in {:.0} s", n_inst, by_name_count.len(), n_lods, t0.elapsed().as_secs_f64()),
            "geometry and textures are fetched when the camera needs them; LOD file choice by distance is a viewer heuristic, not the engine's rule".to_string(),
            DRAWN_NOTE.to_string(),
        ];
        if let Some(s) = &spec.only_soc {
            notes.insert(0, format!("showing only {} of this container", s));
        }
        if stats.truncated {
            notes.push(format!(
                "truncated at {} instances (the ?max= limit in the URL)",
                stats.max
            ));
        }
        notes.extend(spec.extra_notes.iter().cloned());
        notes.extend(inter_notes);
        if stats.class_geometry > 0 {
            notes.push(format!(
                "{} entities had no model path of their own: their model comes from the DataCore record of their entity class (Game2.dcb, SGeometryResourceParams), and they are drawn",
                stats.class_geometry
            ));
        }
        if stats.loadout_drawn > 0 {
            notes.push(format!(
                "{} loadout items of {} entities (a bed's console, a table's stools) are drawn on the helper nodes of their entity's model: the game spawns them with the entity",
                stats.loadout_drawn, stats.loadout_entities
            ));
        }
        if stats.no_geometry > 0 {
            notes.push(no_geometry_note(&stats, 6));
        }
        if stats.vis_hulls > 0 {
            notes.push(format!(
                "{} visibility hulls (*_vis.cgf) are not drawn",
                stats.vis_hulls
            ));
        }
        if !stats.missing_geometry.is_empty() {
            notes.push(missing_geometry_note(&stats, 3));
        }
        if bad > 0 {
            notes.push(format!(
                "{} geometry files could not be parsed for a bounding sphere (assumed 10 m)",
                bad
            ));
        }
        if stats.missing_containers > 0 || stats.skipped_containers > 0 {
            notes.push(format!(
                "nested containers: {} not found in the archive, {} skipped (depth / cycle)",
                stats.missing_containers, stats.skipped_containers
            ));
        }
        notes.extend(summarise(&stats.notes));
        if !light_counts.order.is_empty() {
            notes.push(format!(
                "lights: {}",
                light_counts
                    .sorted_desc()
                    .iter()
                    .map(|(t, n)| format!("{} {}", n, t))
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
        if vol.boxes
            + vol.rooms
            + vol.shapes
            + vol.fogs
            + vol.actions
            + vol.navs
            + vol.rconns
            + vol.ledges
            + vol.covers
            + vol.dboxes
            + vol.splines
            > 0
            || !vol.markers.order.is_empty()
        {
            // any of boxes, rooms, shapes, fogs, actions, navs, rconns, ledges, covers, dboxes, splines is non-zero, or markers
            notes.push(format!(
                "volumes (off by default): {} area boxes, {} area shapes, {} rooms (rooms store no volume: a sphere of the entity radius is shown)",
                vol.boxes, vol.shapes, vol.rooms
            ));
            let mk = serde_json::to_string(&vol.markers.to_json()).unwrap();
            notes.push(format!(
                "also off by default: {} fog volumes, {} action areas, {} navigation areas, {} room connectors, {} ledges, {} cover surfaces, {} landing / hangar area boxes, {} splines, markers {}",
                vol.fogs, vol.actions, vol.navs, vol.rconns, vol.ledges, vol.covers, vol.dboxes, vol.splines, counts_text(&vol.markers)
            ));
            let _ = mk;
        }
        if !decal_table.is_empty() {
            notes.push(format!(
                "{} decals in {} materials (projected boxes; {} skipped for lack of a texture)",
                u32::from_le_bytes(decals[..4].try_into().unwrap()),
                decal_table.len(),
                decal_skipped
            ));
        }
        let lv = spec.livery.as_ref();
        let info = json!({
            "asset": spec.title.clone().or_else(|| spec.entry.clone()).unwrap_or_default(),
            "instances": n_inst,
            "geoms": geoms.iter().map(Geom::to_json).collect::<Vec<_>>(),
            "bbox": [mn, mx],
            "frames": ZONE_FRAMES, // geo blobs carry the file's own tangent frame after the indices when their header has "tn"
            "decals": decal_table, "volumes": vol.counts, "water": vol.water, "grades": vol.grades.to_json(), "lights": light_counts.to_json(),
            "palettes": palettes.iter().map(|(p, n)| json!({"path": p, "n": n})).collect::<Vec<_>>(),
            "palslots": pal_slots,
            "livgids": livery_gids, "livshared": hull_shared,
            "livery": match lv { Some(l) => json!({"id": l.id, "palette": ship_pal, "material": l.material}), None => Value::Null },
            "places": spec.parts.iter().flatten().map(|(e, m)| {
                let base = e.rsplit('/').next().unwrap();
                json!({"name": base.rsplit_once('.').map_or(base, |x| x.0), "pos": [rnd(m[3], 3), rnd(m[7], 3), rnd(m[11], 3)]})
            }).collect::<Vec<_>>(),
            "notes": notes, "errors": stats.errors.iter().take(40).collect::<Vec<_>>(),
        });
        let info = serde_json::to_vec(&info).map_err(|e| e.to_string())?;
        st.mark("info document");
        st.finish();
        progress("done");
        let own_cache = own.into_inner().unwrap();
        Ok(Zone {
            p4k,
            items,
            spec,
            overlay,
            registry: Mutex::new(registry),
            texhost: TextureHost::new(p4k),
            geoms: RwLock::new(geoms),
            gid_of: Mutex::new(gid_of),
            own: Mutex::new(own_cache),
            info,
            inst,
            decals,
            volumes: vol.json,
            lights,
            inter: inter_json,
            elev: elev_json,
            ambience: ambience_json,
            panel_geos,
            pal_slots,
            livery_gids,
            geo_cache: Mutex::new(HashMap::new()),
            liv_cache: Mutex::new(HashMap::new()),
            building: Mutex::new(HashMap::new()),
            reg_order: Mutex::new(vec![]),
            reg_ns: Default::default(),
            instance_count: n_inst,
        })
    }

    /// Lets go of the geometry blobs kept for repeated requests. A later request builds its blob again, byte for byte: the
    /// materials and textures it names stay registered.
    pub fn forget_blobs(&self) {
        lock(&self.geo_cache).clear();
        lock(&self.liv_cache).clear();
    }

    fn src(&self) -> GeoSource<'_> {
        GeoSource::with_overlay(self.p4k, &self.overlay)
    }

    // ------------------------------------------------------------------ served data
    pub fn info(&self) -> &[u8] {
        &self.info
    }

    /// Binary: u32 N, u32 gid[N], f32 mat[N][12] (row-major 3x4), u8 palette slot[N] (low byte), u8 depth rank[N] (`tierank`),
    /// u8 palette slot[N] (high byte), u8 wear[N] (`socpak::Entity::wear`); sorted by gid.
    pub fn instances(&self) -> &[u8] {
        &self.inst
    }

    /// Binary: u32 N, u32 material[N] (index into info.decals), f32 matrix[N][12], then u32 sortPriority[N] and u8 depth byte[N] (appended 2026-11-23).
    pub fn decals(&self) -> &[u8] {
        &self.decals
    }

    /// JSON {boxes, rooms, shapes, lightboxes, fogs, actions, navs, markers, rconns, ledges, covers, dboxes, splines}.
    pub fn volumes(&self) -> &[u8] {
        &self.volumes
    }

    /// JSON list of {t: type, n: name, r: radius, b: bulb radius, c: [r, g, b] | null, k: kelvin | null, f: FOV deg, w / h: plane
    /// size, a: active, fl: flare, m: world matrix (12)}.
    pub fn lights(&self) -> &[u8] {
        &self.lights
    }

    /// JSON `{items, models, ladders, turrets, opsets, approx}` for `k=inter`: doors ({leaves: [{i: instance, g: group}], m: model, t:
    /// open seconds, tc: close seconds, open}), `models[m]` = {joints, groups}, dashboards with a take-the-controls animation ({k: "dash", p,
    /// t, tc, m, leaves}; open = deployed), seats and turret seats ({eye, yaw, exit, lim}), panels,
    /// ladders; all in compile (world) coordinates.  `approx` is a note when some door uses the approximate slide, else ''.
    pub fn interactions(&self) -> &[u8] {
        &self.inter
    }

    /// JSON `{elevators: [{id, name, cab, source, at, leaves: [instance index], doors: [door item ids inside the car], stops: [{name,
    /// label, m (12 floats), gate, calls}], legs (n x n {t, fa}), box (rider volume in car-local coordinates or null), panel (car-local
    /// position of the interior panel), accel, speed, slide}]}` for `k=elev`; world (compile) coordinates.
    pub fn elevators(&self) -> &[u8] {
        &self.elev
    }

    /// JSON `{spots: [{at, trigger, db?, pitch?, scale?, delay?}]}` for `k=amb`: the sounds placed in the zone (see
    /// `socpak::entity_ambience`), in world (compile) coordinates.
    pub fn ambience(&self) -> &[u8] {
        &self.ambience
    }

    /// The spec this zone was compiled from.
    pub fn spec(&self) -> &ZoneSpec {
        &self.spec
    }

    pub fn instance_count(&self) -> usize {
        self.instance_count
    }

    pub fn geom_count(&self) -> usize {
        self.geoms.read().unwrap().len()
    }

    pub fn geom(&self, gid: usize) -> Option<Geom> {
        self.geoms.read().unwrap().get(gid).cloned()
    }

    pub fn livery_gids(&self) -> &[usize] {
        &self.livery_gids
    }

    pub fn pal_slots(&self) -> &[String] {
        &self.pal_slots
    }

    /// Number of materials / textures the registry has handed out so far.
    pub fn registry_sizes(&self) -> (usize, usize) {
        let r = self.reg();
        (r.materials.len(), r.textures.len())
    }

    /// Runs `f` on the registry (read only); used by the disk cache to fingerprint the ids handed out so far.
    pub fn with_registry<R>(&self, f: impl FnOnce(&MatRegistry) -> R) -> R {
        f(&self.reg())
    }

    /// The registry's id-bearing state (`MatRegistry::state_json`), taken between two geometry builds.
    pub fn registry_state(&self) -> Value {
        self.reg().state_json()
    }

    /// Adopts a stored registry state that extends the live one (`MatRegistry::adopt_state`); `Err` leaves the registry untouched.
    /// Builds are held off meanwhile, so no blob is made against a half-adopted registry.
    pub fn registry_adopt(&self, st: &Value) -> Result<(), String> {
        self.reg().adopt_state(st)
    }

    /// The registry's texture entry `tid` (`{path, chan, wear}`), if any.
    pub fn texture_entry(&self, tid: usize) -> Option<Value> {
        self.reg().textures.get(tid).cloned()
    }

    /// JSON of one tint palette (`ItemMaterials::palette`), or None.  The palette's stencil map becomes a registry texture (append
    /// only, served like any other: `k=tex&id=`).
    pub fn palette(&self, path: &str) -> Option<Vec<u8>> {
        let mut pal = self.items?.palette(path)?;
        if let Some(tex) = pal
            .get("decal")
            .and_then(|d| d.get("tex"))
            .and_then(Value::as_str)
            .map(str::to_string)
        {
            let tid = if tex.is_empty() {
                -1
            } else {
                self.reg().texture(&tex, "")
            };
            pal["decal"]["tid"] = json!(tid);
        }
        serde_json::to_vec(&pal).ok()
    }

    pub fn palette_names(&self) -> Vec<u8> {
        serde_json::to_vec(&self.items.map_or(vec![], |i| i.palette_names())).unwrap()
    }

    /// Colour chart `i` of the info document's `grades` as served bytes (see `texserve::color_chart`).
    pub fn color_chart(&self, i: usize) -> Option<Vec<u8>> {
        let info: Value = serde_json::from_slice(&self.info).ok()?;
        self.texhost.color_chart(info["grades"]["charts"][i].as_str()?)
    }

    /// The layered shader's hue table as served bytes (see `texserve::hue_lut`).
    pub fn hue_lut(&self) -> Option<Vec<u8>> {
        self.texhost.lut()
    }

    /// (content type, bytes) for registry texture `tid`, or None.  `accept` is the set of compressed families the browser has
    /// ('s3tc', 'bptc').  Raw reply: u32 header length, header JSON {fmt, w, h, mips: [[w, h, size]]}, then the mips largest first,
    /// down to the last one whose sides are multiples of 4.  A miss is not cached: the registry grows as geometry is built.
    pub fn texture(&self, tid: usize, accept: &[&str], size: usize) -> Option<texserve::Served> {
        let e = TexRef::from_json(&self.texture_entry(tid)?)?;
        self.texhost.texture(&e, accept, size)
    }

    // ------------------------------------------------------------------ geometry
    /// The zone's material registry (a thread that panicked in it does not lock the others out).
    fn reg(&self) -> std::sync::MutexGuard<'_, MatRegistry<'a>> {
        lock(&self.registry)
    }

    /// Geometries in the order their registry phase ran (`build_geometry`).  The registry hands out material and texture ids in that
    /// order, so building the same geometries one after the other in this order in a fresh zone gives byte-identical blobs: the check
    /// of the parallel builds (tests, `editorsc-rs zone --threads --check`).
    pub fn build_order(&self) -> Vec<usize> {
        lock(&self.reg_order).clone()
    }

    /// (time the builds' registry phases waited for the registry, time they held it), in seconds, summed over all builds so far.
    pub fn registry_phase_secs(&self) -> (f64, f64) {
        let l = |i: usize| self.reg_ns[i].load(std::sync::atomic::Ordering::Relaxed) as f64 / 1e9;
        (l(0), l(1))
    }

    /// Runs `build` for `key` once: concurrent callers of one key wait for the first and take its result from `cached`; callers of
    /// different keys run in parallel.
    fn build_once<T>(
        &self,
        key: BuildKey,
        cached: impl Fn() -> Option<T>,
        build: impl FnOnce(&Slot) -> Result<T, String>,
    ) -> Result<T, String> {
        let slot = lock(&self.building).entry(key.clone()).or_default().clone();
        lock(&slot.demands).push(budget::demand());
        let r = {
            let _g = lock(&slot.running);
            match cached() {
                Some(v) => Ok(v),
                None => build(&slot),
            }
        };
        // forget the slot (a waiter keeps its own Arc, finds the cached result and returns); a failed build is retried by the next caller
        lock(&self.building).remove(&key);
        r
    }

    /// Mesh blob and collision blob of geometry `gid`, built on the first request (the registry hands out material and texture ids in
    /// the order the builds reach it, so the blobs are only meaningful together with this zone).  The geometries cut from one model
    /// (the `sub`s of a hull's parts, a door's leaves) are built together, as each build reads the whole model.  Builds of different
    /// models run in parallel on the callers' threads: only the registry phase of each (`build_geometries`) is serialised.
    pub fn blobs(&self, gid: usize) -> Result<Arc<GeoBlobs>, String> {
        let hit = || lock(&self.geo_cache).get(&gid).cloned();
        if let Some(b) = hit() {
            return Ok(b);
        }
        let mtl = self.geom(gid).ok_or("no such geometry")?.mtl;
        let group = self.of_one_model(gid);
        let first = group.iter().copied().min().unwrap_or(gid);
        self.build_once((first, false, None), hit, |slot| {
            let missing: Vec<usize> = {
                let cache = lock(&self.geo_cache);
                group
                    .iter()
                    .copied()
                    .filter(|g| !cache.contains_key(g))
                    .collect()
            };
            let mut asked = None;
            for (g, blobs) in self.build_geometries(&missing, mtl.as_deref(), slot)? {
                let blobs = Arc::new(blobs);
                if g == gid {
                    asked = Some(blobs.clone());
                }
                lock(&self.geo_cache).insert(g, blobs);
            }
            asked.ok_or_else(|| "no such geometry".to_owned())
        })
    }

    /// Whether the blobs of a geometry are held, so that asking for them costs nothing.
    pub fn built(&self, gid: usize) -> bool {
        lock(&self.geo_cache).contains_key(&gid)
    }

    pub fn geometry(&self, gid: usize) -> Result<Arc<GeoBlobs>, String> {
        self.blobs(gid)
    }

    /// Binary collision / proxy meshes of a geometry (built together with its render mesh), or None when it has none.  Layout: u32
    /// header length, header JSON {nv, ni, idx16, ranges: [[kind, first index, count, optional class]]}, pad to 4, f32 [x y z] per
    /// vertex, u16 / u32 indices.  Kinds: 'proxy' (render nodes that look like collision proxies) and the collision shape kinds of
    /// builder.rs.
    pub fn collision(&self, gid: usize) -> Result<Option<Vec<u8>>, String> {
        Ok(self.blobs(gid)?.col.clone())
    }

    /// The geometries that are cut from the same model with the same material override as `gid`, itself first.
    fn of_one_model(&self, gid: usize) -> Vec<usize> {
        same_model(&self.geoms.read().unwrap_or_else(|e| e.into_inner()), gid)
    }

    /// Mesh blob and collision blob of a geometry entry; `mtl` replaces the entry's compiled material override.
    fn build_geometry(&self, gid: usize, mtl: Option<&str>) -> Result<GeoBlobs, String> {
        let slot = Slot {
            demands: Mutex::new(vec![budget::demand()]),
            ..Slot::default()
        };
        let built = self.build_geometries(&[gid], mtl, &slot)?.pop();
        built
            .map(|(_, blobs)| blobs)
            .ok_or_else(|| "no such geometry".to_owned())
    }

    /// The blobs of geometry entries of one model (`of_one_model`), with the model read and finished once.
    fn build_geometries(
        &self,
        gids: &[usize],
        mtl: Option<&str>,
        slot: &Slot,
    ) -> Result<Vec<(usize, GeoBlobs)>, String> {
        let name = gids
            .first()
            .and_then(|g| self.geom(*g))
            .ok_or("no such geometry")?
            .name;
        let opts = Options {
            max_render_tris: Some(ZONE_RENDER_TRIS),
            mtl_override: mtl.map(str::to_string),
            ..Options::default()
        };
        // the files and the mesh without the registry (the bulk of the time: archive reads, decompression, the vertex loops) ...
        let items: Option<&dyn crate::items::ItemMaterialSource> = self
            .items
            .map(|i| i as &dyn crate::items::ItemMaterialSource);
        let src = self.src();
        let companion = src.companion(&name);
        let input = src.size(&name) + companion.as_ref().map_or(0, |c| src.size(c));
        let _share = builds_for(input)
            .take(input, || budget::most_urgent(&slot.demands()))
            .ok_or(BUILD_LEFT)?;
        let prepare = || prepare_scene(&self.src(), &name, &opts, items);
        // a file of this zone's own (the overlay) is no other zone's
        let own = |file: &str| self.overlay.contains(file);
        let prepared = if input >= KEPT_PREPARED_MIN_BYTES && !own(&name) && !companion.as_deref().is_some_and(own) {
            let archive = std::ptr::from_ref(self.p4k) as usize;
            let catalogue = self.items.map_or(0, |i| std::ptr::from_ref(i) as usize);
            PREPARED.get((archive, catalogue, name.clone(), opts.mtl_override.clone(), opts.max_render_tris), prepare)
        } else {
            prepare()
        };
        let built = prepared.and_then(|prep| {
            // ... then the registry for the materials, and a copy of the material records the blob needs, so that encoding is lock free
            let t0 = std::time::Instant::now();
            let mut reg = self.reg();
            let t1 = std::time::Instant::now();
            let _hold = HoldTimer(&self.reg_ns[1], t1);
            self.reg_ns[0].fetch_add(
                (t1 - t0).as_nanos() as u64,
                std::sync::atomic::Ordering::Relaxed,
            );
            let (info, parts) = prep.finish(&opts, &mut reg)?;
            lock(&self.reg_order).extend_from_slice(gids);
            let mut used: HashMap<i64, Value> = HashMap::new();
            for m in parts.iter().filter_map(|p| p.mat).filter(|m| *m >= 0) {
                used.entry(m)
                    .or_insert_with(|| reg.materials[m as usize].clone());
            }
            Ok((info, parts, used))
        });
        let (info, parts, used) = match built {
            Ok(x) => x,
            Err(e) if e.starts_with("not an #ivo file") => {
                // Legacy 'CrCh' brushes (see ivo::NotIvo) cannot be read: answer with an empty mesh and no collision, a deliberate and
                // permanent result, instead of a 500 that clients retry.
                let mut head = serde_json::to_vec(&json!({"nv": 0, "ni": 0, "idx16": true, "stride": 24, "ranges": [], "mats": {}, "notes": [e]})).unwrap();
                pad4(&mut head);
                let mesh = with_len(head, &[]);
                return Ok(gids
                    .iter()
                    .map(|g| {
                        let mesh = mesh.clone();
                        (*g, GeoBlobs { mesh, col: None })
                    })
                    .collect());
            }
            Err(e) => return Err(e),
        };
        let mut out = Vec::with_capacity(gids.len());
        for &gid in gids {
            let ge = self.geom(gid).ok_or("no such geometry")?;
            let mine: Vec<builder::Part> = match &ge.sub {
                // one moving part of a door (inside) or what stays (outside): see interact.rs
                Some(sub) => {
                    let keep: HashSet<i64> = sub.nodes.iter().map(|n| *n as i64).collect();
                    let kept = parts
                        .iter()
                        .filter(|pt| keep.contains(&pt.node) == sub.inside);
                    kept.cloned().collect()
                }
                None => parts.clone(),
            };
            let blobs = self.encode_geometry(&ge, mine, &info, &used);
            out.push((gid, blobs));
        }
        Ok(out)
    }

    /// The served blobs of one geometry entry from the parts of its model that are its own.
    fn encode_geometry(
        &self,
        ge: &Geom,
        mut parts: Vec<builder::Part>,
        info: &builder::Info,
        used: &HashMap<i64, Value>,
    ) -> GeoBlobs {
        let (name, ui) = (ge.name.as_str(), ge.ui.as_ref());
        separate_coplanar(&mut parts, used);
        let mut by_mat: BTreeMap<i64, Vec<&builder::Part>> = BTreeMap::new();
        for pt in &parts {
            let m = pt.mat.unwrap_or(-1);
            let hide = m >= 0 && used[&m].get("hide").is_some_and(truthy); // materials.is_rtt_text, mfd::is_hud_screen
            if pt.kind == "render" && !hide {
                by_mat.entry(m).or_default().push(pt);
            }
        }
        let mut vbuf: Vec<u8> = vec![];
        let (mut ranges, mut mats): (Vec<Value>, Map<String, Value>) = (vec![], Map::new());
        let mut idx: Vec<u32> = vec![];
        let mut nv = 0u32;
        // (material number of its own, material it copies, key of its picture) of the screens with a display canvas
        let mut displays = vec![];
        let (mut tn, mut have_tn): (Vec<u8>, bool) = (vec![], false);
        // the second uvs, sent for a geometry with a stencil that is laid out on them (a mesh without them takes its first)
        let second_uv = used
            .values()
            .any(|m| m["layered"]["stencil"]["uv2"] == Value::Bool(true));
        let mut uv2: Vec<u8> = vec![];
        // the dashboard of a seat model / a panel with a display: its render-target screens get an MFD role (`mfd`)
        let base = lod_base(name).unwrap_or_else(|| name.to_owned());
        let gkey = mfd::geo_key(&base);
        let none = Map::new();
        let dash_all = self.items.map_or(&none, ItemMaterials::dashboards);
        let mut dash: Option<Value> = self.items.and_then(|_| dash_all.get(&gkey).cloned());
        let mut dash_role: Option<String> = dash
            .as_ref()
            .and_then(|d| d["role"].as_str().map(str::to_string));
        if dash_role.is_none() && self.panel_geos.get(&gkey).copied().unwrap_or(false) {
            // a door / elevator panel with a display: panel_display
            dash = Some(json!({"screens": {}, "theme": "generic", "mfr": ""}));
            dash_role = Some("panel".to_string());
        }
        for (mid, pts) in &by_mat {
            let rtt = if *mid >= 0 {
                used[mid].get("rtt").and_then(Value::as_str)
            } else {
                None
            };
            let painted = dash_role.is_some() && rtt == Some("screen");
            // some makers' displays are holographic planes like the head-up display's: those the dashboard lists as MFDs or
            // annunciator strips are screens too
            let is_mfd = |node: &str| {
                dash.as_ref()
                    .and_then(|d| mfd::node_kind(d["screens"].as_object()?, node))
                    .is_some_and(|k| k["kind"] == "mfd" || k["kind"] == "annunciator")
            };
            let holographic = dash_role.as_deref().is_some_and(|r| r != "panel")
                && rtt == Some("hud")
                && pts.iter().any(|p| is_mfd(&p.name));
            // a seat dashboard's screens share one material: one range per screen node, so each is its own MFD
            let mut groups: Vec<(Option<&str>, Vec<&builder::Part>)> = vec![];
            for pt in pts {
                let k = if painted || holographic {
                    Some(pt.name.as_str())
                } else {
                    None
                };
                match groups.iter_mut().find(|g| g.0 == k) {
                    Some(g) => g.1.push(pt),
                    None => groups.push((k, vec![*pt])),
                }
            }
            for (node, pts) in &groups {
                let screen = painted || (holographic && node.is_some_and(is_mfd));
                let first = idx.len();
                // a seat's screen with a page of its own, or an annunciator panel, shows the game's display canvas (see bbmfd): the screen's rectangle of the
                // texture is stretched over the whole picture
                let display = node
                    .filter(|_| screen && dash_role.as_deref() != Some("panel"))
                    .and_then(|nd| {
                        dash.as_ref()
                            .and_then(|d| mfd::node_kind(d["screens"].as_object()?, nd))
                    })
                    .and_then(|k| bbmfd::screen_view(k["kind"].as_str()?, k["page"].as_str()?))
                    .and_then(|view| {
                        let uvs = || pts.iter().flat_map(|p| p.uv.iter());
                        let low =
                            uvs().fold([f64::MAX; 2], |m, t| [m[0].min(t[0]), m[1].min(t[1])]);
                        let high =
                            uvs().fold([f64::MIN; 2], |m, t| [m[0].max(t[0]), m[1].max(t[1])]);
                        let span = [high[0] - low[0], high[1] - low[1]];
                        if !(span[0] > 0.0 && span[1] > 0.0) {
                            return None;
                        }
                        let triangles = pts.iter().flat_map(|p| {
                            p.tris.iter().filter_map(|tri| {
                                let at = |i: usize| {
                                    Some((
                                        *p.verts.get(tri[i] as usize)?,
                                        *p.uv.get(tri[i] as usize)?,
                                    ))
                                };
                                let (a, b, c) = (at(0)?, at(1)?, at(2)?);
                                Some(([a.0, b.0, c.0], [a.1, b.1, c.1]))
                            })
                        });
                        let aspect = bbmfd::quad_aspect(triangles, span)?;
                        let mfr = dash.as_ref().and_then(|d| d["mfr"].as_str()).unwrap_or("");
                        Some((bbmfd::key(mfr, view, aspect), low, span))
                    });
                for pt in pts {
                    let n = pt.verts.len();
                    for i in 0..n {
                        let v = pt.verts[i];
                        let t = pt
                            .uv
                            .get(i)
                            .copied()
                            .filter(|_| !pt.uv.is_empty())
                            .unwrap_or([0.0, 0.0]);
                        let t = display.as_ref().map_or(t, |(_, low, span)| {
                            [(t[0] - low[0]) / span[0], (t[1] - low[1]) / span[1]]
                        });
                        let c = if pt.vc.is_empty() {
                            [0xFF; 4]
                        } else {
                            pt.vc.get(i).copied().unwrap_or([0xFF; 4])
                        };
                        for x in [v[0], v[1], v[2], t[0], t[1]] {
                            vbuf.extend((x as f32).to_le_bytes());
                        }
                        vbuf.extend(c);
                        if second_uv {
                            for x in pt.uv2.get(i).copied().unwrap_or(t) {
                                uv2.extend((x as f32).to_le_bytes());
                            }
                        }
                    }
                    if ZONE_FRAMES {
                        if !pt.nrm.is_empty() && !pt.tan.is_empty() && pt.nrm.len() == n {
                            have_tn = true;
                            for (nr, ta) in pt.nrm.iter().zip(pt.tan.iter()) {
                                tn.extend(pack_frame(*nr, *ta));
                            }
                            for _ in pt.nrm.len().min(pt.tan.len())..n {
                                tn.extend([0u8; 8]); // pad when there are fewer tangents than normals or vertices
                            }
                        } else {
                            tn.extend(vec![0u8; 8 * n]);
                        }
                    }
                    for tri in &pt.tris {
                        idx.extend([nv + tri[0], nv + tri[1], nv + tri[2]]);
                    }
                    nv += n as u32;
                }
                let mut rg = vec![json!(first), json!(idx.len() - first), json!(mid)];
                if screen {
                    // node name, default page and kind ('mfd' paginated | 'fixed' one fixed page | '' static): mfd::screen_kinds
                    let nd = node.unwrap_or("");
                    if dash_role.as_deref() == Some("panel") {
                        rg.extend([json!(nd), json!(""), json!("panel")]);
                    } else {
                        let screens = dash
                            .as_ref()
                            .and_then(|d| d["screens"].as_object())
                            .cloned()
                            .unwrap_or_default();
                        let ke = mfd::node_kind(&screens, nd);
                        let kind = ke
                            .as_ref()
                            .map(|k| k["kind"].as_str().unwrap_or("").to_string());
                        rg.extend([
                            json!(nd),
                            json!(ke.as_ref().map_or("", |k| k["page"].as_str().unwrap_or(""))),
                            json!(match kind.as_deref() {
                                Some("instrument") | None => "",
                                Some("mfd") => "mfd",
                                Some(_) => "fixed",
                            }),
                        ]);
                    }
                }
                if let Some((key, ..)) = display {
                    // a material of its own, so that each screen gets its own picture
                    let own = DISPLAY_MATERIALS + ranges.len() as i64;
                    rg[2] = json!(own);
                    displays.push((own, *mid, key));
                }
                ranges.push(Value::Array(rg));
            }
            if *mid >= 0 {
                let m = &used[mid];
                let mut o = Map::new();
                for k in ["color", "emissive", "opacity", "alpha_test", "tex"] {
                    o.insert(k.into(), m[k].clone());
                }
                for k in ["layered", "emit", "md"] {
                    if let Some(v) = m.get(k) {
                        o.insert(k.into(), v.clone());
                    }
                }
                if m.get("vcol").is_some_and(truthy) {
                    o.insert("vcol".into(), json!(true));
                    o.insert("vmode".into(), m.get("vmode").cloned().unwrap_or(json!(1)));
                }
                // "shader": the .mtl shader name (the WebGPU renderer's shading class and shader family modules key on it); "fam": materials.family
                for k in ["maps", "gl", "mfx", "shader", "fam", "sss", "pic", "tm", "eco", "surf"] {
                    if let Some(v) = m.get(k) {
                        o.insert(k.into(), v.clone());
                    }
                }
                if mfd::is_blast_shield(
                    m["shader"].as_str().unwrap_or(""),
                    m["name"].as_str().unwrap_or(""),
                ) {
                    o.insert("shield".into(), json!(true)); // the pilot sees out through it (mfd::is_blast_shield)
                }
                if m.get("trans").is_some_and(truthy) {
                    o.insert("trans".into(), json!(true)); // always blended whatever AlphaTest says (materials.is_translucent)
                }
                if let Some(v) = m.get("fx") {
                    o.insert("fx".into(), v.clone()); // shader family drawn by the closest program (materials.SHADER_FX)
                }
                if let (Some(rtt), Some(role), Some(d)) = (m.get("rtt"), &dash_role, &dash) {
                    // a screen of a seat's dashboard: the viewer draws its MFD (`mfd`); others stay static
                    o.insert("rtt".into(), rtt.clone());
                    o.insert("name".into(), m["name"].clone());
                    o.insert("role".into(), json!(role));
                    o.insert(
                        "pages".into(),
                        if role != "panel" {
                            json!(mfd::role_pages(role))
                        } else {
                            json!([])
                        },
                    );
                    o.insert("theme".into(), d["theme"].clone());
                    o.insert("mfr".into(), d["mfr"].clone());
                    if let Some(v) = m.get("rasp") {
                        o.insert("rasp".into(), v.clone());
                    }
                }
                if let (Some(class), Some("screen")) = (ui, m.get("rtt").and_then(Value::as_str)) {
                    // the screen shows this class's own canvas (see bbcanvas); a seat's dashboard keeps its MFDs
                    if dash_role.as_deref().is_none_or(|r| r == "panel") {
                        o.insert("canvas".into(), json!(class));
                    }
                }
                for (own, _, key) in displays.iter().filter(|d| d.1 == *mid) {
                    let mut shown = o.clone();
                    shown.insert("canvas".into(), json!(key));
                    mats.insert(own.to_string(), Value::Object(shown));
                }
                mats.insert(mid.to_string(), Value::Object(o));
            }
        }
        let idx16 = nv < 65536;
        let mut hd = Map::new();
        hd.insert("nv".into(), json!(nv));
        hd.insert("ni".into(), json!(idx.len()));
        hd.insert("idx16".into(), json!(idx16));
        hd.insert("stride".into(), json!(24));
        hd.insert("ranges".into(), Value::Array(ranges));
        hd.insert("mats".into(), Value::Object(mats));
        hd.insert(
            "notes".into(),
            json!(info.notes.iter().take(3).collect::<Vec<_>>()),
        );
        let mut body = vbuf;
        if idx16 {
            for i in &idx {
                body.extend((*i as u16).to_le_bytes());
            }
        } else {
            for i in &idx {
                body.extend(i.to_le_bytes());
            }
        }
        while !body.len().is_multiple_of(4) {
            body.push(0);
        }
        if have_tn {
            hd.insert("tn".into(), json!(body.len()));
            body.extend(tn);
        }
        if !uv2.is_empty() {
            hd.insert("uv2".into(), json!(body.len()));
            body.extend(uv2);
        }
        let mut head = serde_json::to_vec(&Value::Object(hd)).unwrap();
        pad4(&mut head);
        let col = collision_blob(&parts);
        GeoBlobs {
            mesh: with_len(head, &body),
            col,
        }
    }

    // ------------------------------------------------------------------ compile snapshot (disk cache)
    /// The compile's result as bytes (own format, `Zone::from_snapshot` reads it back): the served documents, the geometry table, the
    /// overlay (designer brushes read out of the containers) and the registry as the compile left it.  Taken right after the compile:
    /// geometries added later (`add_geometry`) and registry growth from geometry builds are not part of it (the cache keeps the
    /// registry separately, see zonecache.rs).
    pub fn snapshot(&self) -> Vec<u8> {
        let mut w = Writer::new();
        w.buf.extend(SNAP_MAGIC);
        w.uv(self.instance_count as u64);
        for b in [
            &self.info,
            &self.inst,
            &self.decals,
            &self.volumes,
            &self.lights,
            &self.inter,
            &self.elev,
            &self.ambience,
        ] {
            w.bytes(b);
        }
        let mut pg: Vec<(&String, &bool)> = self.panel_geos.iter().collect();
        pg.sort();
        w.uv(pg.len() as u64);
        for (k, v) in pg {
            w.str(k);
            w.u8(*v as u8);
        }
        w.strs(&self.pal_slots);
        w.uv(self.livery_gids.len() as u64);
        for g in &self.livery_gids {
            w.uv(*g as u64);
        }
        let geoms = self.geoms.read().unwrap();
        w.uv(geoms.len() as u64);
        for g in geoms.iter() {
            w.value(&g.to_json());
        }
        let mut names: Vec<&str> = self.overlay.names().collect();
        names.sort();
        w.uv(names.len() as u64);
        for n in names {
            w.str(n);
            w.bytes(&self.overlay.get(n).unwrap().data);
        }
        w.value(&self.reg().state_json());
        w.buf
    }

    /// Rebuilds a zone from `snapshot` bytes and the spec it was compiled from; `None` on any inconsistency (the caller compiles).
    pub fn from_snapshot(
        p4k: &'a P4k,
        items: Option<&'a ItemMaterials>,
        spec: ZoneSpec,
        bytes: &[u8],
    ) -> Option<Zone<'a>> {
        if bytes.get(..SNAP_MAGIC.len())? != SNAP_MAGIC {
            return None;
        }
        let mut r = Reader::new(&bytes[SNAP_MAGIC.len()..]);
        let instance_count = r.uv()? as usize;
        let mut docs: Vec<Vec<u8>> = vec![];
        for _ in 0..SNAP_DOCS {
            docs.push(r.bytes()?.to_vec());
        }
        let mut panel_geos = HashMap::new();
        for _ in 0..r.count()? {
            let k = r.string()?;
            panel_geos.insert(k, r.u8()? != 0);
        }
        let pal_slots = r.strs()?;
        let mut livery_gids = vec![];
        for _ in 0..r.count()? {
            livery_gids.push(r.uv()? as usize);
        }
        let mut geoms = vec![];
        let mut gid_of: HashMap<GKey, usize> = HashMap::new();
        for i in 0..r.count()? {
            let g = Geom::from_json(&r.value()?)?;
            gid_of.insert(
                (g.name.clone(), g.mtl.clone(), g.sub.clone(), g.ui.clone()),
                i,
            );
            geoms.push(g);
        }
        let mut overlay = Overlay::default();
        for _ in 0..r.count()? {
            let n = r.string()?;
            overlay.insert(n, r.bytes()?.to_vec());
        }
        let state = r.value()?;
        if !r.done() {
            return None;
        }
        let mut registry = MatRegistry::with_options(p4k, 256, true, true);
        registry.items = items.map(|i| i as &dyn crate::items::ItemMaterialSource);
        registry.adopt_state(&state).ok()?;
        let mut d = docs.into_iter();
        let mut next = || d.next();
        Some(Zone {
            p4k,
            items,
            spec,
            overlay,
            registry: Mutex::new(registry),
            texhost: TextureHost::new(p4k),
            geoms: RwLock::new(geoms),
            gid_of: Mutex::new(gid_of),
            own: Mutex::new(HashMap::new()),
            info: next()?,
            inst: next()?,
            decals: next()?,
            volumes: next()?,
            lights: next()?,
            inter: next()?,
            elev: next()?,
            ambience: next()?,
            panel_geos,
            pal_slots,
            livery_gids,
            geo_cache: Mutex::new(HashMap::new()),
            liv_cache: Mutex::new(HashMap::new()),
            building: Mutex::new(HashMap::new()),
            reg_order: Mutex::new(vec![]),
            reg_ns: Default::default(),
            instance_count,
        })
    }

    // ------------------------------------------------------------------ geometry registered after the compile
    /// Geometry id (and its LOD ids) of the model at `path` (a record path), registering it after the compile when no instance used it
    /// yet.  Returns (id, [new geometry ids]).  None when the model is not in the archive.  Used by the loadout swap endpoint
    /// (the viewer appends the instances): a swapped-in item's model is not in the compiled instance list.
    pub fn add_geometry(&self, path: &str) -> Option<(usize, Vec<usize>)> {
        let ge = gidx_get(self.p4k, path)?;
        let name = ge.name.to_string();
        let mut gid_of = self.gid_of.lock().unwrap();
        if let Some(&g) = gid_of.get(&(name.clone(), None, None, None)) {
            return Some((g, vec![]));
        }
        let (c, r) = compile_sphere(&self.src(), &name)
            .ok()
            .flatten()
            .unwrap_or(([0.0; 3], 10.0));
        let mut geoms = self.geoms.write().unwrap();
        let mut new = vec![];
        let mut reg = |nm: &str, parent: i64, geoms: &mut Vec<Geom>| -> usize {
            geoms.push(Geom {
                name: nm.to_string(),
                c: [rnd(c[0], 4), rnd(c[1], 4), rnd(c[2], 4)],
                r: rnd(r, 4),
                lods: vec![],
                n: 0,
                p: parent,
                mtl: None,
                wear: None,
                sub: None,
                ui: None,
            });
            gid_of.insert((nm.to_string(), None, None, None), geoms.len() - 1);
            new.push(geoms.len() - 1);
            geoms.len() - 1
        };
        let base = reg(&name, -1, &mut geoms);
        let dot = name.rfind('.').unwrap_or(name.len());
        for k in 1..=LOD_MAX {
            let lod = format!("{}_lod{}.{}", &name[..dot], k, &name[dot + 1..]);
            let items = self
                .items
                .map(|i| i as &dyn crate::items::ItemMaterialSource);
            if !self.src().contains(&lod) || billboard_only(&self.src(), &name, &lod, None, items) {
                break;
            }
            let lg = reg(&lod, base as i64, &mut geoms);
            geoms[base].lods.push(lg);
        }
        Some((base, new))
    }

    /// `{geoms: entries with id >= known (what the client has not seen), inst: [{g, m, cls, port}], missing: [path]}` for the items
    /// (swaps::diff `add`) that replace default loadout items.  Items whose model is not in the archive are listed in `missing`.
    pub fn swap_instances(&self, adds: &[Value], known: usize) -> Value {
        let (mut inst, mut missing) = (vec![], vec![]);
        for a in adds {
            let g = a.get("g").and_then(Value::as_str).unwrap_or("");
            match self.add_geometry(g) {
                None => missing.push(json!(g)),
                Some((gid, _)) => inst.push(json!({"g": gid, "m": a.get("m").cloned().unwrap_or(Value::Null), "cls": a.get("cls").cloned().unwrap_or(Value::Null), "port": a.get("port").cloned().unwrap_or(Value::Null)})),
            }
        }
        let geoms: Vec<Value> = self
            .geoms
            .read()
            .unwrap()
            .iter()
            .enumerate()
            .filter(|(i, _)| *i >= known)
            .map(|(i, g)| {
                let mut v = g.to_json();
                v["id"] = json!(i);
                v
            })
            .collect();
        json!({"geoms": geoms, "inst": inst, "missing": missing})
    }

    // ------------------------------------------------------------------ liveries
    fn own_material(&self, name: &str) -> Option<String> {
        OwnMaterial {
            src: self.src(),
            items: self
                .items
                .map(|i| i as &dyn crate::items::ItemMaterialSource),
            cache: &self.own,
        }
        .get(name)
    }

    /// The material override a render node of geometry file `name` gets for livery material `mtl` (None = the file's own material).
    /// One rule for the compile and for live livery swaps, so both give the same assignment.
    pub fn material_override(&self, name: &str, mtl: Option<&str>) -> Option<String> {
        OwnMaterial {
            src: self.src(),
            items: self
                .items
                .map(|i| i as &dyn crate::items::ItemMaterialSource),
            cache: &self.own,
        }
        .material_override(name, mtl)
    }

    /// Material override of the hull model for a livery (None = the hull's own material).
    pub fn livery_override(&self, livery: Option<&Livery>) -> Option<String> {
        let g0 = *self.livery_gids.first()?;
        let name = self.geom(g0)?.name;
        let _ = self.own_material(&name);
        self.material_override(&name, livery.and_then(|l| l.material.as_deref()))
    }

    /// Binary mesh (as `geometry`) of a hull geometry entry (`livery_gids`) wearing `livery`'s material.  Same vertices and indices as
    /// the compiled entry (a livery never changes geometry, only the material ranges' ids and the `mats` table; INFERRED from the
    /// livery data model).  Material and texture ids come from this zone's registry, so `tex&id=` serves their maps.  Cached per
    /// (entry, material).
    pub fn livery_geometry(
        &self,
        gid: usize,
        livery: Option<&Livery>,
    ) -> Result<Option<Arc<Vec<u8>>>, String> {
        if !self.livery_gids.contains(&gid) {
            return Ok(None);
        }
        let ov = self.livery_override(livery);
        if ov == self.geom(gid).and_then(|g| g.mtl) {
            return Ok(Some(Arc::new(self.geometry(gid)?.mesh.clone())));
        }
        let key = (gid, ov.clone());
        let hit = || lock(&self.liv_cache).get(&key).cloned();
        let b = self.build_once((gid, true, ov.clone()), hit, |_| {
            let b = Arc::new(self.build_geometry(gid, ov.as_deref())?.mesh);
            lock(&self.liv_cache).insert(key.clone(), b.clone());
            Ok(b)
        })?;
        Ok(Some(b))
    }
}

fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64() != Some(0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}

/// Text of a table of counts: `{'a': 1, 'b': 2}` (empty: `{}`).
fn counts_text(c: &Counts) -> String {
    format!(
        "{{{}}}",
        c.order
            .iter()
            .map(|k| format!("'{}': {}", k, c.n[k]))
            .collect::<Vec<_>>()
            .join(", ")
    )
}

/// Function name -> material key of a geometry file's own material (None when it has none), cached.
struct OwnMaterial<'x, 'y> {
    src: GeoSource<'x>,
    items: Option<&'x dyn crate::items::ItemMaterialSource>,
    cache: &'y Mutex<HashMap<String, Option<String>>>,
}

impl OwnMaterial<'_, '_> {
    fn get(&self, name: &str) -> Option<String> {
        if let Some(v) = self.cache.lock().unwrap().get(name) {
            return v.clone();
        }
        let v = (|| -> Option<String> {
            let data = self.src.read(name)?.ok()?;
            let mp = material_path(&data).ok()??;
            Some(mkey(
                &resolve_material_path(self.src.p4k, name, Some(&mp), self.items)
                    .0
                    .unwrap_or_default(),
            ))
        })();
        self.cache
            .lock()
            .unwrap()
            .insert(name.to_string(), v.clone());
        v
    }

    /// The material override a render node of geometry file `name` gets for material `mtl` (None = the file's own material).
    fn material_override(&self, name: &str, mtl: Option<&str>) -> Option<String> {
        let ov = mtl
            .filter(|m| !m.is_empty())
            .and_then(normalise_material_name)?;
        if self.get(name).as_deref() == Some(mkey(&ov).as_str()) {
            return None; // the same material the file already has
        }
        Some(ov)
    }
}

fn collision_blob(parts: &[builder::Part]) -> Option<Vec<u8>> {
    let mut by_kind: BTreeMap<(&str, &str), Vec<&builder::Part>> = BTreeMap::new();
    for pt in parts {
        if pt.kind != "render" && !pt.tris.is_empty() {
            by_kind
                .entry((pt.kind.as_str(), pt.cls.as_deref().unwrap_or("")))
                .or_default()
                .push(pt);
        }
    }
    if by_kind.is_empty() {
        return None;
    }
    let (mut verts, mut idx, mut ranges, mut nv) = (
        Vec::<u8>::new(),
        Vec::<u32>::new(),
        Vec::<Value>::new(),
        0u32,
    );
    for ((kind, cls), pts) in &by_kind {
        let first = idx.len();
        for pt in pts {
            for v in &pt.verts {
                for x in v {
                    verts.extend((*x as f32).to_le_bytes());
                }
            }
            for tri in &pt.tris {
                idx.extend([nv + tri[0], nv + tri[1], nv + tri[2]]);
            }
            nv += pt.verts.len() as u32;
        }
        let mut r = vec![json!(kind), json!(first), json!(idx.len() - first)];
        if !cls.is_empty() {
            r.push(json!(cls)); // cls: see builder::collision_class
        }
        ranges.push(Value::Array(r));
    }
    let idx16 = nv < 65536;
    let mut head =
        serde_json::to_vec(&json!({"nv": nv, "ni": idx.len(), "idx16": idx16, "ranges": ranges}))
            .unwrap();
    pad4(&mut head);
    let mut body = verts;
    for i in &idx {
        if idx16 {
            body.extend((*i as u16).to_le_bytes());
        } else {
            body.extend(i.to_le_bytes());
        }
    }
    Some(with_len(head, &body))
}

// ---------------------------------------------------------------------------------------------------------------------------
// the background job and the feed

/// One answer of the feed: HTTP status, content type, body, and whether the web layer may cache it (`Cache-Control: max-age=3600`;
/// the status feed is `no-store`).
#[derive(Debug, Clone)]
pub struct Reply {
    pub status: u16,
    pub content_type: &'static str,
    pub body: Arc<Vec<u8>>,
    pub cacheable: bool,
}

impl Reply {
    fn new(status: u16, ct: &'static str, body: impl Into<Vec<u8>>, cacheable: bool) -> Reply {
        Reply {
            status,
            content_type: ct,
            body: Arc::new(body.into()),
            cacheable,
        }
    }
}

/// The parsed query of a feed request (`k=`, `id=`, `accept=`, `size=`, `name=`).
#[derive(Debug, Clone, Default)]
pub struct FeedQuery {
    pub kind: String,
    /// None when missing or not an integer (a malformed one is answered with 400 "bad id", a missing one is -1)
    pub id: Option<i64>,
    pub bad_id: bool,
    pub accept: Vec<String>,
    pub size: Option<usize>,
    pub name: String,
}

impl FeedQuery {
    /// From the raw query pairs of the URL (already percent-decoded).
    pub fn from_pairs(pairs: &[(String, String)]) -> FeedQuery {
        let get = |k: &str| pairs.iter().find(|(a, _)| a == k).map(|(_, v)| v.as_str());
        let mut q = FeedQuery {
            kind: get("k").unwrap_or("status").to_string(),
            id: Some(-1),
            ..Default::default()
        };
        if let Some(v) = get("id") {
            match v.trim().parse::<i64>() {
                Ok(n) => q.id = Some(n),
                Err(_) => q.bad_id = true,
            }
        }
        q.accept = get("accept")
            .unwrap_or("")
            .split(',')
            .filter(|f| *f == "s3tc" || *f == "bptc")
            .map(str::to_string)
            .collect();
        q.size = Some(
            get("size")
                .and_then(|s| s.trim().parse::<usize>().ok())
                .unwrap_or(texserve::TEX_DEFAULT),
        );
        q.name = get("name").unwrap_or("").to_string();
        q
    }
}

/// A zone compiled in a background thread, with the progress `k=status` reports.
pub struct ZoneJob {
    state: Mutex<(String, String, Option<String>)>,
    zone: OnceLock<Zone<'static>>,
    /// state the web layer hangs on the job (e.g. the zone's disk cache); lives and dies with the job
    pub aux: OnceLock<Box<dyn std::any::Any + Send + Sync>>,
}

/// Where a zone's compile snapshot is kept (the web layer's disk cache): `load` returns the stored bytes, `store` keeps new ones.
pub trait ZoneStore: Send + Sync {
    fn load(&self) -> Option<Vec<u8>>;
    fn store(&self, bytes: &[u8], build_ms: f64);
}

impl ZoneJob {
    /// Starts the compile on its own thread and returns at once.  The archive and the item records must outlive the job (`'static`: the
    /// server leaks its one `P4k` / `ItemMaterials`, or keeps them in a `static`).
    pub fn spawn(
        p4k: &'static P4k,
        items: Option<&'static ItemMaterials>,
        spec: ZoneSpec,
    ) -> Arc<ZoneJob> {
        Self::spawn_with(p4k, items, spec, None)
    }

    /// [`ZoneJob::spawn`] with a snapshot store: a stored snapshot replaces the compile, a fresh compile is stored (after the zone is
    /// ready, on the same thread).
    pub fn spawn_with(
        p4k: &'static P4k,
        items: Option<&'static ItemMaterials>,
        spec: ZoneSpec,
        store: Option<Arc<dyn ZoneStore>>,
    ) -> Arc<ZoneJob> {
        let job = Arc::new(ZoneJob {
            state: Mutex::new(("compiling".into(), String::new(), None)),
            zone: OnceLock::new(),
            aux: OnceLock::new(),
        });
        let j = job.clone();
        std::thread::spawn(move || j.run(p4k, items, spec, store));
        job
    }

    /// Compiles on the calling thread (tests, the command line).
    pub fn run_blocking(
        p4k: &'static P4k,
        items: Option<&'static ItemMaterials>,
        spec: ZoneSpec,
    ) -> Arc<ZoneJob> {
        let job = Arc::new(ZoneJob {
            state: Mutex::new(("compiling".into(), String::new(), None)),
            zone: OnceLock::new(),
            aux: OnceLock::new(),
        });
        job.run(p4k, items, spec, None);
        job
    }

    fn run(
        &self,
        p4k: &'static P4k,
        items: Option<&'static ItemMaterials>,
        spec: ZoneSpec,
        store: Option<Arc<dyn ZoneStore>>,
    ) {
        let progress = |t: &str| self.state.lock().unwrap().1 = t.to_string();
        let t0 = std::time::Instant::now();
        // a stored snapshot (rebuilt inside catch_unwind too: a damaged one must never take the server down) replaces the compile
        let restored = store.as_ref().and_then(|s| {
            let bytes = s.load()?;
            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                Zone::from_snapshot(p4k, items, spec.clone(), &bytes)
            }))
            .ok()
            .flatten();
            if r.is_none() {
                eprintln!("zone snapshot unusable: compiling");
            }
            r
        });
        let fresh = restored.is_none();
        // a panic in the compile is reported through the status instead of killing the thread silently
        let r = match restored {
            Some(z) => {
                progress("done"); // the status document of a finished compile
                Ok(Ok(z))
            }
            None => std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                Zone::compile(p4k, items, spec, &progress)
            })),
        };
        let ms = t0.elapsed().as_secs_f64() * 1000.0;
        if std::env::var_os("P4K_TIMING").is_some() {
            eprintln!(
                "zone {}: {:.0} ms",
                if fresh {
                    "compiled"
                } else {
                    "restored from the disk cache"
                },
                ms
            );
        }
        let mut st = self.state.lock().unwrap();
        match r {
            Ok(Ok(z)) => {
                let _ = self.zone.set(z);
                st.0 = "ready".into();
                drop(st);
                if let (true, Some(s), Some(z)) = (fresh, &store, self.zone.get()) {
                    s.store(&z.snapshot(), ms);
                }
            }
            Ok(Err(e)) => {
                st.2 = Some(e);
                st.0 = "error".into();
            }
            Err(_) => {
                st.2 = Some("panic in the zone compile".into());
                st.0 = "error".into();
            }
        }
    }

    /// (state, phase, error): state is "compiling" | "ready" | "error".
    pub fn status(&self) -> (String, String, Option<String>) {
        self.state.lock().unwrap().clone()
    }

    /// The `k=status` body: `{"state": "ready", "phase": "done", "error": null}` (with a space after the separators: the page and its tests compare the text).
    pub fn status_json(&self) -> Vec<u8> {
        let (s, p, e) = self.status();
        let q = |x: &str| serde_json::to_string(x).unwrap();
        format!(
            "{{\"state\": {}, \"phase\": {}, \"error\": {}}}",
            q(&s),
            q(&p),
            e.map_or("null".to_string(), |e| q(&format!(
                "RuntimeError({})",
                q(&e)
            )))
        )
        .into_bytes()
    }

    pub fn zone(&self) -> Option<&Zone<'static>> {
        self.zone.get()
    }

    /// One request of the `/zonedata/<file>` feed (everything except the ship-only kinds `liveries`, `loadout`, `hull` ..., which belong
    /// to the DataCore routes, and `lv=` livery geometry: use [`Zone::livery_geometry`]).  Statuses:
    /// 409 until ready, 400 bad request / bad id, 404 no texture, 500 on a failed build, 204 for "no collision".
    pub fn serve(&self, q: &FeedQuery) -> Reply {
        if q.kind == "status" {
            return Reply::new(200, "application/json", self.status_json(), false);
        }
        let Some(z) = self.zone() else {
            return Reply::new(409, "text/plain", "zone not ready", false);
        };
        if q.bad_id {
            return Reply::new(400, "text/plain", "bad id", false);
        }
        let ident = q.id.unwrap_or(-1);
        let json = |b: &[u8]| Reply::new(200, "application/json", b, true);
        let bin = |b: &[u8]| Reply::new(200, "application/octet-stream", b, true);
        let gid = (ident >= 0 && (ident as usize) < z.geom_count()).then_some(ident as usize);
        match (q.kind.as_str(), gid) {
            ("info", _) => json(z.info()),
            ("palette", _) => match z.palette(&q.name) {
                Some(b) => json(&b),
                None => Reply::new(404, "text/plain", "no such palette", false),
            },
            ("palettes", _) => json(&z.palette_names()),
            ("chart", _) => match usize::try_from(ident).ok().and_then(|i| z.color_chart(i)) {
                Some(b) => bin(&b),
                None => Reply::new(404, "text/plain", "no such chart", false),
            },
            ("huelut", _) => match z.hue_lut() {
                Some(b) => bin(&b),
                None => Reply::new(404, "text/plain", "no hue table", false),
            },
            ("lights", _) => json(z.lights()),
            ("inter", _) => json(z.interactions()),
            ("elev", _) => json(z.elevators()),
            ("amb", _) => json(z.ambience()),
            ("volumes", _) => json(z.volumes()),
            ("decals", _) => bin(z.decals()),
            ("inst", _) => bin(z.instances()),
            ("geo", Some(g)) => match z.geometry(g) {
                Ok(b) => bin(&b.mesh),
                Err(e) => Reply::new(500, "text/plain", format!("RuntimeError({:?})", e), false),
            },
            ("col", Some(g)) => match z.collision(g) {
                Ok(Some(b)) => bin(&b),
                Ok(None) => Reply::new(204, "application/octet-stream", vec![], false),
                Err(e) => Reply::new(500, "text/plain", format!("RuntimeError({:?})", e), false),
            },
            ("tex", _) => {
                let accept: Vec<&str> = q.accept.iter().map(String::as_str).collect();
                let got = (ident >= 0)
                    .then(|| {
                        z.texture(
                            ident as usize,
                            &accept,
                            q.size.unwrap_or(texserve::TEX_DEFAULT),
                        )
                    })
                    .flatten();
                match got {
                    Some((ct, b)) => Reply {
                        status: 200,
                        content_type: ct,
                        body: b,
                        cacheable: true,
                    },
                    None => Reply::new(404, "text/plain", "no texture", false),
                }
            }
            _ => Reply::new(400, "text/plain", "bad request", false),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::budget::Urgency;

    #[test]
    fn palette_names_that_differ_in_case_share_a_slot_and_all_fit() {
        // most used first, as `Counts::sorted_desc` gives them: two spellings of one record together outrank the third
        let (slots, names) = palette_slots(&[("a/Red", 3), ("b/blue", 4), ("A/red", 2)]);
        assert_eq!(names, ["a/Red", "b/blue"]);
        assert_eq!((slots["a/red"], slots["b/blue"]), (1, 2));
        let many: Vec<String> = (0..PAL_SLOTS + 5).map(|i| format!("p{i}")).collect();
        let counted: Vec<(&str, usize)> = many.iter().map(|p| (p.as_str(), 1)).collect();
        let (slots, names) = palette_slots(&counted);
        assert_eq!((slots.len(), names.len()), (PAL_SLOTS - 1, PAL_SLOTS - 1));
        // a station's hangar needs more slots than a byte names
        assert!(slots.values().max() > Some(&usize::from(u8::MAX)));
    }

    #[test]
    fn a_small_build_does_not_wait_behind_a_large_one() {
        let _all = builds_for(BUILD_INPUT_BYTES).take(BUILD_INPUT_BYTES, || Some(Urgency::Waited));
        let _small = builds_for(SMALL_INPUT_MAX_BYTES).take(SMALL_INPUT_MAX_BYTES, || Some(Urgency::Waited));
        assert!(!std::ptr::eq(
            builds_for(SMALL_INPUT_MAX_BYTES),
            builds_for(SMALL_INPUT_MAX_BYTES + 1)
        ));
    }

    #[test]
    fn builds_read_more_at_once_only_with_memory_to_spare() {
        assert_eq!(input_limit(0), BUILD_INPUT_BYTES);
        assert_eq!(input_limit(16 << 30), 107_374_182);
        assert_eq!(input_limit(64 << 30), BUILD_INPUT_BYTES_MOST);
    }

    #[test]
    fn the_cuts_of_one_model_with_one_material_are_built_together() {
        let geom = |name: &str, mtl: Option<&str>| Geom {
            name: name.to_owned(),
            c: [0.0; 3],
            r: 1.0,
            lods: vec![],
            n: 1,
            p: -1,
            mtl: mtl.map(str::to_owned),
            wear: None,
            sub: None,
            ui: None,
        };
        let geoms = [
            geom("hull.cga", None),
            geom("seat.cga", None),
            geom("hull.cga", None),
            geom("hull.cga", Some("red")),
        ];
        assert_eq!(same_model(&geoms, 2), [2, 0]);
        assert_eq!(same_model(&geoms, 1), [1]);
        assert_eq!(same_model(&geoms, 3), [3]);
        assert_eq!(same_model(&geoms, 9), [9]);
    }

    #[test]
    fn a_card_material_is_told_by_its_name() {
        for name in [
            "billboard_a",
            "Billboards",
            "bboard_c",
            "bb_a",
            "imposter_x",
        ] {
            assert!(names_cards(name), "{name}");
        }
        for name in ["leaves", "bark", "rubber_bb", "board"] {
            assert!(!names_cards(name), "{name}");
        }
    }

    #[test]
    fn a_platform_light_takes_the_states_its_manager_names() {
        let light =
            json!({"group": [3, "ab"], "attached": true, "states": {"Emergency": {"i": 5.0}}});
        let managers = vec![(
            3,
            json!({"group": "ab", "platform": "cd", "moving": "Emergency", "up": "Default", "down": "Default"}),
        )];
        let door_of = HashMap::from([((3, "CD".to_string()), 7)]);
        assert_eq!(
            super::platform_of(&light, &managers, &door_of),
            Some(json!({"item": 7, "ride": true, "moving": {"i": 5.0}, "up": null, "down": null}))
        );
        // another copy of the container, with no manager of its own
        assert_eq!(
            super::platform_of(&json!({"group": [4, "ab"]}), &managers, &door_of),
            None
        );
    }

    #[test]
    fn a_companion_light_counts_only_near_the_pieces_of_the_room() {
        let room = [[0.0, 0.0, 0.0], [10.0, 6.0, 3.0]];
        assert!(within_margin(&room, [5.0, 3.0, 1.0], 4.0));
        assert!(within_margin(&room, [13.9, -3.9, 0.0], 4.0));
        assert!(!within_margin(&room, [14.1, 3.0, 1.0], 4.0));
        assert!(!within_margin(&room, [5.0, 3.0, -4.1], 4.0));
        assert!(!within_margin(&[], [0.0; 3], 4.0));
    }

    #[test]
    fn the_siblings_of_a_room_stand_at_its_spot_and_come_with_the_matrix_to_its_inside() {
        let at = |x: f64, y: f64, z: f64| [1.0, 0.0, 0.0, x, 0.0, 1.0, 0.0, y, 0.0, 0.0, 1.0, z];
        let half_round =
            |x: f64, y: f64, z: f64| [-1.0, 0.0, 0.0, x, 0.0, -1.0, 0.0, y, 0.0, 0.0, 1.0, z];
        let kid = |file: &str, m: [f64; 12]| Placed {
            file: file.to_owned(),
            m,
        };
        let kids = vec![
            kid("data/x/room.socpak", at(1.0, 2.0, 3.0)),
            kid("data/x/lamps.socpak", half_round(1.0, 2.0, 3.0)),
            kid("data/x/lamps.socpak", half_round(1.0, 2.0, 3.0)),
            kid("data/x/other_floor.socpak", at(1.0, 2.0, 35.0)),
            kid("data/x/room.socpak", at(1.0, 2.0, -29.0)),
            kid("data/x/more_lamps.socpak", at(1.0, 2.0, -29.000002)),
        ];
        let found = siblings_of(&kids, "x/room.socpak").unwrap();
        assert_eq!(
            found.iter().map(|(f, _)| f.as_str()).collect::<Vec<_>>(),
            ["data/x/lamps.socpak", "data/x/more_lamps.socpak"]
        );
        // a lamp one metre along the lamps' own x is one metre the other way along the room's x
        let m = found[0].1;
        let p = [m[0] + m[3], m[4] + m[7], m[8] + m[11]];
        assert!(
            (p[0] + 1.0).abs() < 1e-9 && (p[1] - 0.0).abs() < 1e-9 && (p[2] - 0.0).abs() < 1e-9
        );
        assert!(siblings_of(&kids, "x/missing.socpak").is_none());
    }

    #[test]
    fn the_inverse_of_a_placement_undoes_it() {
        let m = [0.0, -1.0, 0.0, 5.0, 1.0, 0.0, 0.0, -2.0, 0.0, 0.0, 1.0, 7.0];
        let id = compose(&rigid_inverse(&m), &m);
        for (a, b) in id.iter().zip(IDENT.iter()) {
            assert!((a - b).abs() < 1e-12);
        }
    }

    #[test]
    fn sub_keys_sort() {
        // the geometry keys sort by the key text of the sub tuple: "('in'..." < "('out'..." < "None"
        assert_eq!(SubSpec::repr(&None), "None");
        assert_eq!(
            SubSpec::repr(&Some(SubSpec {
                inside: true,
                nodes: vec![7],
                part: None
            })),
            "('in', (7,))"
        );
        assert_eq!(
            SubSpec::repr(&Some(SubSpec {
                inside: false,
                nodes: vec![1, 2, 3],
                part: None
            })),
            "('out', (1, 2, 3))"
        );
        assert!(
            SubSpec::repr(&Some(SubSpec {
                inside: true,
                nodes: vec![1],
                part: None
            })) < SubSpec::repr(&None)
        );
    }

    #[test]
    fn material_keys() {
        assert_eq!(mkey("\\Data\\Objects\\A\\B.mtl"), "objects/a/b");
        assert_eq!(mkey("objects/a/b"), "objects/a/b");
        assert_eq!(mkey("/DATA/x.MTL"), "x");
    }

    #[test]
    fn union_of_spheres() {
        let a = Some(([0.0; 3], 1.0));
        let b = Some(([4.0, 0.0, 0.0], 1.0));
        let (c, r) = union_sphere(a, b).unwrap();
        assert!((r - 3.0).abs() < 1e-12 && (c[0] - 2.0).abs() < 1e-12);
        assert_eq!(
            union_sphere(a, Some(([0.1, 0.0, 0.0], 0.2))).unwrap().1,
            1.0
        );
        assert_eq!(union_sphere(None, b), b);
        assert_eq!(union_sphere(a, None), a);
        assert!(union_sphere(None, None).is_none());
    }

    #[test]
    fn frame_packing() {
        assert_eq!(
            pack_frame([1.0, -1.0, 0.0], [0.0, 0.0, 1.0, 1.0]),
            [127, 129, 0, 127, 0, 0, 127, 0]
        );
        assert_eq!(pack_frame([0.0; 3], [0.0, 0.0, 0.0, -1.0])[3], 129); // -127
        assert_eq!(pack_frame([0.5, 0.0, 0.0], [0.0; 4])[0], 64); // round(63.5) = 64 (ties to even)
    }

    #[test]
    fn feed_query() {
        let q = FeedQuery::from_pairs(&[
            ("k".into(), "tex".into()),
            ("id".into(), "7".into()),
            ("accept".into(), "s3tc,xx,bptc".into()),
        ]);
        assert_eq!(
            (q.kind.as_str(), q.id, q.accept.len(), q.size),
            ("tex", Some(7), 2, Some(1024))
        );
        assert!(FeedQuery::from_pairs(&[("id".into(), "x".into())]).bad_id);
        assert_eq!(FeedQuery::from_pairs(&[]).kind, "status");
    }

    #[test]
    fn counts_keep_first_appearance_for_ties() {
        let mut c = Counts::default();
        for k in ["b", "a", "c", "a", "c"] {
            c.add(k);
        }
        assert_eq!(c.sorted_desc(), vec![("a", 2), ("c", 2), ("b", 1)]);
        assert_eq!(counts_text(&c), "{'b': 1, 'a': 2, 'c': 2}");
    }

    #[test]
    fn status_json_separators() {
        let job = ZoneJob {
            state: Mutex::new(("compiling".into(), "bounding spheres".into(), None)),
            zone: OnceLock::new(),
            aux: OnceLock::new(),
        };
        assert_eq!(
            String::from_utf8(job.status_json()).unwrap(),
            r#"{"state": "compiling", "phase": "bounding spheres", "error": null}"#
        );
    }

    /// Parallel blob builds (the server's request threads) give what building the same geometries one after the other gives, in the
    /// order their registry phases ran: same bytes, same registry.  Needs the real archive (`$P4K_PATH`); skips without it.
    #[test]
    fn parallel_builds_equal_a_sequential_replay() {
        let Ok(path) = std::env::var("P4K_PATH") else {
            return;
        };
        let Ok(p4k) = P4k::open(&path) else { return };
        let p4k: &'static P4k = Box::leak(Box::new(p4k));
        let name = "Data/ObjectContainers/PU/Wreckage/Space/spacewreck03.socpak";
        if p4k.get(name).is_none() {
            return;
        }
        let spec = || ZoneSpec {
            entry: Some(name.to_string()),
            ..Default::default()
        };
        let job = ZoneJob::run_blocking(p4k, None, spec());
        let z = job.zone().expect("zone compiled");
        let n = z.geom_count().min(60);
        assert!(n > 5, "a handful of geometries");
        let next = std::sync::atomic::AtomicUsize::new(0);
        // 6 threads, and every geometry asked for by two of them at nearly the same time (the same blob must come out once)
        std::thread::scope(|sc| {
            for _ in 0..6 {
                sc.spawn(|| loop {
                    let k = next.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    if k >= 2 * n {
                        break;
                    }
                    let _ = z.geometry(k / 2);
                });
            }
        });
        let order = z.build_order();
        let mut once = order.clone();
        once.sort();
        once.dedup();
        assert_eq!(order.len(), once.len(), "each geometry is built once");
        let job2 = ZoneJob::run_blocking(p4k, None, spec());
        let z2 = job2.zone().expect("zone compiled");
        for g in &order {
            let (a, b) = (z.geometry(*g), z2.geometry(*g));
            match (a, b) {
                (Ok(a), Ok(b)) => assert!(
                    a.mesh == b.mesh && a.col == b.col,
                    "geometry {} differs from the sequential replay",
                    g
                ),
                (Err(a), Err(b)) => assert_eq!(a, b),
                _ => panic!("geometry {}: one build failed", g),
            }
        }
        assert_eq!(z.registry_state(), z2.registry_state());
        // the registry answers for every texture id the blobs name, and a repeated request returns the cached blob
        let (_, nt) = z.registry_sizes();
        assert!((0..nt).all(|t| z.texture_entry(t).is_some()));
        assert!(Arc::ptr_eq(
            &z.geometry(order[0]).unwrap(),
            &z.geometry(order[0]).unwrap()
        ));
        let kept = z.geometry(order[0]).unwrap();
        z.forget_blobs();
        let again = z.geometry(order[0]).unwrap();
        assert!(
            !Arc::ptr_eq(&kept, &again) && kept.mesh == again.mesh && kept.col == again.col,
            "a blob built again is the same"
        );
    }
}

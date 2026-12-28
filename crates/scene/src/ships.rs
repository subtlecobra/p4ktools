//! Ships as the game assembles them: a hull model plus several object containers, each placed by an offset.
//!
//! A ship's DataCore record (`EntityClassDefinition.<class>`) has a `VehicleComponentParams` component whose `objectContainers` lists
//! `SVehicleObjectContainerParams` {fileName, Offset{Position, Rotation (Ang3)}, boneName}, and an `SGeometryResourceParams` component with
//! the exterior hull (.cga).  EMPIRICAL on the live archive: 1,147 records list containers (4,964 entries, 696 distinct files).  The offsets
//! are used as placements in ship space (INFERRED: the Idris sections come out nose to tail in y order); a container's bone-relative meaning
//! is not evaluated; Ang3 is degrees applied as Rz * Ry * Rx (INFERRED; the only non-zero angles in the archive are about Z: 180, +-45).
//!
//! The default loadout (`loadout_tree`) places each item on the helper node its port definition names (EMPIRICAL, AEGS_Javelin: 145 of the
//! 156 top-level port names are node names of the hull; 452 port definitions have an implementation of type ...Bone with a helper name and
//! an offset, and for 309 of them the helper is NOT the port name; relay hardpoints are ...Entity implementations carrying the same data).
//! `swaps` ({port path: class}) replace the item of a port; `accept` filters the children kept under a swapped item (`swaps`).

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use p4k::P4k;
use p4k_formats::cdf::parse_cdf;
use p4k_formats::dcb::Value as Dv;
use p4k_formats::ivo;
use p4k_formats::skeleton::parse_bones;
use p4k_formats::socpak::{compose, quat_scale_pos_matrix, IDENT};
use serde_json::{json, Value};

use crate::bed::round_n;
use crate::gearmodel::loadout_items_by_port;
use crate::itemmaterials::ItemMaterials;
use crate::paints;
use crate::station;
use crate::weaponmodel::row_major;
use crate::zone::{Extra, Livery, ZoneSpec};

/// Whether a child (port path, class) of a swapped-out item stays.
pub type Accept<'a> = &'a dyn Fn(&str, &str) -> bool;

pub const RECORD: &str = "EntityClassDefinition.";
pub const LOADOUT_DEPTH: usize = 4;
/// The hull node a landing-gear part hangs on is this prefix plus the place (`front`, `left`, `right`).
pub const GEAR_NODE_PREFIX: &str = "hardpoint_landing_gear_";
const GEAR_FILE_WORDS: &str = "_landing_gear_";
const VEHICLE_COMPONENT: &str = "VehicleComponentParams";
const LANDING_SYSTEM_KEY: &str = "landingSystem";
/// A reference decodes as `["ref", struct, guid]`.
const REF_GUID_AT: usize = 2;
const GEAR_REF_DEPTH: usize = 2;
const GEAR_RECORD_DEPTH: usize = 6;
/// The model files of a gear: a skinned `.cdf` or a node-animated `.cga`.
/// The attachment type of a `.cdf` that is a skinned mesh.
const SKIN_ATTACHMENT: &str = "CA_SKIN";
const GEAR_MODEL_EXTS: [&str; 2] = [".cdf", ".cga"];

/// The gears of a decoded `VehicleLandingGearSystem` record (those without a model are left out).
pub fn parse_gear_defs(record: &Value) -> Vec<GearDef> {
    let text = |g: &Value, k: &str| g.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    record
        .get("gears")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|g| GearDef {
            bone: text(g, "bone"),
            geometry: g
                .get("geometry")
                .map(|x| text(x, "path"))
                .unwrap_or_default(),
        })
        .filter(|g| !g.geometry.is_empty())
        .collect()
}

/// One landing gear of a ship's landing-system record: the hull bone it hangs on and its model file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GearDef {
    pub bone: String,
    pub geometry: String,
}

/// The `.cdf` (lower-case path of `paths`) of the landing gear at `place` for the ship class `cls` (`MAKER_Ship_Variant`): the file name is
/// `<class prefix>_landing_gear_<place>`, the longest prefix of the class that matches winning (`drak_cutlass_red` before `drak_cutlass`).
pub fn gear_cdf(paths: &[Arc<str>], cls: &str, place: &str) -> Option<String> {
    let tokens: Vec<String> = cls.to_lowercase().split('_').map(str::to_string).collect();
    let tail = format!("{}{}.cdf", GEAR_FILE_WORDS, place);
    for n in (2..=tokens.len()).rev() {
        let want = format!("{}{}", tokens[..n].join("_"), tail);
        if let Some(p) = paths
            .iter()
            .find(|p| p.rsplit('/').next() == Some(want.as_str()))
        {
            return Some(p.to_string());
        }
    }
    None
}
pub type Mat = [f64; 12];

fn quat_mul(a: [f64; 4], b: [f64; 4]) -> [f64; 4] {
    let (aw, ax, ay, az) = (a[0], a[1], a[2], a[3]);
    let (bw, bx, by, bz) = (b[0], b[1], b[2], b[3]);
    [
        aw * bw - ax * bx - ay * by - az * bz,
        aw * bx + ax * bw + ay * bz - az * by,
        aw * by - ax * bz + ay * bw + az * bx,
        aw * bz + ax * by - ay * bx + az * bw,
    ]
}

/// 3x4 row-major matrix of an Offset: position and Ang3 rotation in degrees (Rz * Ry * Rx).
pub fn offset_matrix(pos: [f64; 3], rot_deg: [f64; 3]) -> Mat {
    let h: Vec<f64> = rot_deg.iter().map(|a| a.to_radians() / 2.0).collect();
    let qx = [h[0].cos(), h[0].sin(), 0.0, 0.0];
    let qy = [h[1].cos(), 0.0, h[1].sin(), 0.0];
    let qz = [h[2].cos(), 0.0, 0.0, h[2].sin()];
    quat_scale_pos_matrix(quat_mul(qz, quat_mul(qy, qx)), [1.0; 3], pos)
}

fn vec3(v: Option<&Dv>) -> [f64; 3] {
    let g = |k: &str| v.and_then(|x| x.get(k)).and_then(Dv::as_f64).unwrap_or(0.0);
    [g("x"), g("y"), g("z")]
}

/// One `objectContainers` entry of a ship record.
#[derive(Debug, Clone)]
pub struct ContainerRef {
    pub file: String,
    pub bone: Option<String>,
    pub pos: [f64; 3],
    pub rot: [f64; 3],
}

#[derive(Debug, Clone)]
pub struct ShipRecord {
    pub geometry: Option<String>,
    pub containers: Vec<ContainerRef>,
}

/// A node of the loadout tree.
#[derive(Debug, Clone)]
pub struct TreeNode {
    pub port: String,
    pub cls: String,
    pub children: Vec<TreeNode>,
    pub geo: Option<String>,
    /// 12 floats rounded to 4 decimals, only when the node has a model placed on its parent
    pub m: Option<Mat>,
    pub helper: Option<String>,
    pub sel: &'static str,
}

/// A placed loadout item (an entry of `Ships::loadout_items`).
#[derive(Debug, Clone)]
pub struct PlacedItem {
    pub geo: String,
    pub matrix: Mat,
    pub cls: String,
    pub port: String,
    pub uid: usize,
    pub parent: Option<usize>,
    pub helper: Option<String>,
}

type PortHelpers = HashMap<String, (String, Option<Mat>)>;

/// Where a port holds its item on a model with these nodes: the helper node the port's definition names (with its offset), else the node
/// of the port's own name. Gives the node's name as written and the matrix; `None` when the model has neither.
fn mount_of(
    nodes: &HashMap<String, Mat>,
    helpers: &PortHelpers,
    port: &str,
) -> Option<(String, Mat)> {
    let (helper, offset) = helpers
        .get(port)
        .cloned()
        .unwrap_or_else(|| (port.to_string(), None));
    if let Some(node) = nodes.get(&helper.to_lowercase()) {
        return Some((helper, offset.map_or(*node, |o| compose(node, &o))));
    }
    if helper.to_lowercase() == port {
        return None;
    }
    nodes.get(port).map(|node| (helper, *node))
}

/// Ship records and loadouts over one `ItemMaterials` (with their caches).
pub struct Ships<'a> {
    pub items: &'a ItemMaterials,
    pub p4k: &'a P4k,
    helpers: Mutex<HashMap<String, Arc<PortHelpers>>>,
    nodes: Mutex<HashMap<String, Arc<HashMap<String, Mat>>>>,
    own: Mutex<HashMap<String, Arc<Vec<Dv>>>>,
    oc: Mutex<HashMap<String, Vec<String>>>,
}

fn field<'v>(v: &'v Dv, k: &str) -> Option<&'v Dv> {
    v.get(k)
}

fn list(v: Option<&Dv>) -> &[Dv] {
    match v {
        Some(Dv::List(l)) => l.as_slice(),
        _ => &[],
    }
}

fn opt_str(v: Option<&Dv>) -> Option<String> {
    v.and_then(Dv::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

/// The skin of a character's attachments `(type, file)` when it is all of them that have a file.
fn only_skin<'a>(attachments: impl Iterator<Item = (&'a str, &'a str)>) -> Option<String> {
    let mut with_file = attachments.filter(|(_, file)| !file.is_empty());
    let (kind, file) = with_file.next()?;
    (kind == SKIN_ATTACHMENT && with_file.next().is_none()).then(|| file.replace('\\', "/"))
}

/// Archive lookup key of a path written in a record ('objectcontainers\\ships\\...' or 'ObjectContainers/...').
pub fn data_key(path: &str) -> String {
    let p = path.replace('\\', "/").to_lowercase();
    let p = p.trim_start_matches('/');
    if p.starts_with("data/") {
        p.to_string()
    } else {
        format!("data/{}", p)
    }
}

impl<'a> Ships<'a> {
    pub fn new(items: &'a ItemMaterials, p4k: &'a P4k) -> Ships<'a> {
        Ships {
            items,
            p4k,
            helpers: Mutex::new(HashMap::new()),
            nodes: Mutex::new(HashMap::new()),
            own: Mutex::new(HashMap::new()),
            oc: Mutex::new(HashMap::new()),
        }
    }

    pub(crate) fn data(&self, cls: &str, depth: usize) -> Option<Dv> {
        let d = self.items.datacore()?;
        let ids = d.record_index().get(&format!("{}{}", RECORD, cls))?;
        d.record_data(&d.record(*ids.first()?).ok()?, depth).ok()
    }

    /// The components named `name` of a class record, decoded as `data(cls, depth)` decodes them (`Dcb::record_components`: the
    /// other components of the record are not decoded).  None when the class is unknown.
    /// The item type of a class (`SItemDefinition.Type`).
    pub(crate) fn item_type(&self, cls: &str) -> Option<String> {
        let comps = self.components(cls, "SAttachableComponentParams", 4)?;
        opt_str(comps.first()?.get("AttachDef")?.get("Type"))
    }

    /// The first component of struct `name` of a class, as JSON.
    pub(crate) fn component(&self, cls: &str, name: &str, depth: usize) -> Option<serde_json::Value> {
        Some(self.components(cls, name, depth)?.first()?.to_json())
    }

    fn components(&self, cls: &str, name: &str, depth: usize) -> Option<Vec<Dv>> {
        let d = self.items.datacore()?;
        let ids = d.record_index().get(&format!("{}{}", RECORD, cls))?;
        d.record_components(&d.record(*ids.first()?).ok()?, &[name], depth)
            .ok()
    }

    /// {geometry, containers} of a ship class, or None when the class has no vehicle component.
    pub fn ship_record(&self, cls: &str) -> Option<ShipRecord> {
        let comps = self.components(cls, "VehicleComponentParams", 8)?;
        let comp = comps.first()?; // the first vehicle component decides
        let mut containers = vec![];
        for o in list(comp.get("objectContainers")) {
            let off = o.get("Offset");
            containers.push(ContainerRef {
                file: o
                    .get("fileName")
                    .and_then(Dv::as_str)
                    .unwrap_or("")
                    .to_string(),
                bone: opt_str(o.get("boneName")),
                pos: vec3(off.and_then(|x| x.get("Position"))),
                rot: vec3(off.and_then(|x| x.get("Rotation"))),
            });
        }
        Some(ShipRecord {
            geometry: self.items.class_geometry(cls),
            containers,
        })
    }

    /// The `ZoneSpec` of `/zonedata/ship:<cls>`: the containers placed by their record offsets, the hull model,
    /// the default loadout items with their riders and palettes, the livery of `paint` ('' = the default) and the vehicle commands.
    pub fn ship_zone_spec(&self, cls: &str, paint: Option<&str>) -> Result<ZoneSpec, String> {
        self.ship_zone_spec_swapped(cls, paint, &HashMap::new())
    }

    /// The object container an ITEM brings along (`SObjectContainerComponentParams.objectContainer`), e.g. the Galaxy modules' interiors
    /// (`RSI_Galaxy_Module_OC_*`).  EMPIRICAL (4.10.3 archive): the module item itself has none; it lists the `..._OC_<kind>` item in its own default
    /// loadout (`hardpoint_module_oc`), so the item's own loadout entries are read too.
    pub fn item_containers(&self, cls: &str) -> Vec<String> {
        fn one(s: &Ships, cls: &str) -> Option<String> {
            s.components(cls, "SObjectContainerComponentParams", 4)?
                .iter()
                .find_map(|c| opt_str(c.get("objectContainer")))
        }
        if let Some(v) = self.oc.lock().unwrap().get(cls) {
            return v.clone();
        }
        let mut out: Vec<String> = one(self, cls).into_iter().collect();
        for e in self.own_loadout(cls).iter() {
            if let Dv::Obj(eo) = e {
                let c = self.items.entry_class(eo);
                if !c.is_empty() {
                    out.extend(one(self, &c));
                }
            }
        }
        out.dedup();
        self.oc.lock().unwrap().insert(cls.to_string(), out.clone());
        out
    }

    /// `ship_zone_spec` with loadout swaps ({port path: class}, already cleaned): the object containers of the swapped-in items (the Galaxy
    /// modules) replace those of the default ones.  The default loadout's own items with a container are added too (the stock module).
    pub fn ship_zone_spec_swapped(
        &self,
        cls: &str,
        paint: Option<&str>,
        swaps: &HashMap<String, String>,
    ) -> Result<ZoneSpec, String> {
        let mut st = p4k::timing::Stages::new("ship spec");
        let rec = self
            .ship_record(cls)
            .ok_or_else(|| format!("no vehicle component: {}", cls))?;
        st.mark("ship record");
        let cidx = self.p4k.lower_index(".socpak");
        st.mark("container index");
        let (mut parts, mut missing) = (vec![], vec![]);
        for c in &rec.containers {
            match cidx.map.get(data_key(&c.file).as_str()) {
                Some(&i) => parts.push((
                    self.p4k.entries[i].name.to_string(),
                    offset_matrix(c.pos, c.rot),
                )),
                None => missing.push(
                    c.file
                        .replace('\\', "/")
                        .rsplit('/')
                        .next()
                        .unwrap()
                        .to_string(),
                ),
            }
        }
        let mut unplaced = 0usize;
        // one tree for both uses below (it was built twice: the second build was a third of the spec's time on the Polaris)
        let tree = self.loadout_tree(cls, &mut unplaced, Some(swaps), None);
        {
            // containers carried by loadout items; INFERRED: placed in ship space like the record's own containers (identity offset)
            let mut files: Vec<String> = vec![];
            fn walk(s: &Ships, nodes: &[TreeNode], files: &mut Vec<String>) {
                for n in nodes {
                    if n.geo.is_none() && !n.cls.is_empty() {
                        files.extend(s.item_containers(&n.cls));
                    }
                    walk(s, &n.children, files);
                }
            }
            walk(self, &tree, &mut files);
            files.dedup();
            for f in files {
                match cidx.map.get(data_key(&f).as_str()) {
                    Some(&i) => parts.push((self.p4k.entries[i].name.to_string(), IDENT)),
                    None => {
                        missing.push(f.replace('\\', "/").rsplit('/').next().unwrap().to_string())
                    }
                }
            }
        }
        st.mark("loadout tree (item containers)");
        let entries = self.loadout_entries(cls);
        let livery = paints::resolve(self.items, cls, paint, entries.as_deref());
        st.mark("livery");
        // the ship hands its paint's model tags to its parts, and a part with a trim paint of its own hands that one on too
        let host_tags = livery.as_ref().map(|l| l.model_tags.clone()).unwrap_or_default();
        let extras: Vec<Extra> = self
            .painted(&tree, &host_tags)
            .into_iter()
            .map(|(it, tags)| {
                let (mtl, pal) = paints::class_look(self.items, &it.cls, &tags);
                Extra {
                pal,
                path: it.geo,
                matrix: it.matrix,
                cls: Some(it.cls),
                port: Some(it.port),
                uid: Some(it.uid as i64),
                parent: it.parent.map(|p| p as i64),
                helper: it.helper,
                mtl,
                }
            })
            .collect();
        st.mark("loadout items (palettes)");
        let livery = livery.map(|l| Livery {
            id: Some(l.id),
            palette: l.palette,
            material: l.material,
        });
        let hull_name = rec
            .geometry
            .as_deref()
            .map(|g| g.replace('\\', "/"))
            .map(|g| g.rsplit('/').next().unwrap().to_string())
            .unwrap_or_else(|| "none".into());
        let mut notes = vec![
            format!("default loadout: {} items placed at the hull's helper nodes, {} ports without a node", extras.len(), unplaced),
            format!("ship {}: {} containers placed by their record offsets (INFERRED as ship-space placements), hull {}", cls, parts.len(), hull_name),
        ];
        if !missing.is_empty() {
            let mut u: Vec<String> = missing.clone();
            u.sort();
            u.dedup();
            notes.push(format!(
                "{} containers of the record are not in the archive: {}",
                missing.len(),
                u.iter().take(6).cloned().collect::<Vec<_>>().join(", ")
            ));
        }
        let ship_cmds = self.ship_commands(cls);
        st.mark("ship commands");
        st.finish();
        Ok(ZoneSpec {
            parts: Some(parts),
            title: Some(format!("Ship {}", cls)),
            hull: rec.geometry.clone(),
            extras,
            livery,
            extra_notes: notes,
            ship_cmds,
            ..Default::default()
        })
    }

    /// The default-loadout entries of a ship record (`None` when the class is unknown).
    pub fn loadout_entries(&self, cls: &str) -> Option<Vec<Dv>> {
        let mut entries = vec![];
        for comp in &self.components(cls, "SEntityComponentDefaultLoadoutParams", 12)? {
            entries = list(comp.get("loadout").and_then(|l| l.get("entries"))).to_vec();
            // the last one wins
        }
        Some(entries)
    }

    /// The items a class's default loadout names in an XML file of its own that `wanted` picks, each on the node of its port; those
    /// whose port has no node are left out.  Airlocks give their terminal and status screens so.
    pub fn xml_loadout_items(&self, cls: &str, wanted: impl Fn(&str) -> bool) -> Vec<PlacedItem> {
        let Some(path) = self
            .components(cls, "SEntityComponentDefaultLoadoutParams", 12)
            .and_then(|c| {
                c.iter().find_map(|c| {
                    c.get("loadout")?
                        .get("loadoutPath")?
                        .as_str()
                        .map(|p| p.replace('\\', "/"))
                })
            })
        else {
            return vec![];
        };
        let Some(bytes) = self
            .p4k
            .find_path(&path, ".xml")
            .and_then(|e| self.p4k.read(e).ok())
        else {
            return vec![];
        };
        let Some(hull) = self.items.class_geometry(cls) else {
            return vec![];
        };
        let (nodes, helpers) = (self.nodes_of(&hull), self.port_helpers(cls));
        let mut out = vec![];
        for (port, item) in loadout_items_by_port(&bytes)
            .into_iter()
            .filter(|(_, item)| wanted(item))
        {
            let Some(geo) = self.items.class_geometry(&item) else {
                continue;
            };
            let Some((helper, at)) = mount_of(&nodes, &helpers, &port.to_lowercase()) else {
                continue;
            };
            out.push(PlacedItem {
                geo,
                matrix: at.map(|v| round_n(v, 4)),
                cls: item,
                port,
                uid: out.len(),
                parent: None,
                helper: Some(helper),
            });
        }
        out
    }

    /// {item port name (lower case): (helper node name, 3x4 offset or None)} from the port definitions of an entity class
    /// (`SItemPortContainerComponentParams.Ports[].AttachmentImplementation`; EMPIRICAL, see the module docs).
    pub fn port_helpers(&self, cls: &str) -> Arc<PortHelpers> {
        if let Some(v) = self.helpers.lock().unwrap().get(cls) {
            return v.clone();
        }
        let mut out: PortHelpers = HashMap::new();
        if !cls.is_empty() {
            if let Some(comps) = self.components(cls, "SItemPortContainerComponentParams", 12) {
                for comp in &comps {
                    for pt in list(comp.get("Ports")) {
                        let Some(ai) = field(pt, "AttachmentImplementation") else {
                            continue;
                        };
                        let sname = match ai {
                            Dv::Obj(o) => o.struct_name.as_str(),
                            _ => continue,
                        };
                        if sname != "SItemPortDefAttachmentImplementationBone"
                            && sname != "SItemPortDefAttachmentImplementationEntity"
                        {
                            continue;
                        }
                        let Some(h) = ai.get("Helper").and_then(|x| x.get("Helper")) else {
                            continue;
                        };
                        let Some(name) = opt_str(h.get("Name")) else {
                            continue;
                        };
                        let off = h.get("Offset");
                        let (pos, rot) = (
                            vec3(off.and_then(|o| o.get("Position"))),
                            vec3(off.and_then(|o| o.get("Rotation"))),
                        );
                        let nz = pos.iter().any(|v| v.abs() > 1e-6)
                            || rot.iter().any(|v| v.abs() > 1e-6);
                        out.insert(
                            pt.get("Name")
                                .and_then(Dv::as_str)
                                .unwrap_or("")
                                .to_lowercase(),
                            (
                                name,
                                if nz {
                                    Some(offset_matrix(pos, rot))
                                } else {
                                    None
                                },
                            ),
                        );
                    }
                }
            }
        }
        let a = Arc::new(out);
        self.helpers
            .lock()
            .unwrap()
            .insert(cls.to_string(), a.clone());
        a
    }

    /// {lower-case node name: world matrix} of a model path as written in a record (cached; unreadable = empty). The nodes of a
    /// `.cdf` are the bones of its skeleton in the bind pose.
    pub(crate) fn nodes_of(&self, path: &str) -> Arc<HashMap<String, Mat>> {
        if let Some(v) = self.nodes.lock().unwrap().get(path) {
            return v.clone();
        }
        let key = data_key(path);
        let mut table = HashMap::new();
        for ext in [".cgf", ".cga"] {
            if key.ends_with(ext) {
                let idx = self.p4k.lower_index(ext);
                if let Some(&i) = idx.map.get(key.as_str()) {
                    let e = &self.p4k.entries[i];
                    if let Some(cg) = self
                        .p4k
                        .read(e)
                        .ok()
                        .and_then(|b| ivo::parse_cgf(&b, false).ok())
                    {
                        for n in &cg.nodes {
                            table.insert(n.name.to_lowercase(), n.world);
                        }
                    }
                }
            }
        }
        if key.ends_with(".cdf") {
            table = self.bind_bones(&key).unwrap_or_default();
        }
        let a = Arc::new(table);
        self.nodes
            .lock()
            .unwrap()
            .insert(path.to_string(), a.clone());
        a
    }

    /// `(skin, cdf)` of a class whose model is a character made of one skinned mesh and nothing else, which the bind pose draws whole.
    fn skinned_model(&self, cls: &str) -> Option<(String, String)> {
        let cdf = self.items.class_skeleton(cls)?;
        let data = self
            .p4k
            .find_path(&cdf, ".cdf")
            .and_then(|e| self.p4k.read(e).ok())?;
        let attachments = parse_cdf(&data).ok()?.attachments;
        only_skin(
            attachments
                .iter()
                .map(|a| (a.atype.as_str(), a.binding.as_str())),
        )
        .map(|skin| (skin, cdf))
    }

    /// {lower-case bone name: bind matrix} of the skeleton a `.cdf` names.
    fn bind_bones(&self, cdf: &str) -> Option<HashMap<String, Mat>> {
        let read = |path: &str, ext: &str| {
            self.p4k
                .find_path(path, ext)
                .and_then(|e| self.p4k.read(e).ok())
        };
        let model = parse_cdf(&read(cdf, ".cdf")?).ok()?.model;
        let bones = parse_bones(&read(&model, ".chr")?).ok()?;
        Some(
            bones
                .iter()
                .map(|b| (b.name.to_lowercase(), row_major(b.aq, b.ap)))
                .collect(),
        )
    }

    /// Where each port of a class holds what is mounted on it, in the class's own frame: {port name (lower case): 3x4 matrix}, for the
    /// ports its model has a node for, whether or not what the default loadout puts there has a model (a cargo grid has none).
    pub fn port_mounts(&self, cls: &str) -> HashMap<String, Mat> {
        let Some(geo) = self
            .items
            .class_geometry(cls)
            .or_else(|| self.items.class_skeleton(cls))
        else {
            return HashMap::new();
        };
        let nodes = self.nodes_of(&geo);
        let helpers = self.port_helpers(cls);
        let entries = self.own_loadout(cls);
        let named = entries.iter().filter_map(|e| match e {
            Dv::Obj(eo) => eo
                .get("itemPortName")
                .and_then(Dv::as_str)
                .map(str::to_lowercase),
            _ => None,
        });
        // a vehicle's definition names ports of its own (a nose gun the default loadout leaves empty)
        let vehicle = crate::swaps::vehicle_ports(self.p4k, self.items, cls)
            .into_keys()
            .map(|port| port.to_lowercase());
        named
            .chain(vehicle)
            .chain(helpers.keys().cloned())
            .filter_map(|port| mount_of(&nodes, &helpers, &port).map(|(_, at)| (port, at)))
            .collect()
    }

    fn own_loadout(&self, cls: &str) -> Arc<Vec<Dv>> {
        if let Some(v) = self.own.lock().unwrap().get(cls) {
            return v.clone();
        }
        let a = Arc::new(self.loadout_entries(cls).unwrap_or_default());
        self.own.lock().unwrap().insert(cls.to_string(), a.clone());
        a
    }

    /// The landing gear a ship's vehicle component names: its `landingSystem` record (a `VehicleLandingGearSystem`) lists each gear with the
    /// hull `bone` it hangs on and the `.cdf` model.  CONFIRMED on the archive (Cutlass, Hornet, Perseus): the vehicle XML names none of it.
    /// Empty when the class has no such record.
    pub fn gear_defs(&self, cls: &str) -> Vec<GearDef> {
        let Some(comps) = self.components(cls, VEHICLE_COMPONENT, GEAR_REF_DEPTH) else {
            return vec![];
        };
        let Some(guid) = comps
            .first()
            .and_then(|c| c.get(LANDING_SYSTEM_KEY))
            .map(Dv::to_json)
            .and_then(|r| {
                r.get(REF_GUID_AT)
                    .and_then(Value::as_str)
                    .map(str::to_string)
            })
        else {
            return vec![];
        };
        let Some(d) = self.items.datacore() else {
            return vec![];
        };
        let Some(rec) = self.items.guid_record(&guid).and_then(|i| d.record(i).ok()) else {
            return vec![];
        };
        let Ok(data) = d.record_data(&rec, GEAR_RECORD_DEPTH) else {
            return vec![];
        };
        parse_gear_defs(&data.to_json())
    }

    /// The hull's helper nodes of landing gear (`hardpoint_landing_gear_<place>`): `(place, matrix on the hull)`, by place.
    pub fn gear_nodes(&self, cls: &str) -> Vec<(String, Mat)> {
        let Some(hull) = self.items.class_geometry(cls) else {
            return vec![];
        };
        let mut out: Vec<(String, Mat)> = self
            .nodes_of(&hull)
            .iter()
            .filter_map(|(n, m)| {
                n.strip_prefix(GEAR_NODE_PREFIX)
                    .map(|p| (p.to_string(), *m))
            })
            .collect();
        out.sort_by(|a, b| a.0.cmp(&b.0));
        out
    }

    /// The landing-gear models of a ship (`.cdf` skinned, `.cga` node-animated) and where they hang: `(model path, matrix on the hull)`.  The ship's landing-system record says which
    /// gear and on which hull bone (`gear_defs`); a gear whose bone is not a node of the hull is left out (it would hang at the origin).  A
    /// ship with no such record falls back on the file naming: each `hardpoint_landing_gear_<place>` node of the hull with a
    /// `<maker>_<ship>_landing_gear_<place>.cdf` (the most specific variant name first).
    pub fn gear_pieces(&self, cls: &str) -> Vec<(String, Mat)> {
        let Some(hull) = self.items.class_geometry(cls) else {
            return vec![];
        };
        let nodes = self.nodes_of(&hull);
        let defs = self.gear_defs(cls);
        let mut out: Vec<(String, Mat)> = vec![];
        if defs.is_empty() {
            let index = self.p4k.lower_index(".cdf");
            for (name, m) in nodes.iter() {
                let Some(place) = name.strip_prefix(GEAR_NODE_PREFIX) else {
                    continue;
                };
                if let Some(path) = gear_cdf(&index.order, cls, place) {
                    out.push((path, *m));
                }
            }
        } else {
            for g in defs.iter().filter(|g| {
                GEAR_MODEL_EXTS
                    .iter()
                    .any(|e| g.geometry.to_lowercase().ends_with(e))
            }) {
                if let Some(m) = nodes.get(&g.bone.to_lowercase()) {
                    out.push((g.geometry.clone(), *m));
                }
            }
        }
        out.sort_by(|a, b| a.0.cmp(&b.0));
        out
    }

    /// The ship's default loadout as a tree in record order (empty ports kept out), with the placement of each item; `unplaced` counts the
    /// ports without a node.  `swaps` = {port path: class}; `accept(child path, child class)` decides which of the old item's children stay.
    pub fn loadout_tree(
        &self,
        cls: &str,
        unplaced: &mut usize,
        swaps: Option<&HashMap<String, String>>,
        accept: Option<Accept>,
    ) -> Vec<TreeNode> {
        let Some(entries) = self.loadout_entries(cls) else {
            return vec![];
        };
        let hull = self.items.class_geometry(cls);
        let hull_nodes = hull.as_deref().map(|h| self.nodes_of(h));
        let mut tree = self.build(
            &entries, hull_nodes, IDENT, 0, cls, false, "", unplaced, swaps, accept,
        );
        mark_selectable(&mut tree, false);
        tree
    }

    #[allow(clippy::too_many_arguments)]
    fn build(
        &self,
        entries: &[Dv],
        parent_nodes: Option<Arc<HashMap<String, Mat>>>,
        parent_matrix: Mat,
        depth: usize,
        parent_cls: &str,
        inherited: bool,
        path: &str,
        unplaced: &mut usize,
        swaps: Option<&HashMap<String, String>>,
        accept: Option<Accept>,
    ) -> Vec<TreeNode> {
        let mut out = vec![];
        let helpers = self.port_helpers(parent_cls);
        let listed: Vec<(Option<&p4k_formats::dcb::Obj>, String)> = entries
            .iter()
            .filter_map(|e| match e {
                Dv::Obj(eo) => Some((
                    Some(eo),
                    eo.get("itemPortName")
                        .and_then(Dv::as_str)
                        .unwrap_or("")
                        .to_string(),
                )),
                _ => None,
            })
            .collect();
        // Swaps may fill ports the loadout leaves unlisted (a port empty by default, or one only a swapped-in item has).
        let unlisted = swaps.map_or_else(Vec::new, |s| {
            unlisted_ports(s, path, listed.iter().map(|(_, port)| port.as_str()))
        });
        for (eo, name) in listed
            .into_iter()
            .chain(unlisted.into_iter().map(|port| (None, port)))
        {
            let mut ecls = eo.map_or_else(String::new, |eo| self.items.entry_class(eo));
            let port = name.to_lowercase();
            let here = if path.is_empty() {
                port.clone()
            } else {
                format!("{}/{}", path, port)
            };
            let swapped = swaps.is_some_and(|s| s.get(&here).is_some_and(|c| *c != ecls));
            if swapped {
                ecls = swaps.unwrap()[&here].clone();
            }
            // an item whose model is a skinned character (a mining arm) has its skin as its geometry and the skeleton's bones as nodes
            let rigid = if !ecls.is_empty() {
                self.items.class_geometry(&ecls)
            } else {
                None
            };
            let skinned = if rigid.is_none() && !ecls.is_empty() {
                self.skinned_model(&ecls)
            } else {
                None
            };
            let geo = rigid
                .clone()
                .or_else(|| skinned.as_ref().map(|(skin, _)| skin.clone()));
            let nodes_from = rigid.or_else(|| skinned.map(|(_, cdf)| cdf));
            let (hn, at) = match parent_nodes
                .as_ref()
                .and_then(|n| mount_of(n, &helpers, &port))
            {
                Some((hn, at)) => (Some(hn), Some(at)),
                None => (None, None),
            };
            if at.is_none() {
                if inherited || eo.is_none() {
                    continue; // an item's own default loadout is only shown where its model has the port node
                }
                *unplaced += 1;
            }
            let m = at.map(|at| compose(&parent_matrix, &at));
            let mut sub: Option<Vec<Dv>> = match eo.and_then(|eo| eo.get("loadout")) {
                Some(l @ Dv::Obj(_)) => {
                    let ent = list(l.get("entries"));
                    Some(ent.to_vec())
                }
                _ => None,
            };
            let mut inh = false;
            if swapped && sub.as_ref().is_some_and(|s| !s.is_empty()) {
                let kept: Vec<Dv> = sub
                    .take()
                    .unwrap()
                    .into_iter()
                    .filter(|x| match x {
                        Dv::Obj(xo) => accept.is_none_or(|f| {
                            f(
                                &format!(
                                    "{}/{}",
                                    here,
                                    xo.get("itemPortName")
                                        .and_then(Dv::as_str)
                                        .unwrap_or("")
                                        .to_lowercase()
                                ),
                                &self.items.entry_class(xo),
                            )
                        }),
                        _ => false,
                    })
                    .collect();
                sub = Some(kept);
                inh = true;
            }
            if sub.as_ref().is_none_or(Vec::is_empty)
                && !ecls.is_empty()
                && m.is_some()
                && geo.is_some()
                && depth < LOADOUT_DEPTH
            {
                // the item's own record carries a default loadout (EMPIRICAL: RELAY_1slot / RELAY_3slot list their fuses); the game fills the ports with it
                sub = Some(self.own_loadout(&ecls).as_ref().clone());
                inh = true;
            }
            let child_nodes = if m.is_some() && geo.is_some() && depth < LOADOUT_DEPTH {
                Some(self.nodes_of(nodes_from.as_deref().unwrap()))
            } else {
                None
            };
            let kids = self.build(
                sub.as_deref().unwrap_or(&[]),
                child_nodes,
                m.unwrap_or(IDENT),
                depth + 1,
                &ecls,
                inh,
                &here,
                unplaced,
                swaps,
                accept,
            );
            if !ecls.is_empty() || !kids.is_empty() {
                out.push(TreeNode {
                    port: name,
                    cls: ecls,
                    children: kids,
                    geo: geo.clone(),
                    m: match (&m, &geo) {
                        (Some(m), Some(_)) => Some(m.map(|v| round_n(v, 4))),
                        _ => None,
                    },
                    helper: hn,
                    sel: "",
                });
            }
        }
        out
    }

    /// Every placed item of the default loadout (see `loadout_tree`), flattened in record order with uid / parent / helper.
    pub fn loadout_items(
        &self,
        cls: &str,
        unplaced: &mut usize,
        swaps: Option<&HashMap<String, String>>,
        accept: Option<Accept>,
    ) -> Vec<PlacedItem> {
        Self::flatten(&self.loadout_tree(cls, unplaced, swaps, accept))
    }

    /// Every placed node of `tree` with the model tags it is under: `host`, and those of the paint items (`Paint_*`, a seat or
    /// dashboard trim) that it or a node above it carries.  In `flatten`'s order.
    fn painted(&self, tree: &[TreeNode], host: &[String]) -> Vec<(PlacedItem, Vec<String>)> {
        fn walk(s: &Ships, nodes: &[TreeNode], tags: &[String], table: &mut Option<paints::PaintItems>, out: &mut Vec<Vec<String>>) {
            for n in nodes {
                let mut tags = tags.to_vec();
                for c in n.children.iter().filter(|c| c.cls.starts_with("Paint_")) {
                    let table = table.get_or_insert_with(|| paints::paint_items(s.items));
                    // nearest first: a trim says more than the ship's paint
                    tags.splice(0..0, table.tags.get(&c.cls).into_iter().flatten().cloned());
                }
                if n.m.is_some() {
                    out.push(tags.clone());
                }
                walk(s, &n.children, &tags, table, out);
            }
        }
        let mut tags = vec![];
        walk(self, tree, host, &mut None, &mut tags);
        Self::flatten(tree).into_iter().zip(tags).collect()
    }

    /// The placed nodes of a loadout tree in record order (depth first); `uid` is the position in the list, `parent` the nearest placed
    /// ancestor.
    fn flatten(tree: &[TreeNode]) -> Vec<PlacedItem> {
        let mut out = vec![];
        fn flat(nodes: &[TreeNode], parent: Option<usize>, out: &mut Vec<PlacedItem>) {
            for n in nodes {
                let mut uid = None;
                if let Some(m) = n.m {
                    let u = out.len();
                    uid = Some(u);
                    out.push(PlacedItem {
                        geo: n.geo.clone().unwrap_or_default(),
                        matrix: m,
                        cls: n.cls.clone(),
                        port: n.port.clone(),
                        uid: u,
                        parent,
                        helper: n.helper.clone(),
                    });
                }
                flat(&n.children, uid.or(parent), out);
            }
        }
        flat(tree, None, &mut out);
        out
    }

    fn shared_names(&self, cls: &str) -> Vec<Value> {
        let Some(d) = self.items.datacore() else {
            return vec![];
        };
        let Some(ids) = d.record_index().get(&format!("{}{}", RECORD, cls)) else {
            return vec![];
        };
        let r: Option<Vec<Value>> = (|| {
            let top = d.record_data(&d.record(ids[0]).ok()?, 0).ok()?;
            for c in list(top.get("Components")) {
                if let Dv::Strong(s, _) = c {
                    if *s != p4k_formats::dcb::NULL_PTR
                        && d.struct_name(*s as usize).ok()? == "SEntityInteractableParams"
                    {
                        let j = d.deref(c.clone(), 0, 7).ok()?.to_json();
                        let inter = j.get("Interactable").cloned().unwrap_or(json!({}));
                        return Some(
                            inter
                                .get("SharedInteractions")
                                .and_then(Value::as_array)
                                .map(Vec::as_slice)
                                .unwrap_or(&[])
                                .iter()
                                .filter(|x| x.is_object() && station::truthy(x.get("Name")))
                                .map(|x| x["Name"].clone())
                                .collect(),
                        );
                    }
                }
            }
            Some(vec![])
        })();
        r.unwrap_or_default()
    }

    /// Vehicle commands of a ship (station::vehicle_commands) from its own SharedInteractions and those of the Controller_* entities of
    /// its default loadout.  EMPIRICAL (Idris, Javelin, Redeemer): the seats list no commands; the ship's controllers do.
    pub fn ship_commands(&self, cls: &str) -> Vec<Value> {
        if self.items.datacore().is_none() {
            return vec![];
        }
        let mut names = self.shared_names(cls);
        for e in self.loadout_entries(cls).unwrap_or_default() {
            if let Dv::Obj(eo) = &e {
                let c = self.items.entry_class(eo);
                if c.starts_with("Controller_") {
                    names.extend(self.shared_names(&c));
                }
            }
        }
        station::vehicle_commands(&names)
    }
}

/// The ports directly below `path` that `swaps` fills and `listed` does not name, in order.
fn unlisted_ports<'a>(
    swaps: &HashMap<String, String>,
    path: &str,
    listed: impl Iterator<Item = &'a str>,
) -> Vec<String> {
    let listed: std::collections::HashSet<String> = listed.map(str::to_lowercase).collect();
    let mut out: Vec<String> = swaps
        .iter()
        .filter(|(_, cls)| !cls.is_empty())
        .filter_map(|(key, _)| {
            if path.is_empty() {
                Some(key.as_str())
            } else {
                key.strip_prefix(path)?.strip_prefix('/')
            }
        })
        .filter(|port| !port.contains('/') && !listed.contains(*port))
        .map(str::to_string)
        .collect();
    out.sort();
    out
}

/// Sets `sel` on every node of a placed loadout tree: 'own' = the node has a model placed on the hull; 'kids' = no model of its own but
/// items below it have; 'parent' = unplaced but an ancestor is; 'none' = nothing to show.  Returns True when anything is placed.
pub fn mark_selectable(nodes: &mut [TreeNode], anc: bool) -> bool {
    let mut any = false;
    for n in nodes.iter_mut() {
        let own = n.m.is_some();
        let below = mark_selectable(&mut n.children, anc || own);
        n.sel = if own {
            "own"
        } else if below {
            "kids"
        } else if anc {
            "parent"
        } else {
            "none"
        };
        any = any || own || below;
    }
    any
}

/// The ship sounds (`shipsounds.rs`) ask the ship layer where the default loadout sits; this is `Ships::loadout_items` without swaps,
/// flattened to what they need (class, port, matrix).  Every placed item has a matrix (a node without one is not listed).
impl crate::shipsounds::LoadoutSource for Ships<'_> {
    fn loadout_items(&self, cls: &str) -> Vec<crate::shipsounds::PlacedItem> {
        let mut unplaced = 0usize;
        Ships::loadout_items(self, cls, &mut unplaced, None, None)
            .into_iter()
            .map(|it| crate::shipsounds::PlacedItem {
                cls: Some(it.cls),
                port: Some(it.port),
                matrix: Some(it.matrix),
            })
            .collect()
    }
}

#[cfg(test)]
mod gear_tests {
    #[test]
    fn gears_are_read_from_the_landing_system_record() {
        let record = serde_json::json!({"gears": [
            {"bone": "hardpoint_A", "geometry": {"path": "x/a.cdf"}},
            {"bone": "hardpoint_B", "geometry": {"path": ""}},
            {"bone": "hardpoint_C", "geometry": {"path": "x/c.cga"}}]});
        let defs = super::parse_gear_defs(&record);
        assert_eq!(defs.len(), 2);
        assert_eq!(
            (defs[0].bone.as_str(), defs[0].geometry.as_str()),
            ("hardpoint_A", "x/a.cdf")
        );
        assert!(super::parse_gear_defs(&serde_json::json!({})).is_empty());
    }

    #[test]
    fn gear_files_are_found_by_the_longest_class_prefix() {
        let paths: Vec<std::sync::Arc<str>> = [
            "data/o/x/a_ship_landing_gear_front.cdf",
            "data/o/y/a_ship_red_landing_gear_front.cdf",
            "data/o/y/a_ship_red_landing_gear_left.cdf",
        ]
        .into_iter()
        .map(std::sync::Arc::from)
        .collect();
        assert_eq!(
            super::gear_cdf(&paths, "A_Ship_Red", "front").as_deref(),
            Some("data/o/y/a_ship_red_landing_gear_front.cdf")
        );
        assert_eq!(
            super::gear_cdf(&paths, "A_Ship_Blue", "front").as_deref(),
            Some("data/o/x/a_ship_landing_gear_front.cdf")
        );
        assert_eq!(super::gear_cdf(&paths, "A_Ship_Blue", "left"), None);
        assert_eq!(super::gear_cdf(&paths, "Other", "front"), None);
    }
}

#[cfg(test)]
mod mount_tests {
    use super::*;

    #[test]
    fn a_swap_fills_a_port_the_loadout_does_not_list() {
        let swaps: HashMap<String, String> = [
            ("hardpoint_a", "X"),
            ("hardpoint_b", "Y"),
            ("hardpoint_c", ""),
            ("hardpoint_a/slot", "Z"),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .collect();
        assert_eq!(
            unlisted_ports(&swaps, "", ["Hardpoint_A"].into_iter()),
            vec!["hardpoint_b"]
        );
        assert_eq!(
            unlisted_ports(&swaps, "hardpoint_a", std::iter::empty()),
            vec!["slot"]
        );
        assert!(unlisted_ports(&swaps, "hardpoint_b", std::iter::empty()).is_empty());
    }

    #[test]
    fn a_character_is_drawn_by_its_skin_only_when_that_is_all_it_is_made_of() {
        let skin = ("CA_SKIN", "a\\b.skin");
        assert_eq!(
            super::only_skin([skin, ("CA_BONE", "")].into_iter()).as_deref(),
            Some("a/b.skin")
        );
        assert_eq!(
            super::only_skin([skin, ("CA_BONE", "c.cgf")].into_iter()),
            None
        );
        assert_eq!(super::only_skin([("CA_BONE", "c.cgf")].into_iter()), None);
    }

    #[test]
    fn a_port_mounts_at_its_helper_with_the_offset_else_at_its_own_node() {
        let at = |x: f64| offset_matrix([x, 0.0, 0.0], [0.0; 3]);
        let nodes: HashMap<String, Mat> = [
            ("helper".to_string(), at(1.0)),
            ("plain".to_string(), at(2.0)),
        ]
        .into_iter()
        .collect();
        let helpers: PortHelpers = [
            ("a".to_string(), ("Helper".to_string(), Some(at(10.0)))),
            ("plain".to_string(), ("gone".to_string(), Some(at(10.0)))),
        ]
        .into_iter()
        .collect();
        assert_eq!(
            mount_of(&nodes, &helpers, "a"),
            Some(("Helper".to_string(), at(11.0)))
        );
        assert_eq!(
            mount_of(&nodes, &helpers, "plain"),
            Some(("gone".to_string(), at(2.0)))
        );
        assert_eq!(mount_of(&nodes, &helpers, "other"), None);
    }
}

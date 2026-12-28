//! Geometry path -> material paths, from the item / entity records of Game2.dcb.
//!
//! CONFIRMED against the engine and the SGeometryResourceParams component of EntityClassDefinition records: the material of a model
//! is not always the one named inside the .cgf; an entity record carries `Geometry.Material.path` next to `Geometry.Geometry.path`
//! (and per sub-geometry node).  A geometry usually appears in several records with several materials (paint
//! variants), so `candidates` returns all of them, commonest first; which one a placed entity uses cannot be known from the geometry
//! alone.
//!
//! EMPIRICAL: paths in the file are relative to Data/ and the material path carries '.mtl'.  A node with an empty material is read as
//! inheriting its parent's (INFERRED); only explicit pairs are indexed here.
//!
//! This loads eagerly in `load`: opening Game2.dcb and building the index takes well under a second.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use p4k::P4k;
use p4k_formats::dcb::{Dcb, Obj, Record, Value};
use p4k_formats::{Error, Result};
use serde_json::{json, Value as Json};

use crate::items::ItemMaterialSource;

pub const DCB_PATH: &str = "Data/Game2.dcb";
const SPILL_STEM: &str = "datacore";
const SPILL_EXTENSION: &str = "dcb";
const SPILL_PART_EXTENSION: &str = ".part";
const PAL_ROOT: &str = "libs/foundry/records/tintpalettes/";
/// How deep a palette record is decoded to give the entries of its root; every step down its tree takes one more.
const PALETTE_DEPTH: usize = 6;
const CHILD_SEPARATOR: char = '/';

/// A lower-cased palette path as (record file below the palettes folder, child path, what is between '<' and '>').
fn split_palette_path(low: &str) -> (&str, &str, &str) {
    let (base, order) = low.split_once('<').unwrap_or((low, ""));
    let base = base.trim();
    let (key, child) = base.split_once('|').unwrap_or((base, ""));
    let key = key.strip_prefix(PAL_ROOT).unwrap_or(key);
    (key.strip_suffix(".xml").unwrap_or(key), child, order)
}

/// The node `path` (lower-case names from the root down, `brand/sign_a`) of a palette tree; the root itself for an empty path.
fn child_at<'a>(root: &'a Value, path: &str) -> Option<&'a Value> {
    path.split(CHILD_SEPARATOR)
        .filter(|name| !name.is_empty())
        .try_fold(root, |node, name| {
            let Some(Value::List(children)) = node.get("children") else {
                return None;
            };
            children.iter().find(|c| {
                c.get("name")
                    .and_then(Value::as_str)
                    .is_some_and(|n| n.eq_ignore_ascii_case(name))
            })
        })
}

/// Removes the DataCore files an earlier version of the game left in `dir` (hundreds of MB each). A process that still maps one
/// keeps its pages: removing the name does not touch them.
fn remove_old_spills(dir: &Path, keep: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for path in entries.flatten().map(|e| e.path()).filter(|p| p != keep) {
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default();
        if name.starts_with(&format!("{SPILL_STEM}-"))
            && name.ends_with(&format!(".{SPILL_EXTENSION}"))
        {
            let _ = std::fs::remove_file(&path);
        }
    }
}

/// Lowercase, forward slashes, no leading '/' and no leading 'data/'.
pub fn key(path: &str) -> String {
    let p = path.replace('\\', "/");
    let p = p.trim_start_matches('/').to_lowercase();
    p.strip_prefix("data/").map(str::to_owned).unwrap_or(p)
}

/// `{geometry key: [material path]}`, commonest first, ties by name.
pub fn build_index<I: IntoIterator<Item = (String, String)>>(
    pairs: I,
) -> HashMap<String, Vec<String>> {
    let mut counts: HashMap<String, HashMap<String, usize>> = HashMap::new();
    for (g, m) in pairs {
        if !g.is_empty() && !m.is_empty() {
            let c = counts.entry(key(&g)).or_default();
            let mk = m.replace('\\', "/");
            let mut mk = mk.trim_start_matches('/').to_string();
            if mk.to_lowercase().ends_with(".mtl") {
                mk.truncate(mk.len() - 4);
            }
            *c.entry(mk).or_insert(0) += 1;
        }
    }
    counts
        .into_iter()
        .map(|(g, c)| {
            let mut v: Vec<(String, usize)> = c.into_iter().collect();
            v.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
            (g, v.into_iter().map(|x| x.0).collect())
        })
        .collect()
}

pub struct ItemMaterials {
    dcb: Option<Dcb>,
    by_geo: HashMap<String, Vec<String>>,
    class_geo: Mutex<HashMap<String, Option<String>>>,
    pal_files: OnceLock<HashMap<String, usize>>,
    /// Tables of the interaction catalogue (`interact::Catalog`) that depend only on the archive and its DataCore, kept here because a
    /// catalogue lives for one zone compile while this object lives as long as the archive is open: without them every ship compile
    /// read all 546 animation databases again.  An `ItemMaterials` is loaded from one archive and is only ever used with it.
    pub(crate) shared: crate::interact::Shared,
    /// `mfd::dashboard_geometries`, the same for every zone: each one building its own cost half a second and tens of megabytes.
    dashboards: OnceLock<serde_json::Map<String, serde_json::Value>>,
}

impl ItemMaterials {
    /// Opens `Data/Game2.dcb` (an empty index when the archive has none) and indexes its geometry / material pairs.
    pub fn load(p4k: &P4k) -> Result<ItemMaterials> {
        let Some(ent) = p4k.get(DCB_PATH) else {
            return Ok(Self::from_pairs(vec![]));
        };
        let data = p4k.read(ent).map_err(|e| Error::msg(e.to_string()))?;
        Self::from_dcb(Dcb::open(data)?)
    }

    /// Like `load`, but reads the DataCore file a few pages at a time instead of holding it: everything asked of it
    /// goes through [`Dcb::complete`]. There is no index by geometry, which needs the whole file, and no palettes.
    pub fn load_paged(p4k: &P4k) -> Result<ItemMaterials> {
        let fail = |e: p4k::archive::Error| Error::msg(e.to_string());
        let archive = Arc::new(p4k::lean::Archive::open(&p4k.path).map_err(fail)?);
        let Some(entry) = archive.entry(DCB_PATH).map_err(fail)? else {
            return Ok(Self::from_pairs(vec![]));
        };
        let len = entry.size as usize;
        let open = move || {
            archive
                .clone()
                .stream(&entry)
                .map_err(std::io::Error::other)
        };
        let dcb = Dcb::open_paged(len, Box::new(open))?;
        Ok(ItemMaterials {
            dcb: Some(dcb),
            // finding them reads every record's name, and only drawing in colour needs them
            pal_files: OnceLock::from(HashMap::new()),
            ..Self::from_pairs(vec![])
        })
    }

    /// Like `load`, but keeps the DataCore file in a file of `dir` (named after the entry it came from, written when missing)
    /// and maps it, so that its pages are not part of the heap: the system takes them back when memory is wanted and reads them
    /// again from that file. Falls back to `load` when the file cannot be written or mapped.
    pub fn load_in(p4k: &P4k, dir: &Path) -> Result<ItemMaterials> {
        let Some(ent) = p4k.get(DCB_PATH) else {
            return Ok(Self::from_pairs(vec![]));
        };
        let file = Self::spill_path(ent, dir);
        let mapped = Self::map_spill(&file, ent.size).or_else(|| {
            let data = p4k.read(ent).ok()?;
            let part =
                file.with_extension(format!("{}{}", std::process::id(), SPILL_PART_EXTENSION));
            std::fs::create_dir_all(dir).ok()?;
            std::fs::write(&part, &data).ok()?;
            std::fs::rename(&part, &file).ok()?;
            remove_old_spills(dir, &file);
            Self::map_spill(&file, ent.size)
        });
        let Some(map) = mapped else {
            return Self::load(p4k);
        };
        Self::from_dcb(Dcb::open_shared(Arc::new(map))?)
    }

    /// The file of `dir` that `load_in` keeps the DataCore file of `ent` in.
    pub fn spill_path(ent: &p4k::Entry, dir: &Path) -> PathBuf {
        dir.join(format!(
            "{}-{:x}-{:x}-{:x}.{}",
            SPILL_STEM, ent.offset, ent.size, ent.comp_size, SPILL_EXTENSION
        ))
    }

    /// The file `load_in` would map for this archive, when the archive has a DataCore file.
    pub fn spill_file(p4k: &P4k, dir: &Path) -> Option<PathBuf> {
        p4k.get(DCB_PATH).map(|ent| Self::spill_path(ent, dir))
    }

    fn map_spill(file: &Path, size: u64) -> Option<memmap2::Mmap> {
        let f = std::fs::File::open(file).ok()?;
        if f.metadata().ok()?.len() != size {
            return None;
        }
        // SAFETY: the file is only ever replaced by renaming a complete one over it, never written in place.
        unsafe { memmap2::Mmap::map(&f) }.ok()
    }

    fn from_dcb(d: Dcb) -> Result<ItemMaterials> {
        let by_geo = build_index(d.geometry_pairs()?.into_iter().map(|(_, _, g, m)| (g, m)));
        Ok(ItemMaterials {
            dcb: Some(d),
            by_geo,
            class_geo: Mutex::new(HashMap::new()),
            pal_files: OnceLock::new(),
            shared: Default::default(),
            dashboards: OnceLock::new(),
        })
    }

    /// Index from (geometry path, material path) pairs; for tests and for callers that already have them.
    pub fn from_pairs(pairs: Vec<(String, String)>) -> ItemMaterials {
        ItemMaterials {
            dcb: None,
            by_geo: build_index(pairs),
            class_geo: Mutex::new(HashMap::new()),
            pal_files: OnceLock::new(),
            shared: Default::default(),
            dashboards: OnceLock::new(),
        }
    }

    /// The seat dashboards of the models, read from the DataCore on first use (`mfd::dashboard_geometries`).
    pub fn dashboards(&self) -> &serde_json::Map<String, serde_json::Value> {
        self.dashboards
            .get_or_init(|| crate::mfd::dashboard_geometries(self))
    }

    /// The shared DataCore reader, or None when the archive has no Game2.dcb (or the index was built from pairs).
    pub fn datacore(&self) -> Option<&Dcb> {
        self.dcb.as_ref()
    }

    /// Record index for a record GUID (the third element of a `Ref`; the number is an index inside a struct type, not a record index).
    /// A later record wins on a repeated GUID.
    pub fn guid_record(&self, guid: &str) -> Option<usize> {
        self.dcb.as_ref()?.record_of_guid(guid)
    }

    /// Entity class name of a default-loadout entry: its entityClassName, else the class its entityClassReference points to (EMPIRICAL:
    /// weapons and mounts are given by reference, with an empty name, e.g. Gladius hardpoint_gun_nose ->
    /// EntityClassDefinition.Mount_Gimbal_S3), else ''.
    pub fn entry_class(&self, entry: &Obj) -> String {
        if let Some(Value::Str(n)) = entry.get("entityClassName") {
            if !n.is_empty() {
                return n.clone();
            }
        }
        if let Some(Value::Ref(n, guid)) = entry.get("entityClassReference") {
            if *n != 0xFFFF_FFFF {
                if let (Some(i), Some(d)) = (self.guid_record(guid), self.dcb.as_ref()) {
                    if let Ok(name) = d.record_name(i) {
                        return name
                            .strip_prefix("EntityClassDefinition.")
                            .map(str::to_owned)
                            .unwrap_or_default();
                    }
                }
            }
        }
        String::new()
    }

    /// `["Geometry"]["Geometry"]["path"]` of a SGeometryDataParams-shaped value: Err when a key is missing or a value has the wrong type.
    fn node_path(v: &Value) -> std::result::Result<String, ()> {
        match v
            .get("Geometry")
            .and_then(|g| g.get("Geometry"))
            .and_then(|g| g.get("path"))
        {
            Some(Value::Str(s)) => Ok(s.clone()),
            _ => Err(()),
        }
    }

    fn compute_class_geometry(&self, class_name: &str) -> Option<String> {
        self.model_path(class_name).filter(|p| {
            let low = p.to_lowercase();
            low.ends_with(".cgf") || low.ends_with(".cga")
        })
    }

    /// The character definition (`.cdf`: a skeleton with parts hung on it) of a class whose geometry is one, such as a power suit.
    pub fn class_skeleton(&self, class_name: &str) -> Option<String> {
        self.model_path(class_name)
            .filter(|p| p.to_lowercase().ends_with(".cdf"))
    }

    /// The model file a class record names, of any kind.
    fn model_path(&self, class_name: &str) -> Option<String> {
        let d = self.dcb.as_ref()?;
        let name = format!("EntityClassDefinition.{}", class_name);
        let id = d.records_named(&name).next()?;
        let rec: Record = d.record(id).ok()?;
        // only the geometry component is decoded (`Dcb::record_components`), not the whole record
        let comps = d
            .record_components(&rec, &["SGeometryResourceParams"], 8)
            .ok()?;
        let node = comps.first()?.get("Geometry")?;
        let mut path = Self::node_path(node).ok()?;
        if path.is_empty() {
            if let Some(Value::List(subs)) = node.get("SubGeometry") {
                for s in subs {
                    if matches!(s, Value::Null) {
                        continue;
                    }
                    let p = Self::node_path(s).ok()?;
                    if !p.is_empty() {
                        path = p;
                        break;
                    }
                }
            }
        }
        (!path.is_empty()).then_some(path)
    }

    /// Geometry path (relative to Data/, as written in the record) of an entity class, or None.
    ///
    /// An entity in a .soc often names only its class (EntityClass='Seat_Bench_Backrest_3_seat_bench_1_a'); the model is in the record
    /// 'EntityClassDefinition.<class>': its SGeometryResourceParams component, Geometry node, Geometry path (the child
    /// nodes' sub-geometries are only read when the node itself names none).  Cached.
    pub fn class_geometry(&self, class_name: &str) -> Option<String> {
        if let Some(v) = self.class_geo.lock().unwrap().get(class_name) {
            return v.clone();
        }
        let out = self.compute_class_geometry(class_name);
        self.class_geo
            .lock()
            .unwrap()
            .insert(class_name.to_string(), out.clone());
        out
    }

    /// The palette key (`palette()` understands it) of TintPaletteTree record `i`.
    pub fn palette_key_of_record(&self, i: usize) -> Option<String> {
        self.palette_files()
            .iter()
            .find(|(_, &v)| v == i)
            .map(|(k, _)| k.clone())
    }

    /// `{record file without '.xml', relative to the palettes folder, lowercase: record index}` for the 2,423 TintPaletteTree records.
    pub fn palette_files(&self) -> &HashMap<String, usize> {
        self.pal_files.get_or_init(|| {
            let mut pf = HashMap::new();
            if let Some(d) = self.dcb.as_ref() {
                let mut seen = std::collections::HashSet::new();
                for i in 0..d.n_rec {
                    let Ok(name) = d.record_name(i) else { continue };
                    if !name.starts_with("TintPaletteTree.") || !seen.insert(name.into_owned()) {
                        continue; // first record of each name only
                    }
                    let Ok(f) = d.record_file(i) else { continue };
                    let f = f.to_lowercase();
                    if let Some(rest) = f.strip_prefix(PAL_ROOT) {
                        if let Some(stem) = rest.strip_suffix(".xml") {
                            pf.insert(stem.to_string(), i);
                        }
                    }
                }
            }
            pf
        })
    }

    pub fn palette_names(&self) -> Vec<String> {
        let mut v: Vec<String> = self.palette_files().keys().cloned().collect();
        v.sort();
        v
    }

    /// Whether there is a palette record for `path` (see `palette`; its child path is not looked up). Some objects of the
    /// game name a palette that was never made.
    pub fn has_palette(&self, path: &str) -> bool {
        let low = path.replace('\\', "/").to_lowercase();
        self.palette_files().contains_key(split_palette_path(&low).0)
    }

    /// Tint palette by the path a container lists ('Libs/Foundry/Records/TintPalettes/Generic/gen_matte_dark_a', any case, optional
    /// '<abc>' entry order) or by its name relative to the palettes folder, with '|a/b/c' naming a node down its tree; None when
    /// unknown.  Result: `{name, entries: [{t, s, g}] for entryA..C (0..1, sRGB as stored: SRGB8 bytes and gloss 0..255),
    /// glass: rgb, decal}`.  A layer with PaletteTint n (1..3) takes entry n-1; '<abc>' (digits 1..3) says which of the three
    /// entries feed the primary / secondary / tertiary tint.
    pub fn palette(&self, path: &str) -> Option<Json> {
        let low = path.replace('\\', "/").to_lowercase();
        let (key, variant, sw) = split_palette_path(&low);
        let order: Vec<usize> = sw
            .trim_end_matches(['>', ' '])
            .chars()
            .take(3)
            .filter(|c| "123".contains(*c))
            .map(|c| c as usize - '1' as usize)
            .collect();
        let order = if order.len() == 3 {
            order
        } else {
            vec![0, 1, 2]
        };
        let i = *self.palette_files().get(key)?;
        let d = self.dcb.as_ref()?;
        let depth = PALETTE_DEPTH + variant.split(CHILD_SEPARATOR).count();
        let data = d.record_data(&d.record(i).ok()?, depth).ok()?;
        let root = data.get("root").filter(|v| !matches!(v, Value::Null));
        let root = root.and_then(|r| child_at(r, variant));
        let rgb = |c: Option<&Value>| -> Json {
            let g = |k: &str| {
                c.and_then(|c| c.get(k))
                    .and_then(Value::as_f64)
                    .unwrap_or(0.0)
            };
            json!([
                round4(g("r") / 255.0),
                round4(g("g") / 255.0),
                round4(g("b") / 255.0)
            ])
        };
        let mut entries = vec![];
        for k in ["entryA", "entryB", "entryC"] {
            let e = root?.get(k)?;
            let t = e.get("tintColor")?;
            let s = e.get("specColor")?;
            let g = e.get("glossiness")?.as_f64()?;
            entries.push(json!({"t": rgb(Some(t)), "s": rgb(Some(s)), "g": round4(g / 255.0)}));
        }
        let entries: Vec<Json> = order.iter().map(|&k| entries[k].clone()).collect();
        fn nn(v: Option<&Value>) -> Option<&Value> {
            v.filter(|v| !matches!(v, Value::Null))
        }
        let root = root?;
        let dtex = root
            .get("decalTexture")
            .and_then(Value::as_str)
            .unwrap_or("")
            .replace('\\', "/");
        // the colours are the palette's own, with or without a decal texture: a stencil may take them (StencilTintOverride 2)
        let col = ["decalColorR", "decalColorG", "decalColorB"].map(|k| nn(root.get(k)));
        let decal = if dtex.is_empty() && col.iter().all(Option::is_none) {
            Json::Null
        } else {
            json!({"tex": dtex, "col": col.map(rgb)})
        };
        Some(
            json!({"name": format!("{}{}", key, if variant.is_empty() { String::new() } else { format!("|{}", variant) }),
            "entries": entries, "glass": rgb(nn(root.get("glassColor"))), "decal": decal}),
        )
    }

    /// Material paths (no extension, relative to Data/ as written in the records) for a geometry, commonest first.
    pub fn candidates(&self, geometry_name: &str) -> &[String] {
        self.by_geo
            .get(&key(geometry_name))
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    /// Number of distinct geometry keys in the index.
    pub fn geometry_count(&self) -> usize {
        self.by_geo.len()
    }
}

/// The correctly rounded decimal of the binary value (4 places, ties to even).
fn round4(x: f64) -> f64 {
    format!("{:.4}", x).parse().unwrap_or(x)
}

impl ItemMaterialSource for ItemMaterials {
    fn candidates(&self, geometry_name: &str) -> Vec<String> {
        ItemMaterials::candidates(self, geometry_name).to_vec()
    }
    fn class_geometry(&self, class_name: &str) -> Option<String> {
        ItemMaterials::class_geometry(self, class_name)
    }
    fn item_records(&self) -> Option<&ItemMaterials> {
        Some(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_datacore_file_takes_the_place_of_the_old_ones_only() {
        let dir = std::env::temp_dir().join(format!("itemmaterials-spill-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let names = [
            "datacore-1-2-3.dcb",
            "datacore-4-5-6.dcb",
            "datacore-notes.txt",
            "other-1-2-3.dcb",
        ];
        names
            .iter()
            .for_each(|n| std::fs::write(dir.join(n), b"x").unwrap());
        remove_old_spills(&dir, &dir.join(names[1]));
        let left: Vec<bool> = names.iter().map(|n| dir.join(n).exists()).collect();
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(left, [false, true, true, true]);
    }

    #[test]
    fn candidates_commonest_first() {
        let im = ItemMaterials::from_pairs(vec![
            ("Data\\Objects\\A.cgf".into(), "objects/m1.mtl".into()),
            ("objects/a.cgf".into(), "objects/m2.mtl".into()),
            ("objects/a.cgf".into(), "Objects/M2.mtl".into()),
            ("objects/a.cgf".into(), "objects/m2.mtl".into()),
            ("objects/b.cgf".into(), "".into()),
        ]);
        assert_eq!(
            im.candidates("data/objects/a.cgf"),
            ["objects/m2", "Objects/M2", "objects/m1"]
        );
        assert!(im.candidates("objects/b.cgf").is_empty());
        assert!(im.class_geometry("x").is_none());
    }

    #[test]
    fn a_palette_path_names_its_record_child_and_order() {
        let path = "libs/foundry/records/tintpalettes/brand/a.xml|ext/wall<231>";
        assert_eq!(split_palette_path(path), ("brand/a", "ext/wall", "231>"));
        assert_eq!(split_palette_path("generic/b"), ("generic/b", "", ""));
    }

    #[test]
    fn a_palette_child_is_found_down_its_tree() {
        let node = |name: &str, children: Vec<Value>| {
            Value::Obj(Obj {
                struct_name: String::new(),
                fields: vec![
                    ("name".into(), Value::Str(name.into())),
                    ("children".into(), Value::List(children)),
                ],
            })
        };
        let leaf = node("Sign_A", vec![]);
        let root = node("", vec![Value::Null, node("brand", vec![leaf.clone()])]);
        assert_eq!(child_at(&root, ""), Some(&root));
        assert_eq!(child_at(&root, "brand/sign_a"), Some(&leaf));
        assert_eq!(child_at(&root, "sign_a"), None);
        assert_eq!(child_at(&root, "brand/sign_a/more"), None);
    }

    /// Real archive (skipped without `$P4K_PATH`): the components `Dcb::record_components` decodes are the ones the whole-record read
    /// gives, for every depth the callers use, over a few thousand entity classes.
    #[test]
    fn record_components_equal_the_whole_record_read() {
        let Ok(path) = std::env::var("P4K_PATH") else {
            return;
        };
        let Ok(p4k) = P4k::open(&path) else { return };
        let im = ItemMaterials::load(&p4k).unwrap();
        let d = im.datacore().unwrap();
        let names = [
            "SGeometryResourceParams",
            "VehicleComponentParams",
            "SEntityComponentDefaultLoadoutParams",
            "SItemPortContainerComponentParams",
            "SObjectContainerComponentParams",
        ];
        let mut ids: Vec<usize> = d
            .record_index()
            .iter()
            .filter(|(k, _)| k.starts_with("EntityClassDefinition."))
            .map(|(_, v)| v[0])
            .collect();
        ids.sort();
        let (mut checked, mut found) = (0usize, 0usize);
        for &i in ids.iter().step_by(23) {
            let rec = d.record(i).unwrap();
            for depth in [0usize, 4, 12] {
                let whole = d.record_data(&rec, depth).unwrap();
                for n in names {
                    let want: Vec<Value> = match whole.get("Components") {
                        Some(Value::List(l)) => l
                            .iter()
                            .filter(|c| matches!(c, Value::Obj(o) if o.struct_name == n))
                            .cloned()
                            .collect(),
                        _ => vec![],
                    };
                    let got = d.record_components(&rec, &[n], depth).unwrap();
                    assert_eq!(got, want, "record {} component {} depth {}", i, n, depth);
                    found += got.len();
                }
                // several names at once keep the array order
                let want: Vec<Value> = match whole.get("Components") {
                    Some(Value::List(l)) => l.iter().filter(|c| matches!(c, Value::Obj(o) if names.contains(&o.struct_name.as_str()))).cloned().collect(),
                    _ => vec![],
                };
                assert_eq!(d.record_components(&rec, &names, depth).unwrap(), want);
            }
            checked += 1;
        }
        assert!(
            checked > 1000 && found > 1000,
            "{} records, {} components",
            checked,
            found
        );
    }

    #[test]
    fn round_on_ties() {
        assert_eq!(round4(0.5), 0.5);
        assert_eq!(round4(100.0 / 255.0), 0.3922);
    }
}

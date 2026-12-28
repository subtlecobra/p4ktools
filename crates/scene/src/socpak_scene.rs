//! Instances of `.socpak` object containers: every entity with a geometry reference, placed in container space.
//!
//! Each distinct geometry file is built once and drawn once per entity through a per-geometry list of 3x4 matrices.  Nested containers
//! (entities of class ObjectContainer plus the children listed in the metadata XML) are flattened up to `MAX_CONTAINER_DEPTH`.  See
//! `p4k_formats::socpak` for what is and is not read from a container.
//!
//! `build_socpak_scene` (the page/export scene of a container: every distinct geometry built once through one material registry) is
//! at the end of this file; the zone compile (`zone.rs`) uses `collect_instances` only.
//!
//! The interaction `catalog` hooks (`tag`, `ladders`) and the transit lists (`p4k_formats::transit`) are wired in by
//! `collect_instances_cat`; `collect_instances` is the same without a catalog.  Containers that fail to open are recorded in
//! `Stats::errors` and skipped instead of failing the whole build.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use rayon::prelude::*;

use p4k::{Entry, P4k};
use p4k_formats::socpak::{self, compose, Entity, SocZip, ATTACHED_LIGHT_GROUP_CLASS, IDENT};
use serde_json::{json, Value};

use crate::builder::{build_scene_named, GeoSource, Options};
use crate::encode::encode_parts;
use crate::interact::{Catalog, Desc};
use crate::items::ItemMaterialSource;
use crate::materials::{rnd, MatRegistry};
use crate::overlay::Overlay;
use crate::ships::{PlacedItem, Ships};

/// default for one page; callers may pass more
pub const MAX_INSTANCES: usize = 30000;
/// cycles are detected separately, so this only stops runaway data
pub const MAX_CONTAINER_DEPTH: usize = 32;

/// Archive-relative lowercase path; container references sometimes already start with data/.
pub fn data_path(p: &str) -> String {
    if p.starts_with("data/") {
        p.to_string()
    } else {
        format!("data/{}", p)
    }
}

/// An entity hung on a helper node of another entity : `uid = (scope, guid)`, `parent = (scope, parent guid)`.
#[derive(Debug, Clone, PartialEq)]
pub struct Ride {
    pub uid: (usize, String),
    pub parent: (usize, String),
    pub helper: String,
}

/// The interaction tag of an instance (`cls`, `name`, `d`, `scope`, `guid`, `links`; a loadout item has `uid` / `parent`
/// instead of `scope` / `guid`).  Only classes `Catalog::describe` accepts (and that are not ladders) carry one.
#[derive(Debug, Clone)]
pub struct Tag {
    pub cls: String,
    pub name: Option<String>,
    pub d: Arc<Desc>,
    pub scope: Option<usize>,
    pub guid: Option<String>,
    pub links: Vec<String>,
    pub uid: Option<i64>,
    pub parent: Option<i64>,
}

/// A climbable ladder entity (`Stats::ladders`).
#[derive(Debug, Clone)]
pub struct LadderRec {
    pub cls: String,
    pub name: Option<String>,
    pub m: [f64; 12],
    pub params: Value,
    pub geo: Option<String>,
    pub d: Arc<Desc>,
}

/// A transit manager / destination entity (`stats["transit"]` tuple): (description, world matrix, scope, name, guid).
#[derive(Debug, Clone)]
pub struct TransitRec {
    pub info: Value,
    pub m: [f64; 12],
    pub scope: usize,
    pub name: Option<String>,
    pub guid: Option<String>,
}

/// One placed geometry.  `geometry` is the archive entry name, or `<owner socpak entry>#<member, lowercase>` for designer brush geometry
/// that lives in an `Overlay`.
#[derive(Debug, Clone)]
pub struct Instance {
    pub geometry: String,
    pub matrix: [f64; 12],
    /// per-node material override of a render node
    pub mtl: Option<String>,
    /// per-node tint palette path
    pub pal: Option<String>,
    /// how worn the placed thing is (`socpak::Entity::wear`)
    pub wear: u8,
    pub ride: Option<Ride>,
    /// the interaction tag (doors, seats, turrets, panels), only with a catalog
    pub tag: Option<Tag>,
    /// the entity class when it shows a default screen canvas of its own (`Catalog::canvas_class`), only with a catalog
    pub canvas: Option<String>,
}

#[derive(Default)]
pub struct Stats {
    pub errors: Vec<String>,
    pub missing_containers: usize,
    pub skipped_containers: usize,
    pub no_geometry: usize,
    /// brush placements left out because their geometry is a visibility hull (`is_vis_hull`)
    pub vis_hulls: usize,
    pub missing_geometry: BTreeSet<String>,
    pub truncated: bool,
    pub notes: Vec<String>,
    pub max: usize,
    /// every container the walk placed: its archive name and where its origin is
    pub containers: Vec<(String, [f64; 3])>,
    /// designer brush geometry found inside containers
    pub overlay: Overlay,
    ent_cache: HashMap<(String, Option<String>), Arc<Vec<Entity>>>,
    /// containers read and parsed ahead by `prefetch_containers`, taken by the walk when it first opens them
    pre: HashMap<(String, Option<String>), Parsed>,
    pub scopes: usize,
    /// (scope, guid) -> GUIDs it links to; GUIDs repeat when one container is instanced twice, so links are per instance
    pub links: HashMap<(usize, String), Vec<String>>,
    /// (class, [x, y, z]) of TransitGateway / TransitInteractionUIPanel* entities
    pub transit_ents: Vec<(String, [f64; 3])>,
    /// (`socpak::Entity::ambience`, position) of the sounds of the place
    pub sounds: Vec<(Value, [f64; 3])>,
    /// matrices of ElevatorDoor* entities that have a model
    pub transit_doors: Vec<[f64; 12]>,
    /// TransitManager / TransitDestination entities (the elevator planner, `elevator.rs`)
    pub transit: Vec<TransitRec>,
    /// climbable ladders (only with a catalog)
    pub ladders: Vec<LadderRec>,
    /// (scope, `socpak::platform_lights_info`) of the loading platform managers
    pub platform_lights: Vec<(usize, Value)>,
    pub palettes: HashMap<String, usize>,
    /// palette paths in order of first appearance (a stable sort by descending count keeps it for ties)
    pub palette_order: Vec<String>,
    pub lights: Vec<(Value, String, [f64; 12])>,
    pub volumes: Vec<(Value, [f64; 12])>,
    /// (material path, matrix, sortPriority, depth byte)
    pub decals: Vec<(String, [f64; 12], u32, u8)>,
    pub no_geometry_cls: HashMap<String, usize>,
    /// classes in order of first appearance (see `palette_order`)
    pub no_geometry_order: Vec<String>,
    pub class_geometry: usize,
    /// geometry entry name -> (entity class, geometry path) of the first entity that placed it
    pub geo_cls: HashMap<String, (String, String)>,
    /// entities whose default-loadout items were placed beside them (a hospital bed's console, a table's stools)
    pub loadout_entities: usize,
    /// the loadout items those entities carry, drawn
    pub loadout_drawn: usize,
    /// class -> its default loadout placed on the helpers of its model (`Ships::loadout_items`), each class asked once
    loadouts: HashMap<String, Arc<Vec<PlacedItem>>>,
}

impl Stats {
    /// The parsed entities of a container read earlier by `collect_instances`, keyed by (name, only_soc).
    pub fn cached_entities(&self, name: &str, only_soc: Option<&str>) -> Option<Arc<Vec<Entity>>> {
        self.ent_cache
            .get(&(name.to_string(), only_soc.map(str::to_owned)))
            .cloned()
    }

    /// Empty statistics with the instance limit `max` (`usize::MAX` = none); `Stats` has private fields, so build it here.
    pub fn with_max(max: usize) -> Stats {
        Stats {
            max,
            ..Default::default()
        }
    }
}

/// Collapse repeated render-node notes (same text across many containers) into 'text (xN)' lines.
pub fn summarise(notes: &[String]) -> Vec<String> {
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    for n in notes {
        *counts.entry(n).or_insert(0) += 1;
    }
    counts
        .into_iter()
        .map(|(n, c)| {
            if c > 1 {
                format!("{} (x{})", n, c)
            } else {
                n.to_string()
            }
        })
        .collect()
}

/// Note for entities without a geometry path, naming the commonest classes (EMPIRICAL: in asd_layout_facility_001 about half are logic
/// volumes, markers, lights, particles and audio, which have no mesh).
pub fn no_geometry_note(stats: &Stats, top: usize) -> String {
    // sorted by descending count: a stable sort, ties keep the order of first appearance
    let mut cls: Vec<(&String, &usize)> = stats
        .no_geometry_order
        .iter()
        .map(|k| (k, &stats.no_geometry_cls[k]))
        .collect();
    cls.sort_by(|a, b| b.1.cmp(a.1));
    format!(
        "{} entities have no model (logic, audio, comms, flowgraph ... entities: nothing to draw; shown as point markers under Volumes, off by default); most common: {}",
        stats.no_geometry,
        cls.iter().take(top).map(|(k, v)| format!("{} {}", k, v)).collect::<Vec<_>>().join(", ")
    )
}

/// EMPIRICAL: the 3 missing files of asd_layout_facility_001 exist in no case, extension or folder of the archive (stale references to
/// removed variants), so they are reported with their names rather than fixed.
pub fn missing_geometry_note(stats: &Stats, show: usize) -> String {
    let mut names: Vec<&String> = stats.missing_geometry.iter().collect();
    names.sort_by_key(|n| n.rsplit('/').next().unwrap().to_string());
    format!(
        "{} referenced geometry files are not in the archive: {}{}",
        names.len(),
        names
            .iter()
            .take(show)
            .map(|n| n.rsplit('/').next().unwrap())
            .collect::<Vec<_>>()
            .join(", "),
        if names.len() > show { ", ..." } else { "" }
    )
}

/// Whether a geometry file is a visibility hull: `<piece>_vis.cgf`, a coarse closed shell around a cave piece (or a ship / cellar room).
/// EMPIRICAL (archive census 2026-12-12): 63 such files, 60 under Objects/planets/cave/{rock01,sand01,acidic01}, 2 Ironclad interior rooms and
/// one colonial cellar whose material is Materials/PU/special/VisArea_NoDraw and whose node is named `visarea`.  The cave ones are placed as
/// ordinary brushes of the `.soc` and name the cave material's untextured white Illum sub-material `shell`, so the viewer drew them as white
/// shells around every cave piece and the picker hit them first.  INFERRED from the name, the coarse closed shape and the VisArea_NoDraw twin
/// that the game does not draw them (what hides them in the engine, a render-node flag or the brush's layer, is not decoded).
pub fn is_vis_hull(geometry: &str) -> bool {
    let l = geometry.to_lowercase();
    let stem = l.rsplit('/').next().unwrap_or(&l);
    stem.ends_with("_vis.cgf") || stem.ends_with("_vis.cga")
}

/// The geometry file of a designer brush, which is stored inside the .socpak that owns it and referenced as
/// '<container dir>/<container name>//brush/x.cgf'.
///
/// EMPIRICAL: 153 such paths in asd_layout_facility_001, each present in the zip as '<container name>/brush/x.cgf'.  Registers the cgf
/// and its same-stem companion files in the overlay and returns the cgf's virtual name, or None when the path is not of that form or the
/// member is absent.
pub fn zip_geometry(p4k: &P4k, path: &str, stats: &mut Stats) -> Option<String> {
    let (prefix, rest) = path.split_once("//")?;
    let owner = p4k.find_path(&data_path(&format!("{}.socpak", prefix)), ".socpak")?;
    let member = format!("{}/{}", prefix.rsplit('/').next().unwrap(), rest);
    let key = format!("{}#{}", owner.name, member.to_lowercase());
    if stats.overlay.contains(&key) {
        return Some(key);
    }
    let data = p4k.read(owner).ok()?;
    let z = SocZip::open(&data).ok()?;
    let stem_of = |n: &str| {
        n.rsplit_once('.')
            .map_or(n.to_string(), |x| x.0.to_string())
    };
    let stem = stem_of(&member.to_lowercase());
    let found: Vec<&str> = z
        .namelist()
        .filter(|n| stem_of(&n.to_lowercase()) == stem)
        .collect();
    let cgf = found.iter().find(|n| {
        let l = n.to_lowercase();
        l.ends_with(".cgf") || l.ends_with(".cga")
    })?;
    for n in &found {
        let name = format!("{}#{}", owner.name, n.to_lowercase());
        if let Ok(bytes) = z.read(n) {
            stats.overlay.insert(name, bytes);
        }
    }
    let name = format!("{}#{}", owner.name, cgf.to_lowercase());
    stats.overlay.contains(&name).then_some(name)
}

/// What reading one container gives: its entities with the per-entity errors (or why it could not be read), and the reader's notes.
type Parsed = (Result<(Vec<Entity>, Vec<String>), String>, Vec<String>);

fn read_container(p4k: &P4k, entry: &Entry, only_soc: Option<&str>) -> Parsed {
    let mut notes = vec![];
    let r = p4k.read(entry).map_err(|e| e.to_string()).and_then(|d| {
        socpak::read_entities(&d, Some(&mut notes), only_soc).map_err(|e| e.to_string())
    });
    (r, notes)
}

/// Reads and parses ahead, on the rayon pool, the containers a `collect_instances` walk from `roots` will open: the roots (with the
/// walk's `.soc` filter), then level by level the containers their entities name.
///
/// Why: decompressing a container and parsing its binary XML is the largest part of collecting a ship's instances and was done one
/// container after the other (EMPIRICAL, Idris M: 0.54 s to collect, of which about a third was this).  The walk itself stays
/// sequential and takes each parsed container from here at the moment it would have read it, so errors, notes and the order of
/// everything it records are unchanged.  A container the walk never opens (a cycle, the instance limit) is parsed for nothing.
pub fn prefetch_containers(p4k: &P4k, roots: &[&Entry], only_soc: Option<&str>, stats: &mut Stats) {
    let mut level: Vec<(&Entry, Option<&str>)> = vec![];
    let mut queued: HashSet<(String, Option<String>)> = HashSet::new();
    for e in roots {
        let key = (e.name.to_string(), only_soc.map(str::to_owned));
        if !stats.ent_cache.contains_key(&key)
            && !stats.pre.contains_key(&key)
            && queued.insert(key)
        {
            level.push((e, only_soc));
        }
    }
    for _ in 0..=MAX_CONTAINER_DEPTH {
        if level.is_empty() {
            break;
        }
        let parsed: Vec<Parsed> = level
            .par_iter()
            .map(|(e, soc)| read_container(p4k, e, *soc))
            .collect();
        let mut next: Vec<(&Entry, Option<&str>)> = vec![];
        for ((e, soc), p) in level.iter().zip(parsed) {
            if let Ok((ents, _)) = &p.0 {
                for en in ents {
                    let Some(child) = en
                        .container
                        .as_deref()
                        .filter(|c| !c.is_empty())
                        .and_then(|c| p4k.find_path(&data_path(c), ".socpak"))
                    else {
                        continue;
                    };
                    let key = (child.name.to_string(), None);
                    if !stats.ent_cache.contains_key(&key)
                        && !stats.pre.contains_key(&key)
                        && queued.insert(key)
                    {
                        next.push((child, None)); // nested containers are read whole
                    }
                }
            }
            stats
                .pre
                .insert((e.name.to_string(), soc.map(str::to_owned)), p);
        }
        level = next;
    }
}

/// The entity classes among the containers read ahead (`prefetch_containers`) that the walk will ask about: `.0` the classes it may
/// hand to `Catalog::describe` (entities that can be drawn or climbed), `.1` those whose model it will look up in their class record
/// (entities without a model path).  Each class once; a superset of what the walk asks is fine (both answers are cached by class).
pub fn prefetched_classes(stats: &Stats) -> (Vec<String>, Vec<String>) {
    let (mut desc, mut geo): (HashSet<&str>, HashSet<&str>) = (HashSet::new(), HashSet::new());
    for (r, _) in stats.pre.values() {
        let Ok((ents, _)) = r else { continue };
        for en in ents {
            let Some(c) = en.cls.as_deref().filter(|c| !c.is_empty()) else {
                continue;
            };
            // the entities the walk leaves before it looks at their class (same tests, same order, as `collect_instances_cat`)
            if en.container.as_deref().is_some_and(|c| !c.is_empty())
                || !en.palettes.is_empty()
                || en.light.is_some()
                || en.volume.is_some()
                || en.decal.is_some()
            {
                continue;
            }
            desc.insert(c);
            if en.geometry.as_deref().is_none_or(str::is_empty) {
                geo.insert(c);
            }
        }
    }
    (
        desc.into_iter().map(str::to_owned).collect(),
        geo.into_iter().map(str::to_owned).collect(),
    )
}

/// Flatten a container (and nested ones) into `out`.  `world` is the container's matrix; `seen` holds the ancestors' entry names.
#[allow(clippy::too_many_arguments)]
pub fn collect_instances(
    p4k: &P4k,
    entry: &Entry,
    world: &[f64; 12],
    depth: usize,
    out: &mut Vec<Instance>,
    stats: &mut Stats,
    seen: &HashSet<String>,
    only_soc: Option<&str>,
    items: Option<&dyn ItemMaterialSource>,
) {
    collect_instances_cat(
        p4k, entry, world, depth, out, stats, seen, only_soc, items, None,
    )
}

/// Only what the elevators are planned from (`Stats::transit`, `transit_ents` and `transit_doors`) of a container and all it places:
/// the walk of `collect_instances` without the geometry, the lights and the rest.
pub fn collect_transit(p4k: &P4k, entry: &Entry) -> Stats {
    let mut stats = Stats::default();
    prefetch_containers(p4k, &[entry], None, &mut stats);
    walk_transit(p4k, entry, &socpak::IDENT, 0, &mut stats, &HashSet::new());
    stats
}

fn walk_transit(
    p4k: &P4k,
    entry: &Entry,
    world: &[f64; 12],
    depth: usize,
    stats: &mut Stats,
    seen: &HashSet<String>,
) {
    let key = (entry.name.to_string(), None);
    if !stats.ent_cache.contains_key(&key) {
        let (read, _) = stats
            .pre
            .remove(&key)
            .unwrap_or_else(|| read_container(p4k, entry, None));
        let ents = read.map(|(ents, _)| ents).unwrap_or_default();
        stats.ent_cache.insert(key.clone(), Arc::new(ents));
    }
    let ents = stats.ent_cache[&key].clone();
    stats.scopes += 1;
    let scope = stats.scopes;
    let mut seen = seen.clone();
    seen.insert(entry.name.to_string());
    for en in ents.iter() {
        let m = compose(world, &en.matrix);
        stats.note_transit(en, m, scope);
        let child = en
            .container
            .as_deref()
            .filter(|c| !c.is_empty())
            .and_then(|c| p4k.find_path(&data_path(c), ".socpak"));
        if let Some(child) = child {
            if depth < MAX_CONTAINER_DEPTH && !seen.contains(child.name.as_ref()) {
                walk_transit(p4k, child, &m, depth + 1, stats, &seen);
            }
        }
    }
}

/// How far apart (metres, on each axis) two placements of one container may be and still be the same one.
const SAME_PLACE_M: f64 = 0.5;

impl Stats {
    /// Records what an entity placed at `m` says of an elevator (see `elevator::plan`).
    fn note_transit(&mut self, en: &Entity, m: [f64; 12], scope: usize) {
        if let Some(info) = &en.transit {
            self.transit.push(TransitRec {
                info: info.clone(),
                m,
                scope,
                name: Some(en.name.clone()),
                guid: en.guid.clone(),
            });
        }
        let Some(c) = en.cls.as_deref() else { return };
        if c == "TransitGateway" || c.starts_with("TransitInteractionUIPanel") {
            self.transit_ents
                .push((c.to_string(), [m[3], m[7], m[11]]));
        }
        if c.starts_with("ElevatorDoor") && en.geometry.as_deref().is_some_and(|g| !g.is_empty()) {
            self.transit_doors.push(m);
        }
    }

    /// Whether the walk has placed this container at this spot.
    pub fn has_container(&self, name: &str, at: [f64; 3]) -> bool {
        self.containers
            .iter()
            .any(|(n, p)| n == name && p.iter().zip(at).all(|(a, b)| (a - b).abs() <= SAME_PLACE_M))
    }
}

/// `collect_instances` with the interaction catalog (the zone passes one only when the catalog is ready):
/// instances of door / seat / turret / panel classes carry a `Tag`, ladder entities are listed in `Stats::ladders`, and transit entities
/// in `Stats::transit` (always, with or without a catalog).
#[allow(clippy::too_many_arguments)]
pub fn collect_instances_cat(
    p4k: &P4k,
    entry: &Entry,
    world: &[f64; 12],
    depth: usize,
    out: &mut Vec<Instance>,
    stats: &mut Stats,
    seen: &HashSet<String>,
    only_soc: Option<&str>,
    items: Option<&dyn ItemMaterialSource>,
    cat: Option<&Catalog>,
) {
    // The same container is instanced many times (997 reads of 145 containers in asd_layout_facility_001) and parsing its binary XML
    // dominates a zone compile, so parse each (container, .soc filter) once.  Entities are only read afterwards.
    let ckey = (entry.name.to_string(), only_soc.map(str::to_owned));
    if !stats.ent_cache.contains_key(&ckey) {
        let (r, notes) = match stats.pre.remove(&ckey) {
            Some(p) => p, // read ahead by `prefetch_containers`
            None => read_container(p4k, entry, only_soc),
        };
        let short = entry.name.rsplit('/').next().unwrap();
        let ents = match r {
            Ok((ents, errs)) => {
                stats
                    .errors
                    .extend(errs.iter().take(3).map(|e| format!("{}: {}", short, e)));
                ents
            }
            Err(e) => {
                stats.errors.push(format!("{}: {}", short, e));
                vec![]
            }
        };
        stats.notes.extend(notes);
        stats.ent_cache.insert(ckey.clone(), Arc::new(ents));
    }
    let ents = stats.ent_cache[&ckey].clone();
    stats
        .containers
        .push((entry.name.to_string(), [world[3], world[7], world[11]]));
    stats.scopes += 1;
    let scope = stats.scopes;
    for en in ents.iter() {
        let m = compose(world, &en.matrix);
        let guid = en.guid.as_deref().filter(|g| !g.is_empty());
        let cls = en.cls.as_deref().filter(|c| !c.is_empty());
        if let (false, Some(g)) = (en.links.is_empty(), guid) {
            stats.links.insert((scope, g.to_string()), en.links.clone());
        }
        stats.note_transit(en, m, scope);
        if let Some(spot) = &en.ambience {
            stats.sounds.push((spot.clone(), [m[3], m[7], m[11]]));
        }
        if let Some(container) = en.container.as_deref().filter(|c| !c.is_empty()) {
            match p4k.find_path(&data_path(container), ".socpak") {
                None => stats.missing_containers += 1,
                Some(child) => {
                    if depth >= MAX_CONTAINER_DEPTH || seen.contains(child.name.as_ref()) {
                        stats.skipped_containers += 1;
                    } else {
                        let mut seen2 = seen.clone();
                        seen2.insert(entry.name.to_string());
                        collect_instances_cat(
                            p4k,
                            child,
                            &m,
                            depth + 1,
                            out,
                            stats,
                            &seen2,
                            None,
                            items,
                            cat,
                        );
                    }
                }
            }
            continue;
        }
        if !en.palettes.is_empty() {
            for p in &en.palettes {
                let n = stats.palettes.entry(p.clone()).or_insert(0);
                if *n == 0 {
                    stats.palette_order.push(p.clone());
                }
                *n += 1;
            }
            continue;
        }
        if let Some(info) = &en.platform_lights {
            stats.platform_lights.push((scope, info.clone()));
        }
        let group_at = socpak::on_platform(&ents, en).map_or(m, |at| compose(world, &at));
        for (l, name, rel) in &en.group_lights {
            let mut l = l.clone();
            if let Some(g) = guid {
                l["group"] = json!([scope, g.to_lowercase()]);
                // lights hung on another entity are only drawn when something says how they behave (`compile_lights`)
                l["attached"] = json!(cls == Some(ATTACHED_LIGHT_GROUP_CLASS));
            }
            stats
                .lights
                .push((l, name.clone(), compose(&group_at, rel)));
        }
        if let Some(l) = &en.light {
            stats.lights.push((l.clone(), en.name.clone(), m));
            continue;
        }
        if let Some(v) = &en.volume {
            stats.volumes.push((v.clone(), m));
            continue;
        }
        if let Some(mat) = &en.decal {
            stats
                .decals
                .push((mat.clone(), m, en.decal_sort, en.decal_depth));
            continue;
        }
        if let (Some(lp), Some(cat), Some(c)) = (&en.ladder, cat, cls) {
            // a climbable ladder (its model, if any, is drawn like any other entity)
            let d = cat.describe(c).unwrap_or_else(|| {
                Arc::new(Desc {
                    kind: "ladder",
                    height: 8.0,
                    back: true,
                    ..Default::default()
                })
            });
            stats.ladders.push(LadderRec {
                cls: c.to_string(),
                name: Some(en.name.clone()),
                m,
                params: lp.clone(),
                geo: en.geometry.clone(),
                d,
            });
        }
        let mut geometry = en.geometry.clone().filter(|g| !g.is_empty());
        if geometry.is_none() {
            if let (Some(c), Some(it)) = (cls, items) {
                // the model of an item / prop entity lives in its DataCore class record
                if let Some(g) = it.class_geometry(c).filter(|g| !g.is_empty()) {
                    geometry = Some(g.replace('\\', "/").to_lowercase());
                    stats.class_geometry += 1;
                }
            }
        }
        let Some(geometry) = geometry else {
            stats.no_geometry += 1;
            let c = cls.unwrap_or("(no class)").to_string();
            let n = stats.no_geometry_cls.entry(c.clone()).or_insert(0);
            if *n == 0 {
                stats.no_geometry_order.push(c);
            }
            *n += 1;
            if let Some(c) = cls {
                // shown as a point marker named after its class (volumes feed, off by default)
                stats
                    .volumes
                    .push((json!({"kind": "marker", "cls": c, "members": []}), m));
            }
            continue;
        };
        if is_vis_hull(&geometry) {
            stats.vis_hulls += 1;
            continue;
        }
        let gpath = data_path(&geometry);
        let flat = gpath.replace("//", "/");
        let found: Option<String> = p4k
            .find_path(&flat, ".cgf")
            .or_else(|| p4k.find_path(&flat, ".cga"))
            .map(|e| e.name.to_string())
            .or_else(|| zip_geometry(p4k, &gpath, stats));
        let Some(gname) = found else {
            stats.missing_geometry.insert(geometry);
            continue;
        };
        if out.len() >= stats.max {
            stats.truncated = true;
            return;
        }
        if let Some(c) = cls {
            // the entity class of a model: the zone reads the authored wear of its record (`itemwear`); the first class wins
            stats
                .geo_cls
                .entry(gname.clone())
                .or_insert((c.to_string(), gpath.clone()));
        }
        let mut tag = None;
        if let (Some(cat), Some(c)) = (cat, cls) {
            // doors / seats / turrets: the zone compiler splits and indexes them (`interact`)
            if let Some(d) = cat.describe(c).filter(|d| d.kind != "ladder") {
                tag = Some(Tag {
                    cls: c.to_string(),
                    name: Some(en.name.clone()),
                    d,
                    scope: Some(scope),
                    guid: en.guid.clone(),
                    links: en.links.clone(),
                    uid: None,
                    parent: None,
                });
            }
        }
        let ride = match (&en.attach, guid) {
            (Some(att), Some(g)) => Some(Ride {
                uid: (scope, g.to_lowercase()),
                parent: (scope, att.parent.clone()),
                helper: att.target.clone(),
            }),
            _ => None,
        };
        // a placed entity can give the screen a canvas its class does not have
        let own = en.ui_canvas.as_deref();
        let canvas = cat
            .zip(cls)
            .and_then(|(c, cl)| c.canvas_class(cl).or_else(|| own.map(|_| cl.to_string())))
            .map(|key| crate::bbcanvas::screen_key(key, own, en.ui_style.as_deref()));
        out.push(Instance {
            geometry: gname,
            matrix: m,
            mtl: en.mtl.clone(),
            pal: en.pal.clone(),
            wear: en.wear,
            ride,
            tag,
            canvas,
        });
        if let (Some(c), Some(it)) = (cls, items.and_then(|i| i.item_records())) {
            place_loadout(p4k, it, cat, c, &m, out, stats);
        }
    }
}

/// The kind of interaction (`interact::Desc`) of a door.
const DOOR_KIND: &str = "door";

/// The default-loadout items of an entity class, drawn where the game hangs them: the console of a hospital bed, the stools of a bar
/// table, the extinguisher of a cabinet.  The items are not entities of the container (the game spawns them when the entity streams
/// in), so they are placed on the helper nodes of the entity's model, in the entity's frame.  Items whose port has no node are left out.
fn place_loadout(
    p4k: &P4k,
    it: &crate::itemmaterials::ItemMaterials,
    cat: Option<&Catalog>,
    cls: &str,
    m: &[f64; 12],
    out: &mut Vec<Instance>,
    stats: &mut Stats,
) {
    if !stats.loadouts.contains_key(cls) {
        let mut unplaced = 0;
        let ships = Ships::new(it, p4k);
        let mut items = ships.loadout_items(cls, &mut unplaced, None, None);
        // a loadout named in a file of its own gives only its screens: its doors move, which is not followed here
        items.extend(ships.xml_loadout_items(cls, |item| {
            cat.is_some_and(|c| {
                c.canvas_class(item).is_some()
                    && c.describe(item).is_none_or(|d| d.kind != DOOR_KIND)
            })
        }));
        stats.loadouts.insert(cls.to_string(), Arc::new(items));
    }
    let items = stats.loadouts[cls].clone();
    if items.is_empty() {
        return;
    }
    stats.loadout_entities += 1;
    for x in items.iter() {
        let geometry = x.geo.replace('\\', "/").to_lowercase();
        if geometry.is_empty() || is_vis_hull(&geometry) {
            continue;
        }
        let flat = data_path(&geometry).replace("//", "/");
        let Some(found) = p4k
            .find_path(&flat, ".cgf")
            .or_else(|| p4k.find_path(&flat, ".cga"))
        else {
            continue;
        };
        if out.len() >= stats.max {
            stats.truncated = true;
            return;
        }
        let gname = found.name.to_string();
        stats
            .geo_cls
            .entry(gname.clone())
            .or_insert((x.cls.clone(), flat));
        // an item with a screen of its own (a bed's console) shows its canvas like any entity
        let canvas = cat.and_then(|c| c.canvas_class(&x.cls));
        out.push(Instance {
            geometry: gname,
            matrix: compose(m, &x.matrix),
            mtl: None,
            pal: None,
            wear: 0,
            ride: None,
            tag: None,
            canvas,
        });
        stats.loadout_drawn += 1;
    }
}

/// Everything `collect_instances` produced for one container.
pub struct Collected {
    pub instances: Vec<Instance>,
    pub stats: Stats,
}

/// Flatten `entry` (and its nested containers) with the page default of `max_instances`.  `only_soc`: show just that .soc file of the
/// container (see `socpak::read_entities`).
pub fn collect(
    p4k: &P4k,
    entry: &Entry,
    only_soc: Option<&str>,
    max_instances: usize,
    items: Option<&dyn ItemMaterialSource>,
) -> Collected {
    let mut out = vec![];
    let mut stats = Stats {
        max: max_instances,
        ..Default::default()
    };
    collect_instances(
        p4k,
        entry,
        &IDENT,
        0,
        &mut out,
        &mut stats,
        &HashSet::new(),
        only_soc,
        items,
    );
    Collected {
        instances: out,
        stats,
    }
}

/// Matrices per geometry, geometries in name order (the first half of `build_socpak_scene`).
pub fn group_by_geometry(instances: &[Instance]) -> BTreeMap<&str, Vec<[f64; 12]>> {
    let mut by: BTreeMap<&str, Vec<[f64; 12]>> = BTreeMap::new();
    for i in instances {
        by.entry(i.geometry.as_str()).or_default().push(i.matrix);
    }
    by
}

/// Knobs of [`build_socpak_scene`] (and their defaults).
#[derive(Debug, Clone)]
pub struct SceneOptions {
    pub with_render: bool,
    pub with_collision: bool,
    pub max_render_tris: usize,
    pub max_tex: usize,
    pub with_textures: bool,
    pub only_soc: Option<String>,
    pub max_instances: usize,
}

impl Default for SceneOptions {
    fn default() -> Self {
        SceneOptions {
            with_render: true,
            with_collision: true,
            max_render_tris: 60000,
            max_tex: 128,
            with_textures: true,
            only_soc: None,
            max_instances: MAX_INSTANCES,
        }
    }
}

/// The scene JSON of a container for the page / export: `{info, bbox, parts, geoms: [{name, mats}], materials, textures}`.  Each distinct
/// geometry file is built once (`builder::build_scene_named`, through one `MatRegistry`) and drawn once per entity by the viewer through
/// its list of 3x4 matrices.  A geometry that fails to build is reported in `info.errors` and skipped (one unreadable geometry must not
/// blank the scene); the error text is the Rust error's.
pub fn build_socpak_scene(
    p4k: &P4k,
    entry: &Entry,
    o: &SceneOptions,
    items: Option<&dyn ItemMaterialSource>,
) -> Value {
    let Collected {
        instances: out,
        stats,
    } = collect(p4k, entry, o.only_soc.as_deref(), o.max_instances, None); // stats carry no items here, only the registry
    let by_geom = group_by_geometry(&out);
    let mut registry = MatRegistry::with_options(p4k, o.max_tex, o.with_textures, false);
    registry.items = items;
    let src = GeoSource::with_overlay(p4k, &stats.overlay);
    let tail = |n: &str| n.rsplit('/').next().unwrap().to_string();
    let (mut parts, mut geoms, mut errors): (Vec<Value>, Vec<Value>, Vec<String>) =
        (vec![], vec![], stats.errors.clone());
    let (mut counts, mut render_tris): (BTreeMap<String, usize>, usize) = (BTreeMap::new(), 0);
    let (mut mn, mut mx) = ([1e30f64; 3], [-1e30f64; 3]);
    let opts = Options {
        with_render: o.with_render,
        with_collision: o.with_collision,
        max_render_tris: Some(o.max_render_tris),
        ..Options::default()
    };
    for (gname, mats) in &by_geom {
        let (info, gparts) = match build_scene_named(&src, gname, &opts, &mut registry) {
            Ok(x) => x,
            Err(ex) => {
                errors.push(format!("{}: {}", tail(gname), ex));
                continue;
            }
        };
        let (mut enc, bbox) = encode_parts(&gparts, false);
        let gi = geoms.len();
        for pt in enc.iter_mut() {
            pt["g"] = json!(gi);
        }
        parts.extend(enc);
        let n = mats.len();
        for (k, v) in &info.collision_counts {
            *counts.entry(k.clone()).or_insert(0) += v * n;
        }
        render_tris += info.render_tris.unwrap_or(0) * n;
        errors.extend(
            info.errors
                .iter()
                .take(2)
                .map(|e| format!("{}: {}", tail(gname), e)),
        );
        let f = |v: &Value| {
            v.as_array()
                .unwrap()
                .iter()
                .map(|x| x.as_f64().unwrap())
                .collect::<Vec<_>>()
        };
        let (lo, hi) = (f(&bbox[0]), f(&bbox[1]));
        for m in mats {
            for ci in 0..8 {
                let c = [
                    if ci & 1 == 0 { lo[0] } else { hi[0] },
                    if ci & 2 == 0 { lo[1] } else { hi[1] },
                    if ci & 4 == 0 { lo[2] } else { hi[2] },
                ];
                let w = p4k_formats::ivo::xform(m, c);
                for k in 0..3 {
                    mn[k] = mn[k].min(w[k]);
                    mx[k] = mx[k].max(w[k]);
                }
            }
        }
        geoms.push(json!({"name": gname, "mats": mats.iter().map(|m| m.iter().map(|v| rnd(*v, 6)).collect::<Vec<_>>()).collect::<Vec<_>>()}));
    }
    let bbox = if mn[0] > mx[0] {
        json!([[-1, -1, -1], [1, 1, 1]])
    } else {
        json!([mn, mx])
    };
    let mut notes = vec![
        format!("{} entities with geometry, {} distinct geometry files (each built once, instanced)", out.len(), by_geom.len()),
        format!("render meshes capped at {} tris per geometry, textures at {} px", o.max_render_tris, o.max_tex),
        "entity rotation read as w,x,y,z; Scale applied per axis; per-entity material overrides ignored".to_string(),
    ];
    if let Some(s) = &o.only_soc {
        notes.insert(
            0,
            format!(
                "showing only {} of this container (no .entxml entities, no nested containers)",
                s
            ),
        );
    }
    if stats.no_geometry > 0 {
        notes.push(no_geometry_note(&stats, 6));
    }
    if stats.missing_containers > 0 || stats.skipped_containers > 0 {
        notes.push(format!(
            "nested containers: {} not found in the archive, {} skipped (depth {} / cycle)",
            stats.missing_containers, stats.skipped_containers, MAX_CONTAINER_DEPTH
        ));
    }
    if !stats.missing_geometry.is_empty() {
        notes.push(missing_geometry_note(&stats, 3));
    }
    if stats.truncated {
        notes.push(format!(
            "truncated at {} instances (pass ?max=N to the URL for more)",
            stats.max
        ));
    }
    notes.extend(summarise(&stats.notes));
    notes.extend(registry.notes.iter().cloned());
    let info = json!({"asset": entry.name.as_ref(), "companion": null, "nodes": out.len(), "notes": notes, "errors": errors.iter().take(40).collect::<Vec<_>>(),
        "render_tris": render_tris, "collision_counts": counts, "instances": out.len()});
    let (materials, textures) = registry.export();
    json!({"info": info, "bbox": bbox, "parts": parts, "geoms": geoms, "materials": materials, "textures": textures})
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Real archive (skipped without `$P4K_PATH`): a walk that finds its containers read ahead records what a plain walk records.
    #[test]
    fn walk_after_prefetch_equals_the_plain_walk() {
        let Ok(path) = std::env::var("P4K_PATH") else {
            return;
        };
        let Ok(p4k) = P4k::open(&path) else { return };
        let (mut nested, mut classes) = (0, 0);
        for name in [
            "Data/ObjectContainers/EA/TheGoodDr/outpostlarge.socpak",
            "Data/ObjectContainers/PU/Wreckage/Space/spacewreck03.socpak",
        ] {
            let Some(entry) = p4k.get(name) else { continue };
            let mut ahead_n = 0;
            let mut run = |ahead: bool| {
                let mut stats = Stats::with_max(usize::MAX);
                if ahead {
                    prefetch_containers(&p4k, &[entry], None, &mut stats);
                    ahead_n = stats.pre.len();
                    classes += prefetched_classes(&stats).0.len();
                }
                let mut out = vec![];
                collect_instances(
                    &p4k,
                    entry,
                    &IDENT,
                    0,
                    &mut out,
                    &mut stats,
                    &HashSet::new(),
                    None,
                    None,
                );
                assert!(
                    !ahead || stats.pre.is_empty(),
                    "every container read ahead was used"
                );
                (
                    format!("{:?}", out),
                    stats.errors,
                    stats.notes,
                    stats.lights.len(),
                    stats.volumes.len(),
                    stats.decals.len(),
                    stats.palette_order,
                    stats.scopes,
                )
            };
            let (plain, ahead) = (run(false), run(true));
            assert!(plain.0.len() > 10_000, "{}", name);
            assert!(plain == ahead, "{}", name);
            nested += ahead_n - 1;
        }
        assert!(
            nested > 0 && classes > 0,
            "{} nested containers, {} classes among the samples",
            nested,
            classes
        );
    }

    /// Real archive (skipped without `$P4K_PATH`): a hospital bed carries its console in its default loadout, a plain prop carries nothing.
    #[test]
    fn an_entitys_default_loadout_is_placed_beside_it() {
        let Ok(path) = std::env::var("P4K_PATH") else {
            return;
        };
        let Ok(p4k) = P4k::open(&path) else { return };
        let items = crate::itemmaterials::ItemMaterials::load(&p4k).unwrap();
        let (mut out, mut stats) = (vec![], Stats::with_max(100));
        place_loadout(
            &p4k,
            &items,
            None,
            "bed_hospital_2_a",
            &IDENT,
            &mut out,
            &mut stats,
        );
        assert!(
            out.iter().any(|i| i.geometry.contains("console_medical")),
            "{:?}",
            out.iter().map(|i| &i.geometry).collect::<Vec<_>>()
        );
        assert_eq!(
            (stats.loadout_entities, stats.loadout_drawn),
            (1, out.len())
        );
        let before = out.len();
        place_loadout(
            &p4k,
            &items,
            None,
            "no_such_class_for_the_test",
            &IDENT,
            &mut out,
            &mut stats,
        );
        assert_eq!((out.len(), stats.loadout_entities), (before, 1));
    }

    #[test]
    fn data_prefix() {
        assert!(
            is_vis_hull("objects/planets/cave/rock01/ent/ent_001/ent_001_vis.cgf")
                && is_vis_hull("Data/Objects/X/Room_VIS.CGF")
        );
        assert!(
            !is_vis_hull("objects/planets/cave/rock01/ent/ent_001/ent_001.cgf")
                && !is_vis_hull("objects/a/visor.cgf")
                && !is_vis_hull("objects/a_vis/b.cgf")
        );
        assert_eq!(data_path("objects/a.cgf"), "data/objects/a.cgf");
        assert_eq!(data_path("data/objects/a.cgf"), "data/objects/a.cgf");
    }

    #[test]
    fn notes_summarise() {
        let n = vec!["b".to_string(), "a".to_string(), "b".to_string()];
        assert_eq!(summarise(&n), ["a", "b (x2)"]);
    }

    #[test]
    fn groups_sorted() {
        let mk = |g: &str| Instance {
            geometry: g.into(),
            matrix: IDENT,
            mtl: None,
            pal: None,
            wear: 0,
            ride: None,
            tag: None,
            canvas: None,
        };
        let v = vec![mk("b"), mk("a"), mk("b")];
        let g = group_by_geometry(&v);
        assert_eq!(g.keys().copied().collect::<Vec<_>>(), ["a", "b"]);
        assert_eq!(g["b"].len(), 2);
    }
}

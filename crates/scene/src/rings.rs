//! The asteroid belts and rings a star system's files place, read from the archive for a viewer to draw from afar.
//!
//! The system's container (`<system>system.socpak`) lists a child container with its position for every body and belt. A child container
//! holds a ring in one of two ways (EMPIRICAL, the three systems of the archive looked at): brushes whose geometry is a ring mesh of the
//! game's own (its picture for seeing the ring from far, placed in the container's frame in metres), or only an `AsteroidRing` entity whose
//! component gives the inner and outer radius and the depth. Where there are brushes they are what is given. The single rocks of a ring are
//! made by the engine from a seed and are not in the files.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex, OnceLock};

use p4k::P4k;
use p4k_formats::socpak::{read_render_nodes, soc_chunks, SocZip, RENDER_NODE_CHUNK};
use p4k_formats::{cryxml, plainxml};

use crate::skybox::SkyNode;

const SYSTEM_FOLDER: &str = "data/objectcontainers/pu/system/";
const SYSTEM_SUFFIX: &str = "system.socpak";
const CONTAINER_EXTENSION: &str = ".socpak";
const ENTITY_EXTENSION: &str = ".entxml";
const BODY_EXTENSIONS: [&str; 2] = [".soc", ".ale"];
const STATIC_ENTITIES_MAGIC: &[u8] = b"CryXmlB";
/// What the path of a ring mesh holds (the name of the game's ring entities, as a folder and a file name).
const RING_GEOMETRY: &str = "asteroid_ring";
const ATTR_POSITION: &str = "Pos";
const ATTR_CONTAINER: &str = "objectContainer";
const ATTR_TYPE: &str = "__type";
const RING_COMPONENT: &str = "SAsteroidRingComponentParams";
const ATTR_INNER: &str = "innerRadiusKm";
const ATTR_OUTER: &str = "outerRadiusKm";
const ATTR_DEPTH: &str = "depthKm";
const METRES_PER_KM: f64 = 1000.0;

/// A ring given only by its measures, metres.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Band {
    pub inner_m: f64,
    pub outer_m: f64,
    /// The thickness.
    pub depth_m: f64,
}

/// The rings of one child container of a system.
#[derive(Debug, Clone, PartialEq)]
pub struct Ring {
    /// The container's path as the system names it, lower case, forward slashes.
    pub container: String,
    /// Where the system's file places it (`Pos`), metres. A system may turn this frame against the one positions are told in, so only the
    /// origin (a belt around the star) can be taken from it as it is.
    pub position: [f64; 3],
    /// The ring meshes' brushes, placed in the container's frame.
    pub brushes: Vec<SkyNode>,
    /// The measures, when the container has no brush to draw.
    pub band: Option<Band>,
}

fn parse_xml(data: &[u8]) -> Option<cryxml::Element> {
    if cryxml::is_cryxmlb(data) {
        cryxml::parse(data).ok()
    } else {
        plainxml::parse(data).ok()
    }
}

fn triple(text: &str) -> Option<[f64; 3]> {
    let mut it = text.split(',').map(|v| v.trim().parse::<f64>().ok().filter(|n| n.is_finite()));
    let v = [it.next()??, it.next()??, it.next()??];
    it.next().is_none().then_some(v)
}

/// The first element of the tree (the root included) that `find` gives something for.
fn first<'a, T>(e: &'a cryxml::Element, find: &dyn Fn(&'a cryxml::Element) -> Option<T>) -> Option<T> {
    find(e).or_else(|| e.children.iter().find_map(|c| first(c, find)))
}

/// The container a system entity loads and where it puts it.
fn child_of(entity: &cryxml::Element) -> Option<(String, [f64; 3])> {
    let container = first(entity, &|e| e.get(ATTR_CONTAINER))?.replace('\\', "/").to_lowercase();
    let position = entity.get(ATTR_POSITION).and_then(triple).unwrap_or_default();
    container.ends_with(CONTAINER_EXTENSION).then_some((container, position))
}

/// The measures of the ring entity of a tree, when it has one with a sound radius.
fn band_of(root: &cryxml::Element) -> Option<Band> {
    let params = first(root, &|e| (e.get(ATTR_TYPE) == Some(RING_COMPONENT)).then_some(e))?;
    let metres = |name: &str| params.get(name).and_then(|v| v.parse::<f64>().ok()).filter(|v| v.is_finite() && *v >= 0.0).map(|v| v * METRES_PER_KM);
    let (inner_m, outer_m) = (metres(ATTR_INNER)?, metres(ATTR_OUTER)?);
    (outer_m > inner_m).then(|| Band { inner_m, outer_m, depth_m: metres(ATTR_DEPTH).unwrap_or(0.0) })
}

/// The brushes and the measures of one container.
fn contents(data: &[u8]) -> Option<(Vec<SkyNode>, Option<Band>)> {
    let zip = SocZip::open(data).ok()?;
    let members: Vec<String> = zip.namelist().filter(|n| BODY_EXTENSIONS.iter().any(|x| n.to_lowercase().ends_with(x))).map(String::from).collect();
    let (mut brushes, mut band) = (Vec::new(), None);
    for member in members {
        let Ok(d) = zip.read(&member) else { continue };
        for chunk in soc_chunks(&d).unwrap_or_default().iter().filter(|c| c.ctype == RENDER_NODE_CHUNK) {
            for e in read_render_nodes(chunk.data).0 {
                if let Some(geometry) = e.geometry.filter(|g| g.to_lowercase().contains(RING_GEOMETRY)) {
                    brushes.push(SkyNode { geometry, matrix: e.matrix, material: e.mtl.unwrap_or_default(), name: e.name });
                }
            }
        }
        if band.is_none() {
            let entities = d.windows(STATIC_ENTITIES_MAGIC.len()).position(|w| w == STATIC_ENTITIES_MAGIC).and_then(|at| cryxml::parse(&d[at..]).ok());
            band = entities.as_ref().and_then(band_of);
        }
    }
    Some((brushes, band))
}

/// The child containers of `system`'s container, each once, at the first place that names it.
fn children(p4k: &P4k, system: &str) -> Result<BTreeMap<String, [f64; 3]>, String> {
    let dir = format!("{SYSTEM_FOLDER}{system}/{system}{SYSTEM_SUFFIX}");
    let entry = p4k.find(&dir, &[CONTAINER_EXTENSION]).next().ok_or_else(|| format!("no system container for {system}"))?;
    let data = p4k.read(entry).map_err(|e| e.to_string())?;
    let zip = SocZip::open(&data).map_err(|e| e.to_string())?;
    let members: Vec<String> = zip.namelist().filter(|n| n.to_lowercase().ends_with(ENTITY_EXTENSION)).map(String::from).collect();
    let mut out = BTreeMap::new();
    for member in members {
        let Some(root) = zip.read(&member).ok().and_then(|d| parse_xml(&d)) else { continue };
        if let Some((container, position)) = child_of(&root) {
            out.entry(container).or_insert(position);
        }
    }
    Ok(out)
}

/// The belts and rings of `system` (the lower case key, `stanton`), by container. Kept after the first read (it opens every child
/// container of the system once).
pub fn rings(p4k: &P4k, system: &str) -> Result<Arc<Vec<Ring>>, String> {
    static CACHE: OnceLock<Mutex<HashMap<String, Arc<Vec<Ring>>>>> = OnceLock::new();
    let cache = CACHE.get_or_init(Default::default);
    // one reader at a time: two asking together would both open every container
    let mut cache = cache.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(v) = cache.get(system) {
        return Ok(v.clone());
    }
    let mut out = Vec::new();
    for (container, position) in children(p4k, system)? {
        let Some((brushes, band)) = p4k.find_path(&container, CONTAINER_EXTENSION).and_then(|e| p4k.read(e).ok()).and_then(|d| contents(&d)) else {
            continue;
        };
        let band = band.filter(|_| brushes.is_empty());
        if !brushes.is_empty() || band.is_some() {
            out.push(Ring { container, position, brushes, band });
        }
    }
    let out = Arc::new(out);
    cache.insert(system.to_owned(), out.clone());
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn xml(text: &str) -> cryxml::Element {
        plainxml::parse(text.as_bytes()).unwrap()
    }

    #[test]
    fn a_system_entity_names_its_container_and_place() {
        let e = xml(r#"<Entity Pos="1,-2,3"><Properties><C objectContainer="ObjectContainers\A\B.socpak"/></Properties></Entity>"#);
        assert_eq!(child_of(&e), Some(("objectcontainers/a/b.socpak".to_owned(), [1.0, -2.0, 3.0])));
        assert_eq!(child_of(&xml(r#"<Entity Pos="1,2,3"/>"#)), None);
        assert_eq!(child_of(&xml(r#"<Entity Pos="1,2"><C objectContainer="a.socpak"/></Entity>"#)).unwrap().1, [0.0; 3]);
    }

    #[test]
    fn a_ring_entity_gives_its_measures_in_metres() {
        let ring = |inner: &str, outer: &str| xml(&format!(r#"<Entities><Entity><F __type="SAsteroidRingComponentParams" innerRadiusKm="{inner}" outerRadiusKm="{outer}" depthKm="2"/></Entity></Entities>"#));
        assert_eq!(band_of(&ring("10", "30")), Some(Band { inner_m: 10_000.0, outer_m: 30_000.0, depth_m: 2_000.0 }));
        assert_eq!(band_of(&ring("30", "10")), None);
        assert_eq!(band_of(&ring("x", "10")), None);
        assert_eq!(band_of(&ring("NaN", "10")), None);
        assert_eq!(band_of(&xml(r#"<Entities><Entity><F __type="Other" innerRadiusKm="1" outerRadiusKm="2"/></Entity></Entities>"#)), None);
    }

    /// Real archive: every ring found has something to draw. Skips without the archive.
    #[test]
    fn real_archive_rings_have_something_to_draw() {
        let Ok(path) = std::env::var("P4K_PATH") else {
            return;
        };
        let Ok(p4k) = P4k::open(std::path::Path::new(&path)) else {
            return;
        };
        let Ok(found) = rings(&p4k, "stanton") else {
            return;
        };
        assert!(!found.is_empty());
        assert!(found.iter().all(|r| !r.brushes.is_empty() || r.band.is_some()));
    }
}

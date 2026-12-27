//! The volumetric gas clouds a star system's containers place, read from the archive for a viewer to draw.
//!
//! The system's container lists its child containers with where they are. A child, or a child of it with `cloud` in its name,
//! holds entities with a gas cloud component: the voxel file (named as `.vdb`, stored as `.cigvoxel`), the placement with its
//! scale, and the lighting colours. A lighting value the entity does not give is left out here.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, OnceLock};

use p4k::P4k;
use p4k_formats::cryxml::{self, Element};
use p4k_formats::socpak::{
    compose, container_key, quat_scale_pos_matrix, read_entities, SocZip, IDENT,
};

const SYSTEM_FOLDER: &str = "data/objectcontainers/pu/system/";
const SYSTEM_SUFFIX: &str = "system.socpak";
const CONTAINER_EXTENSION: &str = ".socpak";
const ENTITY_EXTENSION: &str = ".entxml";
const BODY_EXTENSION: &str = ".soc";
const ENTITIES_MAGIC: &[u8] = b"CryXmlB";
const VOXEL_EXTENSION: &str = ".cigvoxel";
const COMPONENT: &str = "EntityComponentGasCloudVDB";
const DATA_TAG: &str = "data";
const LIGHTING_TAG: &str = "lighting";
const ALBEDO_TAG: &str = "albedo";
const LEAK_TAG: &str = "lightLeakColor";
const NESTED_NAME: &str = "cloud";
/// How deep containers with `cloud` in their names are followed below the system's children.
const NESTED_DEPTH: usize = 3;

/// One gas cloud of a system.
#[derive(Debug, Clone, PartialEq)]
pub struct Cloud {
    /// The system's child container that holds it, as the system names it, lower case, forward slashes.
    pub container: String,
    /// Row-major 3 x 4: where the system places that container (metres) and how it turns it.
    pub placement: [f64; 12],
    /// Row-major 3 x 4: the voxel file's local units to the container's metres.
    pub matrix: [f64; 12],
    /// The voxel file's archive path, lower case.
    pub file: String,
    /// sRGB.
    pub albedo: Option<[u8; 3]>,
    pub leak: Option<[u8; 3]>,
    pub leak_scale: Option<f64>,
    pub density: Option<f64>,
}

fn floats<const N: usize>(e: &Element, name: &str, default: [f64; N]) -> [f64; N] {
    let Some(text) = e.get(name) else {
        return default;
    };
    let mut it = text
        .split(',')
        .map(|v| v.trim().parse::<f64>().ok().filter(|n| n.is_finite()));
    let mut out = default;
    for v in &mut out {
        let Some(Some(n)) = it.next() else {
            return default;
        };
        *v = n;
    }
    out
}

fn find<'a>(e: &'a Element, tag: &str) -> Option<&'a Element> {
    e.children
        .iter()
        .find(|c| c.tag == tag)
        .or_else(|| e.children.iter().find_map(|c| find(c, tag)))
}

fn number(e: &Element, name: &str) -> Option<f64> {
    e.get(name)?.parse().ok().filter(|v: &f64| v.is_finite())
}

fn colour(e: &Element) -> Option<[u8; 3]> {
    Some([
        e.get("r")?.parse().ok()?,
        e.get("g")?.parse().ok()?,
        e.get("b")?.parse().ok()?,
    ])
}

/// The `<data>` of the entity's gas cloud component, with the component: an entity has other elements of that name (its render
/// settings) that hold no data.
fn component_of(e: &Element) -> Option<(&Element, &Element)> {
    let own = (e.tag == COMPONENT)
        .then(|| find(e, DATA_TAG).map(|d| (e, d)))
        .flatten();
    own.or_else(|| e.children.iter().find_map(component_of))
}

/// The archive path of a cloud's voxel file from the name its component gives.
fn voxel_path(file: &str) -> Option<String> {
    let file = file.replace('\\', "/").to_lowercase();
    let (stem, _) = file.rsplit_once('.')?;
    Some(format!(
        "data/{}{VOXEL_EXTENSION}",
        stem.trim_start_matches("data/")
    ))
}

/// The cloud of one `<Entity>`, placed by `parent`.
fn cloud_of(
    entity: &Element,
    parent: &[f64; 12],
    container: &str,
    placement: &[f64; 12],
) -> Option<Cloud> {
    let (component, data) = component_of(entity)?;
    let file = voxel_path(data.get("file")?)?;
    let local = quat_scale_pos_matrix(
        floats(entity, "Rotate", [1.0, 0.0, 0.0, 0.0]),
        floats(entity, "Scale", [1.0; 3]),
        floats(entity, "Pos", [0.0; 3]),
    );
    let lighting = find(component, LIGHTING_TAG);
    Some(Cloud {
        container: container.to_owned(),
        placement: *placement,
        matrix: compose(parent, &local),
        file,
        albedo: lighting.and_then(|l| find(l, ALBEDO_TAG)).and_then(colour),
        leak: lighting.and_then(|l| find(l, LEAK_TAG)).and_then(colour),
        leak_scale: lighting.and_then(|l| number(l, "lightLeakScale")),
        density: lighting.and_then(|l| number(l, "density")),
    })
}

fn entities<'a>(e: &'a Element, out: &mut Vec<&'a Element>) {
    if e.tag == "Entity" {
        out.push(e);
        return;
    }
    for c in &e.children {
        entities(c, out);
    }
}

/// The `<Entities>` documents of a container: its `.soc` files' embedded ones and its entity files.
fn documents(data: &[u8]) -> Vec<Element> {
    let Ok(zip) = SocZip::open(data) else {
        return Vec::new();
    };
    let names: Vec<String> = zip.namelist().map(str::to_owned).collect();
    let mut out = Vec::new();
    for name in names {
        let low = name.to_lowercase();
        if !(low.ends_with(BODY_EXTENSION) || low.ends_with(ENTITY_EXTENSION)) {
            continue;
        }
        let Ok(d) = zip.read(&name) else { continue };
        let Some(at) = d
            .windows(ENTITIES_MAGIC.len())
            .position(|w| w == ENTITIES_MAGIC)
        else {
            continue;
        };
        out.extend(cryxml::parse(&d[at..]).ok());
    }
    out
}

struct Walk<'a> {
    p4k: &'a P4k,
    container: String,
    placement: [f64; 12],
    out: Vec<Cloud>,
}

impl Walk<'_> {
    fn visit(&mut self, path: &str, frame: [f64; 12], depth: usize, seen: &mut HashSet<String>) {
        if !seen.insert(path.to_owned()) {
            return;
        }
        let Some(data) = self
            .p4k
            .find_path(path, CONTAINER_EXTENSION)
            .and_then(|e| self.p4k.read(e).ok())
        else {
            return;
        };
        for doc in documents(&data) {
            let mut list = Vec::new();
            entities(&doc, &mut list);
            self.out.extend(
                list.iter()
                    .filter_map(|e| cloud_of(e, &frame, &self.container, &self.placement)),
            );
        }
        if depth < NESTED_DEPTH {
            let Ok((children, _)) = read_entities(&data, None, None) else {
                return;
            };
            for child in children {
                let Some(nested) = child.container.as_deref().map(container_key) else {
                    continue;
                };
                if nested
                    .rsplit('/')
                    .next()
                    .is_some_and(|n| n.contains(NESTED_NAME))
                {
                    // a container placed twice is two clouds
                    self.visit(
                        &nested,
                        compose(&frame, &child.matrix),
                        depth + 1,
                        &mut seen.clone(),
                    );
                }
            }
        }
        seen.remove(path);
    }
}

/// The system's child containers, each with its placement: from its entities and from the children its metadata declares.
fn children(p4k: &P4k, system: &str) -> Result<Vec<(String, [f64; 12])>, String> {
    let dir = format!("{SYSTEM_FOLDER}{system}/{system}{SYSTEM_SUFFIX}");
    let entry = p4k
        .find(&dir, &[CONTAINER_EXTENSION])
        .next()
        .ok_or_else(|| format!("no system container for {system}"))?;
    let data = p4k.read(entry).map_err(|e| e.to_string())?;
    let (entities, _) = read_entities(&data, None, None).map_err(|e| e.to_string())?;
    Ok(entities
        .into_iter()
        .filter_map(|e| Some((container_key(&e.container?), e.matrix)))
        .filter(|(c, _)| c.ends_with(CONTAINER_EXTENSION))
        .collect())
}

/// The gas clouds of `system` (the lower case key, `stanton`). Kept after the first read (it opens every child container).
pub fn clouds(p4k: &P4k, system: &str) -> Result<Arc<Vec<Cloud>>, String> {
    static CACHE: OnceLock<Mutex<HashMap<String, Arc<Vec<Cloud>>>>> = OnceLock::new();
    let cache = CACHE.get_or_init(Default::default);
    // one reader at a time: two asking together would both open every container
    let mut cache = cache.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(v) = cache.get(system) {
        return Ok(v.clone());
    }
    let mut walk = Walk {
        p4k,
        container: String::new(),
        placement: IDENT,
        out: Vec::new(),
    };
    for (container, placement) in children(p4k, system)? {
        walk.container.clone_from(&container);
        walk.placement = placement;
        walk.visit(&container, IDENT, 0, &mut HashSet::new());
    }
    let out = Arc::new(walk.out);
    cache.insert(system.to_owned(), out.clone());
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use p4k_formats::plainxml;

    #[test]
    fn a_cloud_entity_gives_its_file_place_and_colours() {
        let e = plainxml::parse(
            br#"<Entity Pos="10,0,0" Rotate="1,0,0,0" Scale="2,2,2"><EntityComponentGasCloudVDB ViewDistRatio="3"/><P><EntityComponentGasCloudVDB><data file="Objects\x\Some_Cloud.vdb"/>
            <lighting density="0.5" lightLeakScale="x"><albedo r="1" g="2" b="3"/></lighting></EntityComponentGasCloudVDB></P></Entity>"#,
        )
        .unwrap();
        let parent = quat_scale_pos_matrix([1.0, 0.0, 0.0, 0.0], [1.0; 3], [0.0, 5.0, 0.0]);
        let c = cloud_of(&e, &parent, "a.socpak", &IDENT).unwrap();
        assert_eq!(c.file, "data/objects/x/some_cloud.cigvoxel");
        assert_eq!(
            (c.albedo, c.leak, c.leak_scale, c.density),
            (Some([1, 2, 3]), None, None, Some(0.5))
        );
        assert_eq!((c.matrix[0], c.matrix[3], c.matrix[7]), (2.0, 10.0, 5.0));
        assert_eq!(
            cloud_of(
                &plainxml::parse(br#"<Entity/>"#).unwrap(),
                &parent,
                "a",
                &IDENT
            ),
            None
        );
    }

    /// Real archive: the clouds found name voxel files that read. Skips without the archive.
    #[test]
    fn real_archive_clouds_have_voxels() {
        let Ok(path) = std::env::var("P4K_PATH") else {
            return;
        };
        let Ok(p4k) = P4k::open(std::path::Path::new(&path)) else {
            return;
        };
        let Ok(found) = clouds(&p4k, "stanton") else {
            return;
        };
        assert!(!found.is_empty());
        for system in ["stanton", "pyro", "nyx"] {
            let found = clouds(&p4k, system).unwrap();
            let mut files: Vec<&str> = found.iter().map(|c| c.file.as_str()).collect();
            files.sort_unstable();
            files.dedup();
            eprintln!(
                "{system}: {} clouds, {} files, {} without albedo",
                found.len(),
                files.len(),
                found.iter().filter(|c| c.albedo.is_none()).count()
            );
            for f in files {
                let Some(data) = p4k
                    .find_path(f, VOXEL_EXTENSION)
                    .and_then(|e| p4k.read(e).ok())
                else {
                    eprintln!("  no file {f}");
                    continue;
                };
                let grid = p4k_formats::cigvoxel::Voxels::parse(&data)
                    .unwrap()
                    .resample(128);
                let mut s: Vec<u8> = grid.samples.iter().copied().filter(|v| *v > 0).collect();
                s.sort_unstable();
                eprintln!(
                    "  {f}: {:?} peak {} filled {:.2} median {}",
                    grid.dims,
                    grid.peak,
                    s.len() as f64 / grid.samples.len() as f64,
                    s.get(s.len() / 2).copied().unwrap_or(0)
                );
            }
        }
    }
}

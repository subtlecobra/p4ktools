//! Ship liveries (paints): which tint palette and material a ship wears, as the zone compile needs
//! it (`resolve`, `class_palette`, `liveries` without the localised names).
//!
//! Layout (EMPIRICAL on the live archive, 1,147 ship records and 1,132 `Paint_*` item records): a ship's `SGeometryResourceParams` has a
//! main geometry node and `SubGeometry` nodes, each with a material and a tint palette; a `Paint_*` item's class name and tags identify the
//! sub-node it selects; the default loadout names the paint in `hardpoint_paint`.  A sub-node's missing value falls back to the main node's
//! (INFERRED).
//!
//! Some records (ORIG 300 series, Hermes, PTV, many thrusters, turrets and doors) name their paints in a second list instead:
//! `SGeometryResourceParams.Material.materialVariants`, nodes of the same tags / material / palette.
//!
//! A node is picked by *model tags*: an item's own `SCItemWeaponComponentParams.geometryTags` (a weapon sold in another colour is
//! a class with the same nodes and that tag, `Mr01`), and, where the record says `inheritModelTagFromHost`, those of what carries it
//! (a ship hands the tags of its paint to its parts).

use std::collections::HashMap;

use p4k_formats::dcb::{Value as Dv, NULL_PTR};

use crate::itemmaterials::ItemMaterials;

/// The item types whose colour classes may name their node only by their own name.
const NAMED_TYPES: [&str; 2] = ["WeaponPersonal", "WeaponAttachment"];
/// The start of the item types of what a person wears.
const WORN_TYPE_PREFIX: &str = "Char_";
const PAINT_PREFIX: &str = "EntityClassDefinition.Paint_";

#[derive(Debug, Clone, Default, PartialEq)]
pub struct PaintNode {
    pub tags: Vec<String>,
    pub material: Option<String>,
    pub palette: Option<String>,
    /// the model file of a geometry node, "" for a material variant
    pub model: String,
}

#[derive(Debug, Clone, Default)]
pub struct ShipNodes {
    pub main: PaintNode,
    pub subs: Vec<PaintNode>,
    pub variants: Vec<PaintNode>,
    /// the item's own model tags
    pub own_tags: Vec<String>,
    /// whether the tags of what carries the item apply to it too
    pub inherits: bool,
    /// `(material, palette)` of the node the class name ends in, only where the main node says none (see [`named_by_class`])
    pub named: (Option<String>, Option<String>),
    /// `(material, palette)` of the component's own `Material` block, of worn and held items (see [`ship_nodes`])
    pub block: (Option<String>, Option<String>),
}

impl ShipNodes {
    /// The model of the node the item's own tags pick, where it is another than the main node's: a weapon sold as an edition with
    /// a mesh of its own. Only the item's own tags say so; a tag handed down by what carries it never changes a model.
    pub fn own_model(&self) -> Option<&str> {
        let node = self.own_tags.iter().find_map(|w| self.subs.iter().find(|n| n.tags.iter().any(|t| t.eq_ignore_ascii_case(w))))?;
        Some(node.model.as_str()).filter(|m| !m.is_empty() && !m.eq_ignore_ascii_case(&self.main.model))
    }

    /// What the nodes picked by the item's own tags, and `host`'s where it takes them, change: `(material, palette)`, each `None`
    /// where they say nothing.
    pub fn tagged(&self, host: &[String]) -> (Option<String>, Option<String>) {
        let host = if self.inherits { host } else { &[] };
        // tag by tag, so that the first tag that names a node wins: the item's own, then the host's nearest
        let pick = |nodes: &'_ [PaintNode]| {
            self.own_tags.iter().chain(host).find_map(|w| {
                nodes.iter().position(|n| {
                    n.tags.iter().any(|t| t.eq_ignore_ascii_case(w))
                        // another model (a wreck, a carried crate) is no paint
                        && (n.model.is_empty()
                            || n.model.eq_ignore_ascii_case(&self.main.model)
                            || self.own_model().is_some_and(|m| n.model.eq_ignore_ascii_case(m)))
                })
            })
        };
        let found = [
            pick(&self.subs).map(|i| &self.subs[i]),
            pick(&self.variants).map(|i| &self.variants[i]),
        ];
        (
            found.iter().flatten().find_map(|n| n.material.clone()).or_else(|| self.named.0.clone()).or_else(|| self.block.0.clone()),
            found.iter().flatten().find_map(|n| n.palette.clone()).or_else(|| self.named.1.clone()).or_else(|| self.block.1.clone()),
        )
    }
}

/// Some colour classes of a weapon or an attachment (`<base>_sunset01`) have no `geometryTags` and a main node that names no material or no
/// palette of its own, while their record lists the node of their colour. INFERRED: the node tagged with what the class name ends in gives
/// what the main node does not say.
pub fn named_by_class(cls: &str, main: &PaintNode, nodes: &[PaintNode]) -> (Option<String>, Option<String>) {
    let cls = cls.to_ascii_lowercase();
    let node = nodes.iter().find(|n| {
        (n.model.is_empty() || n.model.eq_ignore_ascii_case(&main.model))
            && n.tags.iter().any(|t| cls.strip_suffix(&t.to_ascii_lowercase()).is_some_and(|rest| rest.ends_with('_')))
    });
    let gap = |own: &Option<String>, of: fn(&PaintNode) -> &Option<String>| node.filter(|_| own.is_none()).and_then(|n| of(n).clone());
    (gap(&main.material, |n| &n.material), gap(&main.palette, |n| &n.palette))
}

#[derive(Debug, Clone, PartialEq)]
pub struct Livery {
    pub id: String,
    pub tag: String,
    pub material: Option<String>,
    pub palette: Option<String>,
    pub default: bool,
    /// the model tags the paint gives the ship's parts (lower case)
    pub model_tags: Vec<String>,
    /// the display name: the localised one when a `localise` callback is given and does not return a placeholder, else the fallback
    pub name: String,
    /// set by `annotate`: comparable material path ("" = the hull's own material or none)
    pub mkey: Option<String>,
}

impl Livery {
    pub fn to_json(&self) -> serde_json::Value {
        let mut v = serde_json::json!({"id": self.id, "name": self.name, "tag": self.tag, "material": self.material, "palette": self.palette, "default": self.default});
        if let Some(k) = &self.mkey {
            v["mkey"] = serde_json::json!(k);
        }
        v
    }
}

/// `Paint_*` items: `{lower-case key: paint class}` and `{class: (localisation key of the name, RequiredTags)}`.
#[derive(Debug, Default)]
pub struct PaintItems {
    pub keys: HashMap<String, String>,
    pub info: HashMap<String, (Option<String>, String)>,
    /// {class: its tags without a leading '@', lower case}
    pub tags: HashMap<String, Vec<String>>,
}

fn ref_class(items: &ItemMaterials, r: Option<&Dv>) -> Option<String> {
    if let Some(Dv::Ref(n, g)) = r {
        if *n != NULL_PTR {
            let i = items.guid_record(g)?;
            return items
                .datacore()?
                .record_name(i)
                .ok()
                .map(|n| n.into_owned());
        }
    }
    None
}

/// Key `ItemMaterials::palette` understands for a `TintPaletteRef`, or None when unset or not a TintPaletteTree.
pub fn palette_key(items: &ItemMaterials, palette: Option<&Dv>) -> Option<String> {
    let p = match palette {
        Some(o @ Dv::Obj(_)) => o,
        _ => return None,
    };
    let root = p.get("RootRecord");
    let name = ref_class(items, root)?;
    if !name.starts_with("TintPaletteTree.") {
        return None;
    }
    let Some(Dv::Ref(_, g)) = root else {
        return None;
    };
    let i = items.guid_record(g)?;
    let mut key = items.palette_key_of_record(i)?;
    if let Some(cp) = p
        .get("ChildPath")
        .and_then(Dv::as_str)
        .filter(|c| !c.is_empty())
    {
        key = format!("{}|{}", key, cp.to_lowercase());
    }
    Some(key)
}

fn words(tags: Option<&Dv>) -> Vec<String> {
    tags.and_then(Dv::as_str)
        .unwrap_or("")
        .split_whitespace()
        .map(str::to_owned)
        .collect()
}

fn path_of(resource: Option<&Dv>) -> String {
    resource
        .and_then(|r| r.get("path"))
        .and_then(Dv::as_str)
        .unwrap_or("")
        .replace('\\', "/")
}

/// A node from its tags and the object holding its material and palette.
fn paint_node(items: &ItemMaterials, tags: Option<&Dv>, look: Option<&Dv>, model: String) -> PaintNode {
    let mtl = path_of(look.and_then(|g| g.get("Material")));
    PaintNode {
        tags: words(tags),
        material: (!mtl.is_empty()).then_some(mtl),
        palette: palette_key(items, look.and_then(|g| g.get("Palette"))),
        model,
    }
}

fn node_of(items: &ItemMaterials, n: &Dv) -> PaintNode {
    let g = n.get("Geometry");
    let model = path_of(g.and_then(|g| g.get("Geometry")));
    paint_node(items, n.get("Tags"), g, model)
}

/// Main node, sub-nodes and material variants of the `SGeometryResourceParams` of an entity class (the ship, or any item), None
/// when it has none.
///
/// A worn or held item may say its material and palette in the component's own `Material` block as well as, or instead of, on
/// its geometry nodes, and the block then wins over the main node: backpack and helmet colours that share one node differ only
/// there (EMPIRICAL). A node picked by a model tag still wins over the block. Ships are read by their nodes alone.
pub fn ship_nodes(items: &ItemMaterials, cls: &str) -> Option<ShipNodes> {
    let d = items.datacore()?;
    if cls.is_empty() {
        return None;
    }
    let ids = d
        .record_index()
        .get(&format!("EntityClassDefinition.{}", cls))?;
    // only these components are decoded (`Dcb::record_components`), not the whole record
    let comps = d
        .record_components(
            &d.record(ids[0]).ok()?,
            &["SGeometryResourceParams", "SCItemWeaponComponentParams", "SAttachableComponentParams"],
            12,
        )
        .ok()?;
    let of = |name: &str| comps.iter().find(|c| matches!(c, Dv::Obj(o) if o.struct_name == name));
    let c = of("SGeometryResourceParams")?; // the first geometry component decides
    let top = c.get("Geometry").filter(|t| !matches!(t, Dv::Null))?;
    let list = |l: Option<&Dv>| match l {
        Some(Dv::List(l)) => l.clone(),
        _ => vec![],
    };
    let mut main = node_of(items, top);
    let kind = of("SAttachableComponentParams").and_then(|a| a.get("AttachDef")).and_then(|a| a.get("Type")).and_then(Dv::as_str);
    let item = kind.is_some_and(|k| NAMED_TYPES.contains(&k) || k.starts_with(WORN_TYPE_PREFIX));
    let block = if item { paint_node(items, None, c.get("Material"), String::new()) } else { PaintNode::default() };
    main.material = block.material.clone().or(main.material);
    main.palette = block.palette.clone().or(main.palette);
    let block = (block.material, block.palette);
    let subs: Vec<PaintNode> = list(top.get("SubGeometry")).iter().map(|s| node_of(items, s)).collect();
    let own_tags = words(of("SCItemWeaponComponentParams").and_then(|w| w.get("geometryTags")));
    let named = if own_tags.is_empty() && kind.is_some_and(|k| NAMED_TYPES.contains(&k)) { named_by_class(cls, &main, &subs) } else { (None, None) };
    Some(ShipNodes {
        main,
        subs,
        variants: list(c.get("Material").and_then(|m| m.get("materialVariants")))
            .iter()
            .map(|v| paint_node(items, v.get("Tags"), Some(v), String::new()))
            .collect(),
        own_tags,
        inherits: matches!(c.get("inheritModelTagFromHost"), Some(Dv::Bool(true))),
        named,
        block,
    })
}

/// The material override and palette of an item carried by something with the model tags `host`: the tagged node's, else no
/// material and the palette of its main node.
pub fn class_look(items: &ItemMaterials, cls: &str, host: &[String]) -> (Option<String>, Option<String>) {
    let Some(nodes) = ship_nodes(items, cls) else {
        return (None, None);
    };
    let (material, palette) = nodes.tagged(host);
    (material, palette.or(nodes.main.palette))
}

/// Every `Paint_*` item: `{lower-case key: paint class}` (the class name and each of its tags without a leading '@'; first wins) and
/// `{class: (name key, requires)}`.
pub fn paint_items(items: &ItemMaterials) -> PaintItems {
    let mut out = PaintItems::default();
    let Some(d) = items.datacore() else {
        return out;
    };
    let mut recs: Vec<(&String, &Vec<usize>)> = d
        .record_index()
        .iter()
        .filter(|(k, _)| k.starts_with(PAINT_PREFIX))
        .collect();
    recs.sort_by_key(|(_, ids)| ids[0]);
    for (rec, ids) in recs {
        let cls = &rec["EntityClassDefinition.".len()..];
        // only the attachable component of each paint record is decoded (`Dcb::record_components`): this runs for every ship spec
        let Some(comps) = d.record(ids[0]).ok().and_then(|r| {
            d.record_components(&r, &["SAttachableComponentParams"], 4)
                .ok()
        }) else {
            continue;
        };
        let a = comps.first().and_then(|a| a.get("AttachDef"));
        if a.and_then(|a| a.get("Type")).and_then(Dv::as_str) != Some("Paints") {
            continue;
        }
        let tags = a
            .and_then(|a| a.get("Tags"))
            .and_then(Dv::as_str)
            .unwrap_or("");
        for k in std::iter::once(cls).chain(tags.split_whitespace()) {
            out.keys
                .entry(k.trim_start_matches('@').to_lowercase())
                .or_insert_with(|| cls.to_string());
        }
        out.tags.insert(
            cls.to_string(),
            tags.split_whitespace()
                .map(|t| t.trim_start_matches('@').to_lowercase())
                .collect(),
        );
        let name = a
            .and_then(|a| a.get("Localization"))
            .and_then(|l| l.get("Name"))
            .and_then(Dv::as_str)
            .map(str::to_string);
        out.info.insert(
            cls.to_string(),
            (
                name,
                a.and_then(|a| a.get("RequiredTags"))
                    .and_then(Dv::as_str)
                    .unwrap_or("")
                    .to_string(),
            ),
        );
    }
    out
}

/// 'Paint_Mole_Yellow_Grey_Black' -> 'Yellow Grey Black' (the fallback name).
pub fn pretty(cls: &str) -> String {
    let parts: Vec<&str> = cls.split('_').skip(1).collect();
    if parts.len() > 1 {
        parts[1..].join(" ")
    } else {
        parts.join(" ")
    }
}

/// The paint item named by the `hardpoint_paint` entry of a default loadout, or ''.
pub fn default_paint_class(items: &ItemMaterials, entries: &[Dv]) -> String {
    for e in entries {
        if let Dv::Obj(o) = e {
            if o.get("itemPortName")
                .and_then(Dv::as_str)
                .unwrap_or("")
                .to_lowercase()
                == "hardpoint_paint"
            {
                return items.entry_class(o);
            }
        }
    }
    String::new()
}

/// Liveries of a ship class, the default first.
pub fn liveries(items: &ItemMaterials, cls: &str, loadout_entries: Option<&[Dv]>) -> Vec<Livery> {
    liveries_with(items, cls, loadout_entries, None)
}

/// `liveries` with the localisation callback (`@key` -> English text) the names are taken from; placeholders fall back to `pretty`.
pub fn liveries_with(
    items: &ItemMaterials,
    cls: &str,
    loadout_entries: Option<&[Dv]>,
    localise: Option<p4k_formats::dcbxml::Lookup>,
) -> Vec<Livery> {
    let Some(nodes) = ship_nodes(items, cls) else {
        return vec![];
    };
    let table = paint_items(items);
    let keys = &table.keys;
    let main = &nodes.main;
    let mut out: Vec<Livery> = vec![];
    let host_tags = |paint: &str, node: &[String]| {
        let mut tags: Vec<String> = node.iter().map(|t| t.to_lowercase()).collect();
        tags.extend(table.tags.get(paint).into_iter().flatten().cloned());
        tags
    };
    for s in nodes.subs.iter().chain(&nodes.variants) {
        let Some(paint) = s.tags.iter().find_map(|t| keys.get(&t.to_lowercase())) else {
            continue;
        };
        if out.iter().any(|o| &o.id == paint) {
            continue;
        }
        out.push(Livery {
            id: paint.clone(),
            name: {
                let key = table
                    .info
                    .get(paint)
                    .and_then(|i| i.0.clone())
                    .unwrap_or_default();
                let nm = localise.and_then(|f| f(&key)).unwrap_or_default();
                if nm.is_empty() || nm.contains("PLACEHOLDER") {
                    let p = pretty(paint);
                    if p.is_empty() {
                        paint.clone()
                    } else {
                        p
                    }
                } else {
                    nm
                }
            },
            tag: s.tags.join(" "),
            material: s.material.clone().or_else(|| main.material.clone()),
            palette: s.palette.clone().or_else(|| main.palette.clone()),
            default: false,
            model_tags: host_tags(paint, &s.tags),
            mkey: None,
        });
    }
    let want = loadout_entries
        .map(|e| default_paint_class(items, e))
        .unwrap_or_default();
    let mut pick: Option<usize> = if want.is_empty() {
        None
    } else {
        out.iter().position(|o| o.id == want)
    };
    if pick.is_none() {
        pick = out
            .iter()
            .position(|o| o.material == main.material && o.palette == main.palette);
    }
    let idx = match pick {
        Some(i) => i,
        None => {
            out.insert(
                0,
                Livery {
                    id: String::new(),
                    name: "Standard".into(),
                    tag: String::new(),
                    material: main.material.clone(),
                    palette: main.palette.clone(),
                    default: true,
                    model_tags: host_tags(&want, &[]),
                    mkey: None,
                },
            );
            0
        }
    };
    out[idx].default = true;
    // sorted by (not default, lower-cased name); the sort is stable
    out.sort_by_key(|a| (!a.default, a.name.to_lowercase()));
    out
}

/// The livery a ship is compiled with: the paint class `paint` ('' / None = the default one), or None when not one of the ship's liveries.
pub fn resolve(
    items: &ItemMaterials,
    cls: &str,
    paint: Option<&str>,
    loadout_entries: Option<&[Dv]>,
) -> Option<Livery> {
    let lv = liveries(items, cls, loadout_entries);
    let Some(p) = paint.filter(|p| !p.is_empty()) else {
        return lv.into_iter().find(|o| o.default);
    };
    if let Some(found) = lv.iter().find(|o| o.id == p) {
        return Some(found.clone());
    }
    // several paint items may share a node's tag, and the list names only the first: the one asked for goes by its own tags
    let tags = paint_items(items).tags.remove(p)?;
    lv.into_iter()
        .find(|o| o.tag.split_whitespace().any(|t| tags.contains(&t.to_lowercase())))
}

/// Palette key of an item as sold: the node its own model tags pick, else the main geometry node; None when neither names one.
pub fn class_palette(items: &ItemMaterials, cls: &str) -> Option<String> {
    class_look(items, cls, &[]).1
}

/// Material path in a comparable form (lower case, no leading slash / 'data/', no extension); "" for none.
pub fn material_key(path: &str) -> String {
    let p = path.replace('\\', "/").to_lowercase();
    let p = p.trim_start_matches('/');
    let p = p.strip_prefix("data/").unwrap_or(p);
    p.strip_suffix(".mtl").unwrap_or(p).to_string()
}

/// Adds `mkey` to each livery: the comparable material path it needs, "" when it is the hull model's own material (`own_material`, a
/// material_key) or none.  Two liveries with the same mkey differ only by their palette (a palette-slot swap in the zone viewer).
pub fn annotate(lv: &mut [Livery], own_material: &str) {
    for o in lv.iter_mut() {
        let k = material_key(o.material.as_deref().unwrap_or(""));
        o.mkey = Some(if k == own_material { String::new() } else { k });
    }
}

/// material_key of the material the hull model (the ship record's .cga) names in its own material chunk, resolved like the zone compiler does;
/// "" when unreadable.
pub fn hull_material_key(items: &ItemMaterials, p4k: &p4k::P4k, hull: &str) -> String {
    let ent = p4k
        .find_path(hull, ".cga")
        .or_else(|| p4k.find_path(hull, ".cgf"));
    let Some(ent) = ent else { return String::new() };
    let Ok(data) = p4k.read(ent) else {
        return String::new();
    };
    let Ok(Some(mp)) = crate::builder::material_path(&data) else {
        return String::new();
    };
    let (res, _) = crate::builder::resolve_material_path(
        p4k,
        &ent.name,
        Some(&mp),
        Some(items as &dyn crate::items::ItemMaterialSource),
    );
    res.map(|r| material_key(&r)).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_node_is_picked_by_the_items_own_tags_and_by_the_hosts_where_it_takes_them() {
        let node = |tag: &str, model: &str, palette: &str| PaintNode {
            tags: vec![tag.to_owned()],
            material: None,
            palette: Some(palette.to_owned()),
            model: model.to_owned(),
        };
        let mut nodes = ShipNodes {
            main: node("", "a.cgf", "plain"),
            subs: vec![node("Wreck", "b.cgf", "burnt"), node("Red01", "a.cgf", "red")],
            variants: vec![node("paint_blue", "", "blue")],
            own_tags: vec![],
            inherits: false,
            named: (None, None),
            block: (None, None),
        };
        let host = ["paint_blue".to_owned(), "wreck".to_owned()];
        assert_eq!(nodes.tagged(&host), (None, None), "takes no host tags");
        nodes.inherits = true;
        assert_eq!(nodes.tagged(&host).1.as_deref(), Some("blue"), "another model is no paint");
        assert_eq!(nodes.own_model(), None, "a host's tag changes no model");
        nodes.own_tags = vec!["wreck".to_owned()];
        assert_eq!(nodes.own_model(), Some("b.cgf"));
        assert_eq!(nodes.tagged(&[]).1.as_deref(), Some("burnt"), "the item's own edition");
        nodes.own_tags = vec!["red01".to_owned()];
        assert_eq!(nodes.tagged(&[]).1.as_deref(), Some("red"));
        // the component's block is what a class wears where no tag picks a node
        nodes.block = (Some("own.mtl".to_owned()), Some("grey".to_owned()));
        assert_eq!(nodes.tagged(&[]), (Some("own.mtl".to_owned()), Some("red".to_owned())));
        nodes.own_tags.clear();
        nodes.inherits = false;
        assert_eq!(nodes.tagged(&host).1.as_deref(), Some("grey"));
    }

    #[test]
    fn a_class_without_tags_takes_from_the_node_its_name_ends_in_only_what_its_own_node_lacks() {
        let node = |tag: &str, material: Option<&str>, palette: Option<&str>| PaintNode {
            tags: vec![tag.to_owned()],
            material: material.map(str::to_owned),
            palette: palette.map(str::to_owned),
            model: String::new(),
        };
        let subs = [node("Sunset01", Some("sunset"), Some("other"))];
        let main = node("", None, Some("own"));
        assert_eq!(named_by_class("scope_x16_sunset01", &main, &subs), (Some("sunset".into()), None));
        assert_eq!(named_by_class("scope_x16_sunset012", &main, &subs), (None, None));
        assert_eq!(named_by_class("scope_x16sunset01", &main, &subs), (None, None));
    }

    /// Real archive (skipped without `$P4K_PATH`): the paint table read from the attachable component alone is the one read from the
    /// whole records (the form `paint_items` had).
    #[test]
    fn paint_table_equals_the_whole_record_read() {
        let Ok(path) = std::env::var("P4K_PATH") else {
            return;
        };
        let Ok(p4k) = p4k::P4k::open(&path) else {
            return;
        };
        let items = ItemMaterials::load(&p4k).unwrap();
        let d = items.datacore().unwrap();
        let mut want = PaintItems::default();
        let mut recs: Vec<(&String, &Vec<usize>)> = d
            .record_index()
            .iter()
            .filter(|(k, _)| k.starts_with(PAINT_PREFIX))
            .collect();
        recs.sort_by_key(|(_, ids)| ids[0]);
        for (rec, ids) in recs {
            let cls = &rec["EntityClassDefinition.".len()..];
            let Some(data) = d
                .record(ids[0])
                .ok()
                .and_then(|r| d.record_data(&r, 4).ok())
            else {
                continue;
            };
            let Some(Dv::List(comps)) = data.get("Components") else {
                continue;
            };
            let att = comps
                .iter()
                .find(|c| matches!(c, Dv::Obj(o) if o.struct_name == "SAttachableComponentParams"));
            let a = att.and_then(|a| a.get("AttachDef"));
            if a.and_then(|a| a.get("Type")).and_then(Dv::as_str) != Some("Paints") {
                continue;
            }
            let tags = a
                .and_then(|a| a.get("Tags"))
                .and_then(Dv::as_str)
                .unwrap_or("");
            for k in std::iter::once(cls).chain(tags.split_whitespace()) {
                want.keys
                    .entry(k.trim_start_matches('@').to_lowercase())
                    .or_insert_with(|| cls.to_string());
            }
            let name = a
                .and_then(|a| a.get("Localization"))
                .and_then(|l| l.get("Name"))
                .and_then(Dv::as_str)
                .map(str::to_string);
            want.info.insert(
                cls.to_string(),
                (
                    name,
                    a.and_then(|a| a.get("RequiredTags"))
                        .and_then(Dv::as_str)
                        .unwrap_or("")
                        .to_string(),
                ),
            );
        }
        let got = paint_items(&items);
        assert!(want.info.len() > 100, "{} paints", want.info.len());
        assert_eq!(got.keys, want.keys);
        assert_eq!(got.info, want.info);
    }
}

//! Armor and clothing: the index of every wearable item of Game2.dcb, their colour variants (skins) and set families.
//! Evidence notes (EMPIRICAL on the live archive):
//!
//! * Wearables are records under `entities/scitem/characters/` whose `AttachDef.Type` is `Char_Armor_<Slot>` or `Char_Clothing_<Slot>`,
//!   `Char_Accessory_Eyes` or `Char_Flair`.  The slot is the type's last word; the character customiser records are never indexed.
//! * The worn model is the `Male` (or `Female`) `SubGeometry` node: a `.skin` (bind pose of the player skeleton), a rigid `.cga` (backpacks)
//!   or a `.cdf`.  The main node and `heldEntity` are the carry box.  An empty material on a node inherits a sibling's (INFERRED).
//! * Colour variants are separate classes with the same model and stats and another palette / material: grouped by (type, worn model,
//!   `gearstats::signature_key`); the shortest class name of a group is the base.
//! * A set shares its class stem once the slot word and the trailing `_<variant>_<colour>` are removed; only armor has sets.

use std::collections::{BTreeMap, HashMap};
use std::sync::OnceLock;

use p4k::P4k;
use regex::Regex;
use serde_json::{json, Map, Value};

use crate::dynv::{arr, g, s, struct_of, truthy};
use crate::gearstats;
use crate::itemmaterials::ItemMaterials;
use crate::itemstats::{pretty, ItemStats, RECORD};
use crate::weapons::{clean_text, ordered_names, Weapons};

/// slot id -> (label, kind); the tab order of the index is the order here.
pub const SLOTS: [(&str, &str, &str); 15] = [
    ("helmet", "Helmets", "armor"),
    ("torso", "Core", "armor"),
    ("arms", "Arms", "armor"),
    ("legs", "Legs", "armor"),
    ("backpack", "Backpacks", "armor"),
    ("undersuit", "Undersuits", "armor"),
    ("torso_0", "Shirts", "clothing"),
    ("torso_1", "Jackets and outfits", "clothing"),
    ("torso_2", "Belts and uniform pieces", "clothing"),
    ("pants", "Pants", "clothing"),
    ("feet", "Footwear", "clothing"),
    ("hands", "Gloves", "clothing"),
    ("hat", "Hats and masks", "clothing"),
    ("eyes", "Eyewear", "clothing"),
    ("flair", "Neck", "clothing"),
];
const EXCLUDED_SUBTYPES: [&str; 1] = ["Medical"];

pub fn slot_label(slot: &str) -> Option<&'static str> {
    SLOTS.iter().find(|x| x.0 == slot).map(|x| x.1)
}

fn re(pat: &'static str, cell: &'static OnceLock<Regex>) -> &'static Regex {
    cell.get_or_init(|| Regex::new(pat).unwrap())
}

fn carry_box() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    re(r"(?i)/(crate|box_cardboard|box_|shopdisplay)[^/]*", &R)
}

fn skip_name() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    re(r"(?i)(^|_)(template|test|dev|placeholder)(_|$)", &R)
}

/// (kind, slot id) of an `AttachDef.Type`, or None when the type is not a wearable; `Medical` sub-types are None.
pub fn classify(att_type: &str, att_subtype: &str) -> Option<(&'static str, String)> {
    if att_type.is_empty() || EXCLUDED_SUBTYPES.contains(&att_subtype) {
        return None;
    }
    let (kind, slot) = if let Some(r) = att_type.strip_prefix("Char_Armor_") {
        ("armor", r.to_lowercase())
    } else if let Some(r) = att_type.strip_prefix("Char_Clothing_") {
        let l = r.to_lowercase();
        (
            "clothing",
            if l == "legs" { "pants".to_string() } else { l },
        )
    } else if att_type == "Char_Accessory_Eyes" {
        ("clothing", "eyes".to_string())
    } else if att_type == "Char_Flair" {
        ("clothing", "flair".to_string())
    } else {
        return None;
    };
    if slot_label(&slot).is_some() {
        Some((kind, slot))
    } else {
        None
    }
}

#[derive(Debug, Clone, Default)]
pub struct WornNode {
    pub path: String,
    pub material: String,
    pub palette_ref: Value,
}

fn node_info(n: &Value) -> WornNode {
    let gm = g(n, "Geometry");
    WornNode {
        path: s(g(g(gm, "Geometry"), "path")).replace('\\', "/"),
        material: s(g(g(gm, "Material"), "path")).replace('\\', "/"),
        palette_ref: g(gm, "Palette").clone(),
    }
}

/// {lower-case tag: node} of the `SubGeometry` nodes of an `SGeometryNodeParams` dict plus "main" for its own node, in that order (a node's
/// tags may hold several words: each is a key, first node wins).
pub fn worn_nodes(geometry: &Value) -> Vec<(String, WornNode)> {
    let mut out = vec![("main".to_string(), node_info(geometry))];
    for sub in arr(g(geometry, "SubGeometry")) {
        if truthy(sub) {
            for t in s(g(sub, "Tags")).to_lowercase().split_whitespace() {
                if !out.iter().any(|(k, _)| k == t) {
                    out.push((t.to_string(), node_info(sub)));
                }
            }
        }
    }
    out
}

/// The tags of the `SubGeometry` nodes that are the same thing for another body or on a hanger, not a colour of it.
const SAME_THING_TAGS: [&str; 3] = ["female", "male", "hanging"];

fn other_sex(sex: &str) -> &'static str {
    if sex == "male" {
        "female"
    } else {
        "male"
    }
}

/// The tag of the node that the game's own screens show for an item with no model of its own, such as a ship paint's can.
const PREVIEW_TAG: &str = "ui_preview";

/// (path, material, palette_ref, tag) of the worn model for `sex`: the node of that tag, else the other sex's node, else the main node
/// when its path is not a carry box, else the preview node; empty strings when there is none.  The material falls back to a sibling node's, then "".
pub fn worn_model(nodes: &[(String, WornNode)], sex: &str) -> (String, String, Value, String) {
    for tag in [sex, other_sex(sex), "main", PREVIEW_TAG] {
        let Some((_, n)) = nodes.iter().find(|(k, _)| k == tag) else {
            continue;
        };
        if !n.path.is_empty() && !(tag == "main" && carry_box().is_match(&n.path)) {
            let mat = if !n.material.is_empty() {
                n.material.clone()
            } else {
                // A `.skin` carries no material, so any sibling of the same model may say it. A `.cdf` / `.cga` / `.cgf` names its
                // own: its tagged siblings are colours it is sold in (a weapon's), and only the other body's node is the same thing.
                let skin = n.path.to_ascii_lowercase().ends_with(".skin");
                let a = nodes
                    .iter()
                    .find(|(k, x)| {
                        !x.material.is_empty()
                            && k != "heldentity"
                            && (skin || SAME_THING_TAGS.contains(&k.as_str()))
                            && x.path.to_lowercase() == n.path.to_lowercase()
                    })
                    .map(|(_, x)| x.material.clone());
                match a {
                    Some(m) if !m.is_empty() => m,
                    _ => nodes
                        .iter()
                        .find(|(k, x)| {
                            !x.material.is_empty()
                                && SAME_THING_TAGS.contains(&k.as_str())
                        })
                        .map(|(_, x)| x.material.clone())
                        .unwrap_or_default(),
                }
            };
            return (n.path.clone(), mat, n.palette_ref.clone(), tag.to_string());
        }
    }
    (String::new(), String::new(), Value::Null, String::new())
}

/// The node tagged `tag` under the node of `sex` in an `SGeometryNodeParams` dict: a variant of a worn model, such as the hair
/// as it is under a hat.  `None` when the sex has no node of its own or that node no such variant.
pub fn variant_node(geometry: &Value, sex: &str, tag: &str) -> Option<WornNode> {
    let tagged = |node: &Value, tag: &str| -> Option<Value> {
        arr(g(node, "SubGeometry"))
            .iter()
            .find(|sub| {
                s(g(sub, "Tags"))
                    .split_whitespace()
                    .any(|t| t.eq_ignore_ascii_case(tag))
            })
            .cloned()
    };
    let node = node_info(&tagged(&tagged(geometry, sex)?, tag)?);
    (!node.path.is_empty()).then_some(node)
}

/// `look` for the variant tagged `tag` of the worn model (see [`variant_node`]).  A variant that names no material has the one the
/// naming convention gives for its own model (see [`convention_material`]).  `None` when the class has no such variant, or no
/// material is found for it (it would be a blank shell).
pub fn look_variant(
    stats: &ItemStats,
    p4k: &P4k,
    cls: &str,
    sex: &str,
    tag: &str,
) -> Option<Value> {
    let data = stats.record_of(cls, &["SGeometryResourceParams"], 12)?;
    let geometry = arr(g(&data, "Components"))
        .iter()
        .find(|c| struct_of(c) == "SGeometryResourceParams")
        .map(|c| g(c, "Geometry"))?;
    let node = variant_node(geometry, sex, tag)?;
    let material = if node.material.is_empty() {
        convention_material(p4k, &node.path, cls)
    } else {
        node.material
    };
    (!material.is_empty())
        .then(|| json!({"model": node.path, "material": material, "palette": Value::Null}))
}

/// Set family key of a class name: the name without its trailing `_<variant>_<colour>` and without the slot word.  Names that do not follow
/// the pattern keep the whole lower-case class name.
pub fn stem_of(cls: &str, slot_words: &[String]) -> String {
    static A: OnceLock<Regex> = OnceLock::new();
    static B: OnceLock<Regex> = OnceLock::new();
    static C: OnceLock<Regex> = OnceLock::new();
    let low = cls.to_lowercase();
    let parts: Vec<String> = if let Some(m) = re(r"^(.*?)_(\d+)_(\d+)_[^_]+$", &A)
        .captures(&low)
        .or_else(|| re(r"^(.*?)_(\d+)_\d+$", &B).captures(&low))
    {
        let mut p: Vec<String> = m[1].split('_').map(str::to_string).collect();
        p.push(m[2].to_string());
        p
    } else {
        let base = re(r"^(.*?_\d+)(?:_[^_]+)?$", &C)
            .captures(&low)
            .map(|m| m[1].to_string())
            .unwrap_or_else(|| low.clone());
        base.split('_').map(str::to_string).collect()
    };
    parts
        .into_iter()
        .filter(|p| !slot_words.contains(p))
        .collect::<Vec<_>>()
        .join("_")
}

/// {slot id: words} the stem rule drops: for each slot the word that precedes the first number in most of its class names, when it is shared
/// by at least a quarter of the slot's classes (EMPIRICAL).
pub fn slot_words_by_data(
    classes_by_slot: &BTreeMap<String, Vec<String>>,
) -> HashMap<String, Vec<String>> {
    let mut out = HashMap::new();
    for (slot, classes) in classes_by_slot {
        let mut count: HashMap<String, usize> = HashMap::new();
        for c in classes {
            let parts: Vec<String> = c.to_lowercase().split('_').map(str::to_string).collect();
            for (i, p) in parts.iter().enumerate() {
                if !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()) {
                    if i > 0 {
                        *count.entry(parts[i - 1].clone()).or_insert(0) += 1;
                    }
                    break;
                }
            }
        }
        let need = classes.len().max(1);
        out.insert(
            slot.clone(),
            count
                .into_iter()
                .filter(|(_, n)| n * 4 >= need)
                .map(|(w, _)| w)
                .collect(),
        );
    }
    out
}

fn exists(p4k: &P4k, path: &str) -> bool {
    if path.is_empty() {
        return false;
    }
    let dot = path.rfind('.').unwrap_or(0);
    let ext = path[dot..].to_lowercase();
    if ext == ".skin" {
        return p4k
            .find_path(&format!("{}.skinm", &path[..dot]), ".skinm")
            .is_some();
    }
    p4k.find_path(path, &ext).is_some()
}

// ---------------------------------------------------------------------------------------------------------------- the index
/// Entries `{cls, kind, slot, type, subtype, size, grade, name, manufacturer, named, short, model, model_ok, material, palette, hold, tags,
/// file, facts}` of every wearable.
pub fn scan(items: &ItemMaterials, stats: &ItemStats, weapons: &Weapons, p4k: &P4k) -> Vec<Value> {
    let Some(d) = items.datacore() else {
        return vec![];
    };
    let names: Vec<(String, usize)> = ordered_names(items, RECORD)
        .into_iter()
        .filter(|(_, i)| {
            d.record_file(*i)
                .map(|f| f.to_lowercase().contains("/scitem/characters/"))
                .unwrap_or(false)
        })
        .collect();
    // The records are independent and decoding them dominates (malloc-bound): one task per record, results kept in record order.
    use rayon::prelude::*;
    let out: Vec<Value> = names.par_iter().filter_map(|(k, i)| {
        let i = *i;
        let cls = &k[RECORD.len()..];
        let Ok(rec) = d.record(i) else { return None };
        let Ok(data) = d.record_data(&rec, 8) else { return None };
        let data = data.to_json();
        let comps = arr(g(&data, "Components"));
        let comp = |n: &str| comps.iter().find(|c| truthy(c) && struct_of(c) == n);
        let null = Value::Null;
        let att = g(comp("SAttachableComponentParams").unwrap_or(&null), "AttachDef");
        if !truthy(att) || !truthy(g(att, "Type")) {
            return None;
        }
        let cl = classify(s(g(att, "Type")), s(g(att, "SubType")))?;
        let ident = stats.identity(cls);
        let loc = g(att, "Localization");
        let geo = g(comp("SGeometryResourceParams").unwrap_or(&null), "Geometry");
        let nodes = if truthy(geo) { worn_nodes(geo) } else { vec![] };
        let (path, mat, pal, _tag) = if nodes.is_empty() { (String::new(), String::new(), Value::Null, String::new()) } else { worn_model(&nodes, "male") };
        let hold_node = nodes.iter().find(|(k, _)| k == "heldentity").or_else(|| nodes.iter().find(|(k, _)| k == "main"));
        let hold = hold_node.map(|(_, n)| n.path.clone()).unwrap_or_default();
        let short_key = s(g(loc, "ShortName")).to_string();
        let facts = gearstats::facts(stats, &data);
        let name = ident["name"].as_str().unwrap_or("").to_string();
        Some(json!({
            "cls": cls, "kind": cl.0, "slot": cl.1, "type": g(att, "Type"), "subtype": if truthy(g(att, "SubType")) { g(att, "SubType").clone() } else { json!("") },
            "size": g(att, "Size"), "grade": g(att, "Grade"), "name": name, "manufacturer": clean_text(ident["manufacturer"].as_str().unwrap_or("")),
            "named": name != pretty(cls),
            "short": if short_key != "@LOC_EMPTY" { clean_text(&stats.localise_str(&short_key).unwrap_or_default()) } else { String::new() },
            "model": path, "model_ok": exists(p4k, &path), "material": mat, "palette": weapons.palette_key(&pal),
            "hold": hold, "tags": if truthy(g(att, "Tags")) { g(att, "Tags").clone() } else { json!("") }, "file": rec.file, "facts": Value::Object(facts),
        }))
    }).collect();
    out
}

/// The leading words all `names` share, "" for none or one name.
pub fn common_words(names: &[String]) -> String {
    if names.len() < 2 {
        return String::new();
    }
    let words: Vec<Vec<&str>> = names
        .iter()
        .map(|n| n.split_whitespace().collect())
        .collect();
    let n = words.iter().map(Vec::len).min().unwrap_or(0);
    let mut out = vec![];
    for i in 0..n {
        let w = words[0][i];
        if words.iter().any(|x| x[i] != w) {
            break;
        }
        out.push(w);
    }
    out.join(" ")
}

fn mode_of(vals: &[String]) -> String {
    // the most common value; on a tie the smallest string wins, so the result does not depend on hash order
    let mut count: BTreeMap<&String, usize> = BTreeMap::new();
    for v in vals {
        *count.entry(v).or_insert(0) += 1;
    }
    let mut best: Option<(&String, usize)> = None;
    for (v, n) in count {
        if best.is_none_or(|(_, bn)| n > bn) {
            best = Some((v, n));
        }
    }
    best.map(|b| b.0.clone()).unwrap_or_default()
}

/// Sets `base` (class of the item an entry is a colour variant of, null for a base), `skins` (number of variants of a base), `set` / `set_name`
/// on every entry (in place).  Group = (type, lower-case model path, signature_key); base = the named entry with the shortest class name.
pub fn link_variants(entries: &mut [Value]) {
    let n = entries.len();
    let mut groups: Vec<((String, String, String), Vec<usize>)> = vec![];
    let mut gidx: HashMap<(String, String, String), usize> = HashMap::new();
    for (i, e) in entries.iter_mut().enumerate() {
        e["base"] = Value::Null;
        e["skins"] = json!(0);
        e["set_name"] = json!("");
        if truthy(g(e, "model")) {
            let facts = g(e, "facts").as_object().cloned().unwrap_or_default();
            let key = (
                s(g(e, "type")).to_string(),
                s(g(e, "model")).to_lowercase(),
                gearstats::signature_key(&facts),
            );
            let at = *gidx.entry(key.clone()).or_insert_with(|| {
                groups.push((key, vec![]));
                groups.len() - 1
            });
            groups[at].1.push(i);
        }
    }
    for (_, grp) in groups.iter_mut() {
        grp.sort_by(|&a, &b| {
            let (ea, eb) = (&entries[a], &entries[b]);
            let ka = (
                g(ea, "named").as_bool() != Some(true),
                s(g(ea, "cls")).chars().count(),
                s(g(ea, "cls")).to_string(),
            );
            let kb = (
                g(eb, "named").as_bool() != Some(true),
                s(g(eb, "cls")).chars().count(),
                s(g(eb, "cls")).to_string(),
            );
            ka.cmp(&kb)
        });
        let base_cls = s(g(&entries[grp[0]], "cls")).to_string();
        for &i in &grp[1..] {
            entries[i]["base"] = json!(base_cls);
            let b = grp[0];
            let k = g(&entries[b], "skins").as_i64().unwrap_or(0) + 1;
            entries[b]["skins"] = json!(k);
        }
    }
    let mut by_slot: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for e in entries.iter() {
        by_slot
            .entry(s(g(e, "slot")).to_string())
            .or_default()
            .push(s(g(e, "cls")).to_string());
    }
    let words = slot_words_by_data(&by_slot);
    let mut fam: Vec<(String, Vec<usize>)> = vec![];
    let mut fidx: HashMap<String, usize> = HashMap::new();
    for (i, entry) in entries.iter_mut().enumerate().take(n) {
        let armor = s(g(entry, "kind")) == "armor";
        let set = if armor {
            Some(stem_of(
                s(g(entry, "cls")),
                words
                    .get(s(g(entry, "slot")))
                    .map(Vec::as_slice)
                    .unwrap_or(&[]),
            ))
        } else {
            None
        };
        match set {
            Some(k) if !k.is_empty() => {
                entry["set"] = json!(k);
                let at = *fidx.entry(k.clone()).or_insert_with(|| {
                    fam.push((k, vec![]));
                    fam.len() - 1
                });
                fam[at].1.push(i);
            }
            _ => entry["set"] = if armor { json!("") } else { Value::Null },
        }
    }
    for (_, members) in &fam {
        // a record without a manufacturer takes its set's (most common one among the members that have it)
        let known: Vec<String> = members
            .iter()
            .map(|&m| s(g(&entries[m], "manufacturer")).to_string())
            .filter(|x| !x.is_empty())
            .collect();
        if !known.is_empty() {
            let top = mode_of(&known);
            for &m in members {
                if s(g(&entries[m], "manufacturer")).is_empty() {
                    entries[m]["manufacturer"] = json!(top);
                    entries[m]["mfr_inferred"] = json!(true);
                }
            }
        }
    }
    for (key, members) in &fam {
        let slots: std::collections::BTreeSet<String> = members
            .iter()
            .filter(|&&m| g(&entries[m], "base").is_null())
            .map(|&m| s(g(&entries[m], "slot")).to_string())
            .collect();
        let names: Vec<String> = members
            .iter()
            .map(|&m| s(g(&entries[m], "short")).to_string())
            .filter(|x| !x.is_empty())
            .collect();
        let name = if !names.is_empty() {
            mode_of(&names)
        } else {
            common_words(
                &members
                    .iter()
                    .filter(|&&m| g(&entries[m], "named").as_bool() == Some(true))
                    .map(|&m| s(g(&entries[m], "name")).to_string())
                    .collect::<Vec<_>>(),
            )
        };
        for &m in members {
            if slots.len() < 2 {
                entries[m]["set"] = Value::Null;
                entries[m]["set_name"] = json!("");
            } else {
                entries[m]["set_name"] = json!(if name.is_empty() {
                    key.replace('_', " ")
                } else {
                    name.clone()
                });
            }
        }
    }
}

/// True for an entry the index shows: a base item with a localised name and a worn model in the archive that is not a template / test /
/// placeholder.
pub fn is_listed(e: &Value) -> bool {
    g(e, "base").is_null()
        && truthy(g(e, "model"))
        && g(e, "model_ok").as_bool().unwrap_or(true)
        && g(e, "named").as_bool() == Some(true)
        && !skip_name().is_match(s(g(e, "cls")))
}

/// The index with lookups (no background thread, no cache file).
#[derive(Default)]
pub struct GearList {
    pub data: Vec<Value>,
    by_cls: HashMap<String, usize>,
}

impl GearList {
    pub fn new(data: Vec<Value>) -> Self {
        let by_cls = data
            .iter()
            .enumerate()
            .map(|(i, e)| (s(g(e, "cls")).to_string(), i))
            .collect();
        GearList { data, by_cls }
    }

    /// scan + link_variants.
    pub fn build(items: &ItemMaterials, stats: &ItemStats, weapons: &Weapons, p4k: &P4k) -> Self {
        let mut data = scan(items, stats, weapons, p4k);
        link_variants(&mut data);
        Self::new(data)
    }

    pub fn get(&self, cls: &str) -> Option<&Value> {
        self.by_cls.get(cls).map(|&i| &self.data[i])
    }

    pub fn listed(&self) -> Vec<&Value> {
        self.data.iter().filter(|e| is_listed(e)).collect()
    }

    pub fn variants(&self, base: &str) -> Vec<&Value> {
        self.data
            .iter()
            .filter(|e| s(g(e, "base")) == base && !g(e, "base").is_null())
            .collect()
    }

    pub fn family(&self, key: &str) -> Vec<&Value> {
        self.data
            .iter()
            .filter(|e| {
                !key.is_empty() && g(e, "set").as_str() == Some(key) && g(e, "base").is_null()
            })
            .collect()
    }
}

// ---------------------------------------------------------------------------------------------------------------- skins
/// `{model, material, palette}` of the worn model of `cls` (the node rule of `worn_model`) or None.
pub fn look(
    items: &ItemMaterials,
    stats: &ItemStats,
    weapons: &Weapons,
    p4k: &P4k,
    cls: &str,
    sex: &str,
    convention: bool,
) -> Option<Value> {
    let data = stats.record_of(cls, &["SGeometryResourceParams"], 9)?;
    let mut geo = None;
    for c in arr(g(&data, "Components")) {
        if truthy(c) && struct_of(c) == "SGeometryResourceParams" {
            geo = Some(g(c, "Geometry"));
        }
    }
    let geo = geo.filter(|x| truthy(x))?;
    let nodes = worn_nodes(geo);
    let (mut path, mut mat, pal, tag) = worn_model(&nodes, sex);
    // whether the node worn, or the main node of the same model, names a material itself (and not only a sibling's)
    let mut named = nodes.iter().any(|(k, n)| {
        (*k == tag || k == MAIN_TAG) && !n.material.is_empty() && n.path.eq_ignore_ascii_case(&path)
    });
    if mat.is_empty() && convention {
        mat = convention_material(p4k, &path, cls);
        // EMPIRICAL: a female armour `.skin` often has no material file of its own, and the one next to the male
        // model carries the slots of both.
        if mat.is_empty() {
            let (other_path, other_mat, ..) = worn_model(&nodes, other_sex(sex));
            mat = if other_mat.is_empty() {
                convention_material(p4k, &other_path, cls)
            } else {
                other_mat
            };
        }
    }
    // a weapon sold in a colour: the node its own tags pick
    let mut pal = weapons.palette_key(&pal);
    if let Some(nodes) = crate::paints::ship_nodes(items, cls) {
        if let Some(own) = nodes.own_model() {
            path = own.to_owned();
        }
        let (material, palette) = nodes.tagged(&[]);
        named |= material.is_some();
        mat = material.unwrap_or(mat);
        pal = palette.or(pal);
    }
    if !named && convention {
        let exists = |file: &str| p4k.find_path(file, MATERIAL_SUFFIX).is_some();
        if let Some(own) = own_material(&path, cls, exists) {
            // the same file written otherwise keeps the record's way of writing it
            if !own.eq_ignore_ascii_case(&mat) {
                mat = own;
            }
        } else if let Some((base_cls, colour)) = first_colour_of(cls) {
            // the record says no material: it may also have been left with the first colour's palette
            let base = look(items, stats, weapons, p4k, &base_cls, sex, convention);
            let base = base.as_ref().and_then(|b| b["palette"].as_str());
            if let Some(numbered) = pal.as_deref().filter(|p| base == Some(*p)).and_then(|p| colour_palette(p, colour, |c| items.has_palette(c))) {
                pal = Some(numbered);
            }
        }
    }
    Some(
        json!({"model": path, "material": if mat.is_empty() { Value::Null } else { json!(mat) }, "palette": pal}),
    )
}

/// `look` for a thing lying on its own, not worn: where no worn model is found the record's own (main) node is taken, a crate or box path included.
/// A wearable's crate is its stand-in while carried, but a loot container or a cargo box is that crate.
pub fn look_loose(
    items: &ItemMaterials,
    stats: &ItemStats,
    weapons: &Weapons,
    p4k: &P4k,
    cls: &str,
    sex: &str,
) -> Option<Value> {
    let found = look(items, stats, weapons, p4k, cls, sex, true)?;
    if !s(&found["model"]).is_empty() {
        return Some(found);
    }
    let data = stats.record(cls, 9)?;
    let geo = arr(g(&data, "Components"))
        .iter()
        .filter(|c| struct_of(c) == "SGeometryResourceParams")
        .map(|c| g(c, "Geometry"))
        .next_back()
        .filter(|x| truthy(x))?;
    let main = node_info(geo);
    let (material, palette) = crate::paints::ship_nodes(items, cls).map_or((None, None), |n| n.block);
    let material = material.or_else(|| Some(main.material).filter(|m| !m.is_empty()));
    Some(json!({"model": main.path, "material": material, "palette": palette.or_else(|| weapons.palette_key(&main.palette_ref))}))
}

/// The tag [`worn_nodes`] gives the node of a thing held in the hands.
const HELD_TAG: &str = "heldentity";
/// The starts of the `AttachDef.Type` of armour and clothes.
const WEARABLE_TYPES: [&str; 2] = ["Char_Armor_", "Char_Clothing_"];
/// The wearables that are not put in a box: the game shows these as themselves.
const UNBOXED_TYPE_ENDS: [&str; 2] = ["_Helmet", "_Backpack"];

/// What an item of armour or clothing is while nobody wears it (in the hands, lying, stored), `{model, material, palette}`:
/// the record's `heldEntity` node, else its main node when that is a box (`crate_armor_*`, `box_clothing_*`; for some armour
/// the heldEntity node is a carry prop of its own instead, which is what is answered). None for helmets and backpacks, for what
/// is not worn at all and for a record that names neither.
pub fn look_packed(items: &ItemMaterials, stats: &ItemStats, weapons: &Weapons, cls: &str) -> Option<Value> {
    let data = stats.record_of(cls, &["SAttachableComponentParams", "SGeometryResourceParams"], 9)?;
    let component = |name: &str| arr(g(&data, "Components")).iter().rfind(|c| truthy(c) && struct_of(c) == name);
    if !is_boxable(s(g(g(component("SAttachableComponentParams")?, "AttachDef"), "Type"))) {
        return None;
    }
    let geo = Some(g(component("SGeometryResourceParams")?, "Geometry")).filter(|x| truthy(x))?;
    let node = packed_node(&worn_nodes(geo))?;
    let (material, palette) = crate::paints::ship_nodes(items, cls).map_or((None, None), |n| n.block);
    let material = material.or_else(|| Some(node.material).filter(|m| !m.is_empty()));
    Some(json!({"model": node.path, "material": material, "palette": palette.or_else(|| weapons.palette_key(&node.palette_ref))}))
}

fn is_boxable(att_type: &str) -> bool {
    WEARABLE_TYPES.iter().any(|p| att_type.starts_with(p)) && !UNBOXED_TYPE_ENDS.iter().any(|e| att_type.ends_with(e))
}

fn packed_node(nodes: &[(String, WornNode)]) -> Option<WornNode> {
    let tagged = |tag: &str| nodes.iter().find(|(k, n)| k == tag && !n.path.is_empty()).map(|(_, n)| n);
    tagged(HELD_TAG).or_else(|| tagged(MAIN_TAG).filter(|n| carry_box().is_match(&n.path))).cloned()
}

/// `look_loose`, or with `packed` what [`look_packed`] answers where it answers at all.
pub fn look_lying(items: &ItemMaterials, stats: &ItemStats, weapons: &Weapons, p4k: &P4k, cls: &str, sex: &str, packed: bool) -> Option<Value> {
    packed.then(|| look_packed(items, stats, weapons, cls)).flatten().or_else(|| look_loose(items, stats, weapons, p4k, cls, sex))
}

/// The colour number a set of one model counts from, and the variant number.
const FIRST_COLOUR: &str = "01";
const FIRST_VARIANT: &str = "01";

/// The tag [`worn_nodes`] gives the main node.
const MAIN_TAG: &str = "main";
const MATERIAL_SUFFIX: &str = ".mtl";
const SKIN_SUFFIX: &str = ".skin";
/// The folder beside a model that holds the materials of its other colours.
const COLOUR_FOLDER: &str = "mtl_var";
/// The starts of a model's file name that say whose body it is for; the files named after a class start the same way.
const BODY_PREFIXES: [&str; 2] = ["m_", "f_"];

/// `(folder, file name without extension)` of a model path.
fn split_model(path: &str) -> (&str, &str) {
    let (folder, file) = path.rsplit_once('/').unwrap_or(("", path));
    (folder, file.rsplit_once('.').map_or(file, |(stem, _)| stem))
}

/// The last two parts of a class name that are its variant and colour numbers, lower case: `(variant, colour)`.
fn variant_and_colour(cls: &str) -> Option<(&str, &str)> {
    let number = |t: &str| !t.is_empty() && t.bytes().all(|b| b.is_ascii_digit());
    let (rest, colour) = cls.rsplit_once('_')?;
    let (_, variant) = rest.rsplit_once('_')?;
    (number(variant) && number(colour)).then_some((variant, colour))
}

/// The material file of the worn model `path` that is this class's own, for a record that names none: the file named after the
/// class, beside the model or in its colour folder; for a model that carries its material itself (`.cga`, `.cdf`), also the
/// file named after the model and the variant number.
///
/// INFERRED from the naming of the archive: records that name their material name these files, and some colours have such a
/// file that no record names. Without it they are drawn as the model's first colour, or as what a sibling node borrows.
fn own_material(path: &str, cls: &str, exists: impl Fn(&str) -> bool) -> Option<String> {
    if path.is_empty() {
        return None;
    }
    let (folder, stem) = split_model(path);
    let class = cls.to_lowercase();
    let lower = stem.to_ascii_lowercase();
    let body = BODY_PREFIXES.iter().find(|p| lower.starts_with(**p));
    let names = body.map(|p| format!("{p}{class}")).into_iter().chain([class.clone()]);
    let files = names.flat_map(|n| {
        [format!("{folder}/{n}{MATERIAL_SUFFIX}"), format!("{folder}/{COLOUR_FOLDER}/{n}{MATERIAL_SUFFIX}")]
    });
    let carries_material = !path.to_ascii_lowercase().ends_with(SKIN_SUFFIX);
    let variant = variant_and_colour(&class)
        .filter(|(v, _)| carries_material && *v != FIRST_VARIANT)
        .map(|(v, _)| format!("{folder}/{stem}_{v}{MATERIAL_SUFFIX}"));
    files.chain(variant).find(|f| exists(f))
}

/// `(class of the first colour, this colour's number)` of a class that is another colour of a set.
fn first_colour_of(cls: &str) -> Option<(String, &str)> {
    let (_, colour) = variant_and_colour(cls)?;
    let stem = &cls[..cls.len() - colour.len()];
    (colour != FIRST_COLOUR).then(|| (format!("{stem}{FIRST_COLOUR}"), colour))
}

/// The palette of colour number `colour` beside the first colour's palette `first`, when there is one.
///
/// INFERRED from the palettes of the archive: the pieces of a set name the palette numbered as their colour, and a few records
/// (backpacks) repeat the first colour's although the numbered palette exists and their set's other pieces name it. The
/// record is not what the game is known to draw in that case.
fn colour_palette(first: &str, colour: &str, exists: impl Fn(&str) -> bool) -> Option<String> {
    let numbered = format!("{}{colour}", first.strip_suffix(FIRST_COLOUR).filter(|s| s.ends_with('_'))?);
    exists(&numbered).then_some(numbered)
}

/// Material file (path with extension, "" = none) of a `.skin` whose record names no material, by the naming of the archive.
///
/// EMPIRICAL: 105 of the 864 listed wearables have a worn `.skin` and no material in any node of the record; for
/// 100 of them the file sits next to the model and is named after the item class or after the model plus the variant digits.  A `.skin` carries
/// no material name itself.  INFERRED: the engine finds the material the same way; the order tried is the model's own name, the class name,
/// model + the last two digit groups of the class, model + the last one.
pub fn convention_material(p4k: &P4k, path: &str, cls: &str) -> String {
    if path.is_empty() || !path.to_lowercase().ends_with(".skin") {
        return String::new();
    }
    let (d, f) = match path.rfind('/') {
        Some(i) => (&path[..i], &path[i + 1..]),
        None => ("", path),
    };
    let stem = &f[..f.len() - 5];
    let pre = if f.chars().nth(1) == Some('_') {
        &f[..2]
    } else {
        ""
    };
    let lc = cls.to_lowercase();
    let toks: Vec<&str> = lc.split('_').collect();
    let nums: Vec<&str> = toks[toks.len().saturating_sub(2)..]
        .iter()
        .copied()
        .filter(|t| !t.is_empty() && t.chars().all(|c| c.is_ascii_digit()))
        .collect();
    let mut cands = vec![stem.to_string(), format!("{}{}", pre, cls)];
    if nums.len() == 2 {
        cands.push(format!("{}_{}_{}", stem, nums[0], nums[1]));
        cands.push(format!("{}_{}", stem, nums[0]));
        // EMPIRICAL: some colours of a set have no file and are the set's first one with another palette.
        cands.push(format!("{}_{}_{}", stem, nums[0], FIRST_COLOUR));
    }
    for c in cands {
        let rel = format!("{}/{}.mtl", d, c);
        if p4k.find_path(&rel, ".mtl").is_some() {
            return rel;
        }
    }
    String::new()
}

/// Display name of a colour variant: the words of its localised name the base's name lacks, else the part of the class name after the common
/// prefix, prettified.
pub fn skin_name(base_name: &str, name: &str, cls: &str, base_cls: &str) -> String {
    let bw: std::collections::HashSet<&str> = base_name.split_whitespace().collect();
    let extra: Vec<&str> = name
        .split_whitespace()
        .filter(|w| !bw.contains(w))
        .collect();
    if !extra.is_empty() {
        return extra.join(" ");
    }
    let (a, b) = (cls.to_lowercase(), base_cls.to_lowercase());
    let n = a.chars().zip(b.chars()).take_while(|(x, y)| x == y).count();
    // whole words: 'rsi_pack_01_01_04' against '..._01_01_01' gives '04', not '4'
    let chars: Vec<char> = cls.chars().collect();
    let al: Vec<char> = a.chars().collect();
    let cut = al[..n.min(al.len())]
        .iter()
        .rposition(|c| *c == '_')
        .map_or(0, |i| i + 1);
    let tail: String = chars[cut.min(chars.len())..].iter().collect();
    let tail = tail.trim_matches('_').to_string();
    let tail = if tail.is_empty() {
        cls.to_string()
    } else {
        tail
    };
    static R: OnceLock<Regex> = OnceLock::new();
    re(r"_+", &R).replace_all(&tail, " ").to_string()
}

/// `[{id, name, material, palette, cls, default}]` of an item: the default look first, then one entry per variant class whose look differs from
/// those before.  `id` is the lower-case class name ("" for the default).
pub fn skins(
    items: &ItemMaterials,
    stats: &ItemStats,
    weapons: &Weapons,
    p4k: &P4k,
    cls: &str,
    variants: &[&Value],
) -> Vec<Value> {
    let Some(base) = look(items, stats, weapons, p4k, cls, "male", true) else {
        return vec![];
    };
    let mut out = vec![
        json!({"id": "", "name": "Default", "material": base["material"], "palette": base["palette"], "cls": cls, "default": true}),
    ];
    let mut seen: Vec<(Value, Value)> = vec![(base["material"].clone(), base["palette"].clone())];
    let bname = stats.identity(cls)["name"]
        .as_str()
        .unwrap_or("")
        .to_string();
    let mut vs: Vec<&&Value> = variants.iter().collect();
    vs.sort_by(|a, b| s(g(a, "cls")).cmp(s(g(b, "cls"))));
    for v in vs {
        let vcls = s(g(v, "cls"));
        let Some(lk) = look(items, stats, weapons, p4k, vcls, "male", true) else {
            continue;
        };
        let mat = if truthy(&lk["material"]) {
            lk["material"].clone()
        } else {
            base["material"].clone()
        };
        let pal = if truthy(&lk["palette"]) {
            lk["palette"].clone()
        } else {
            base["palette"].clone()
        };
        if seen.contains(&(mat.clone(), pal.clone())) {
            continue;
        }
        seen.push((mat.clone(), pal.clone()));
        out.push(json!({"id": vcls.to_lowercase(), "name": skin_name(&bname, s(g(v, "name")), vcls, cls), "material": mat, "palette": pal, "cls": vcls, "default": false}));
    }
    out
}

#[allow(dead_code)]
fn unused(_: Map<String, Value>) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn helmets_backpacks_and_things_nobody_wears_are_not_boxed() {
        assert!(is_boxable("Char_Armor_Torso"));
        assert!(is_boxable("Char_Armor_Undersuit"));
        assert!(is_boxable("Char_Clothing_Feet"));
        assert!(!is_boxable("Char_Armor_Helmet"));
        assert!(!is_boxable("Char_Armor_Backpack"));
        assert!(!is_boxable("Char_Clothing_Backpack"));
        assert!(!is_boxable("Cargo"));
    }

    #[test]
    fn a_packed_wearable_is_its_held_node_or_a_main_node_that_is_a_box() {
        let node = |tag: &str, path: &str| (tag.to_string(), WornNode { path: path.to_string(), ..Default::default() });
        let path = |nodes: &[(String, WornNode)]| packed_node(nodes).map(|n| n.path);
        assert_eq!(path(&[node("main", "a/piece.skin"), node("heldentity", "a/crate_x.cgf")]).as_deref(), Some("a/crate_x.cgf"));
        assert_eq!(path(&[node("main", "a/crate_x.cgf"), node("male", "a/m.skin")]).as_deref(), Some("a/crate_x.cgf"));
        assert_eq!(path(&[node("main", "a/piece.skin"), node("male", "a/m.skin")]), None);
    }

    #[test]
    fn a_class_takes_the_material_file_named_after_it() {
        let among = |files: &'static [&str]| move |f: &str| files.contains(&f);
        let own = own_material("a/m_shirt.skin", "Xx_shirt_01_01_01", among(&["a/m_xx_shirt_01_01_01.mtl"]));
        assert_eq!(own.as_deref(), Some("a/m_xx_shirt_01_01_01.mtl"));
        let own = own_material("a/pack_01.cga", "pack_01_02_01", among(&["a/mtl_var/pack_01_02_01.mtl", "a/pack_01_02.mtl"]));
        assert_eq!(own.as_deref(), Some("a/mtl_var/pack_01_02_01.mtl"), "the class's own name goes first");
        let own = own_material("a/pack_01.cga", "pack_01_02_01", among(&["a/pack_01_02.mtl"]));
        assert_eq!(own.as_deref(), Some("a/pack_01_02.mtl"));
        assert_eq!(own_material("a/pack_01.cga", "pack_01_01_02", among(&["a/pack_01_01.mtl"])), None, "the model's own variant");
        assert_eq!(own_material("a/m_hat_01.skin", "hat_01_02_01", among(&["a/m_hat_01_02.mtl"])), None, "a skin has its own rule");
        assert_eq!(own_material("", "pack_01_02_01", |_| true), None);
    }

    #[test]
    fn another_colour_takes_the_palette_of_its_number() {
        assert_eq!(first_colour_of("set_pack_01_01_04"), Some(("set_pack_01_01_01".to_string(), "04")));
        assert_eq!(first_colour_of("set_pack_01_01_01"), None);
        assert_eq!(first_colour_of("set_pack_01_01_event"), None);
        assert_eq!(colour_palette("brand/x/x_03_01_01", "04", |_| true).as_deref(), Some("brand/x/x_03_01_04"));
        assert_eq!(colour_palette("brand/x/x_03_01_01", "04", |_| false), None);
        assert_eq!(colour_palette("brand/x/x_default", "04", |_| true), None);
    }

    #[test]
    fn an_item_with_no_model_of_its_own_takes_its_preview() {
        let node = |path: &str| WornNode { path: path.into(), material: String::new(), palette_ref: Value::Null };
        let nodes = vec![("main".to_string(), node("")), (PREVIEW_TAG.to_string(), node("can.cgf"))];
        assert_eq!(worn_model(&nodes, "male").0, "can.cgf");
        let worn = vec![("main".to_string(), node("own.cga")), (PREVIEW_TAG.to_string(), node("can.cgf"))];
        assert_eq!(worn_model(&worn, "male").0, "own.cga");
    }

    #[test]
    fn a_model_with_its_own_material_takes_none_from_its_colour_nodes() {
        let node = |material: &str| WornNode { path: "a.cdf".into(), material: material.into(), palette_ref: Value::Null };
        let nodes = vec![("main".to_string(), node("")), ("red01".to_string(), node("red.mtl"))];
        assert_eq!(worn_model(&nodes, "male").1, "", "a colour node is not the default");
        let skin = |material: &str| WornNode { path: "a.skin".into(), ..node(material) };
        let nodes = vec![("male".to_string(), skin("")), ("red01".to_string(), skin("red.mtl"))];
        assert_eq!(worn_model(&nodes, "male").1, "red.mtl");
    }

    #[test]
    fn a_variant_is_the_tagged_node_under_the_sex() {
        let node = |tag: &str, path: &str, sub: Value| serde_json::json!({"Tags": tag, "Geometry": {"Geometry": {"path": path}}, "SubGeometry": sub});
        let geometry = serde_json::json!({"SubGeometry": [
            node("Female", "f.skin", serde_json::json!([node("hat", "f_hat.skin", Value::Null)])),
            node("Male", "m.skin", serde_json::json!([node("hat", "m_hat.skin", Value::Null)])),
        ]});
        let path = |sex, tag| variant_node(&geometry, sex, tag).map(|n| n.path);
        assert_eq!(path("male", "hat").as_deref(), Some("m_hat.skin"));
        assert_eq!(path("female", "HAT").as_deref(), Some("f_hat.skin"));
        assert_eq!(path("male", "cap"), None);
    }
}

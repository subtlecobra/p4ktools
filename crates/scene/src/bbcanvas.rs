//! The picture of an entity's own screen as data: the BuildingBlocks canvas an entity class shows by default, with sizes, colours,
//! images and text resolved, for a viewer to paint (a lift call panel shows `I_Trn_Elevator_Exterior`).
//!
//! Chain (CONFIRMED on the records): the class's `UIBuildingBlocksEntityComponentParams` has `layers`; the layer `_main` has the
//! view `_default` whose `UIGraph_BuildingBlocksContextComponent.canvas` is a `BuildingBlocks_Canvas.*` record.  The canvas has
//! `size`, a `scene` of widgets (parents named by their pointer) and `operations` (bindings that switch widgets on and off).
//!
//! What the data does not say, so what is INFERRED here:
//! * the brand style: the entity has no default style, the canvas lists a dozen brands; one is picked (`pick_brand`) and its palette
//!   is what the `Base` / `Critical` ... colours of the widgets mean;
//! * the order of the palette: `BuildingBlocks_Style.colorStyles` is a plain list, taken to follow `PALETTE_ORDER`;
//! * the Component widgets (`ComponentLabelCaptionPair`, `ComponentGeneralButtonLarge`, `WidgetSeparator`, `WidgetBodyBackground`)
//!   are drawn by style kits that are not in the canvas; only their sizes, texts and styles are given here.
//!
//! The default state: a widget is active as authored, except where an `IsActive` binding takes its value from a tag switch, which
//! gives the switch's default value when no state tag is set.  Text that game code pushes at run time (the location) stays empty, but the widget says under which key (`bind`, the name of the binding), so that a viewer can give it.

use p4k_formats::dcb::{guid_str, Dcb, Value};
use serde_json::{json, Map, Value as Json};
use std::collections::HashMap;

const COMPONENT_NAME: &str = "UIBuildingBlocksEntityComponentParams";
const MAIN_LAYER: &str = "_main";
const DEFAULT_VIEW: &str = "_default";
pub(crate) const CANVAS_STRUCT_PREFIX: &str = "BuildingBlocks_";
const NULL_INDEX: u32 = u32::MAX;
/// Preferred brand: the first brand of the canvas whose style record name starts with this (INFERRED: a station lift).
const PREFERRED_BRAND: &str = "S_UILO";
/// The style record a canvas with no style of its own is drawn with (INFERRED: the preferred brand's, the one lift panels use).
const FALLBACK_STYLE: &str = "BuildingBlocks_Style.S_UILO_A";
/// The names of `BuildingBlocks_ColorStyle.color`, in the order of `BuildingBlocks_Style.colorStyles` (INFERRED).
pub const PALETTE_ORDER: [&str; 17] = [
    "Base",
    "Positive",
    "Moderate",
    "Critical",
    "Accent1",
    "Accent2",
    "Bright",
    "Selected",
    "Disabled",
    "Background",
    "ContactNeutral",
    "ContactParty",
    "ContactPositiveRep",
    "ContactNegativeRep",
    "ContactAgressive",
    "ContactUnknown",
    "MissionObjectives",
];
const PALETTE_COLOUR_MAX: f64 = 255.0;
/// Placeholder text key of a text that game code fills in.
pub(crate) const PLACEHOLDER_KEY: &str = "@LOC_PLACEHOLDER";

/// The text of a key in English and Spanish, `None` for a key the language files do not have.
pub type TextOf<'a> = &'a dyn Fn(&str) -> Option<[String; 2]>;

pub(crate) type Rgba = [f64; 4];

fn num(v: Option<&Value>, default: f64) -> f64 {
    v.and_then(Value::as_f64).unwrap_or(default)
}

fn text(v: Option<&Value>) -> &str {
    v.and_then(Value::as_str).unwrap_or("")
}

fn flag(v: Option<&Value>, default: bool) -> bool {
    match v {
        Some(Value::Bool(b)) => *b,
        _ => default,
    }
}

/// The record a `Ref` value names, `None` for a null reference.  The number in the value is not a record index, the GUID is the
/// reference (CONFIRMED: index 2399 of the lift panel's canvas is another record), so the records are searched by GUID.
fn ref_index(d: &Dcb, v: Option<&Value>) -> Option<usize> {
    match v {
        Some(Value::Ref(i, guid)) if *i != NULL_INDEX => (0..d.n_rec).find(|&r| d.record_guid_bytes(r).is_ok_and(|b| guid_str(b) == *guid)),
        _ => None,
    }
}

fn vec_of(v: Option<&Value>, keys: [&str; 2]) -> [f64; 2] {
    [num(v.and_then(|o| o.get(keys[0])), 0.0), num(v.and_then(|o| o.get(keys[1])), 0.0)]
}

/// The canvas record an entity class shows by default, `None` when the class has no such canvas.
pub fn class_canvas(d: &Dcb, class: &str) -> Option<usize> {
    let rec = d.record(*d.find_records(&format!("EntityClassDefinition.{class}"), true).first()?).ok()?;
    let comp = d.record_components(&rec, &[COMPONENT_NAME], 4).ok()?.into_iter().next()?;
    let layers = comp.get("layers")?.as_list()?;
    let layer = layers.iter().find(|l| text(l.get("layerName")) == MAIN_LAYER).or_else(|| layers.first())?;
    let view = layer.get("views")?.as_list()?.iter().find(|v| text(v.get("name")) == DEFAULT_VIEW).or_else(|| layer.get("defaultView"))?;
    ref_index(d, view.get("component")?.get("canvas"))
}

/// The palette of a style record: `PALETTE_ORDER` name -> colour.
fn palette(d: &Dcb, style: usize) -> HashMap<&'static str, Rgba> {
    let mut out = HashMap::new();
    let Some(list) = d.record(style).ok().and_then(|r| d.record_data(&r, 3).ok()) else { return out };
    for (name, c) in PALETTE_ORDER.iter().zip(list.get("colorStyles").and_then(Value::as_list).unwrap_or(&[])) {
        let col = c.get("color");
        let ch = |k| num(col.and_then(|o| o.get(k)), PALETTE_COLOUR_MAX);
        out.insert(*name, [ch("r"), ch("g"), ch("b"), ch("a") / PALETTE_COLOUR_MAX]);
    }
    out
}

/// The style whose palette the canvas is drawn with, with its short name.  INFERRED: the first brand of the canvas named like
/// `PREFERRED_BRAND`, else its first brand; a canvas with no brands takes its own `style`, else the first of its `defaultStyles`, else the
/// style record `FALLBACK_STYLE`.
fn pick_brand(d: &Dcb, canvas: &Value) -> Option<(usize, String)> {
    let brands: Vec<usize> = canvas.get("brandStyles").and_then(Value::as_list).unwrap_or(&[]).iter().filter_map(|b| ref_index(d, b.get("brandIdentifier"))).collect();
    let name = |i: usize| d.record_name(i).map(|n| n.rsplit('.').next().unwrap_or("").to_string()).unwrap_or_default();
    let own = || {
        let defaults = canvas.get("defaultStyles").and_then(Value::as_list).unwrap_or(&[]);
        std::iter::once(canvas.get("style")).chain(defaults.iter().map(|s| Some(s.get("style").unwrap_or(s)))).find_map(|s| ref_index(d, s))
    };
    let best = brands
        .iter()
        .copied()
        .find(|&i| name(i).starts_with(PREFERRED_BRAND))
        .or_else(|| brands.first().copied())
        .or_else(own)
        .or_else(|| d.find_records(FALLBACK_STYLE, true).first().copied())?;
    Some((best, name(best)))
}

/// A colour element: a palette colour (`ColorStyle`, with its alpha) or a solid colour.  Pointers are followed.
fn colour(d: &Dcb, v: Option<&Value>, pal: &HashMap<&'static str, Rgba>) -> Option<Rgba> {
    colour_of(&d.deref(v?.clone(), 0, 2).ok()?, pal)
}

pub(crate) fn colour_of(v: &Value, pal: &HashMap<&'static str, Rgba>) -> Option<Rgba> {
    match v.as_obj()?.struct_name.as_str() {
        "BuildingBlocks_ColorStyle" => {
            let mut c = *pal.get(text(v.get("color")))?;
            c[3] *= num(v.get("alpha"), 1.0);
            Some(c)
        }
        "BuildingBlocks_ColorSolid" => {
            let c = v.get("color");
            let ch = |k| num(c.and_then(|o| o.get(k)), 0.0);
            Some([ch("r"), ch("g"), ch("b"), ch("a") / PALETTE_COLOUR_MAX])
        }
        _ => None,
    }
}

fn size_of(v: Option<&Value>) -> Json {
    json!({"v": num(v.and_then(|o| o.get("value")), 0.0), "m": text(v.and_then(|o| o.get("behavior")))})
}

/// A label or caption of a Component widget: key, both texts, style name and upper-case flag.
fn label_of(props: Option<&Value>, key_field: &str, loc: TextOf) -> Json {
    let Some(p) = props.filter(|p| flag(p.get("show"), true)) else { return Json::Null };
    let key = text(p.get(key_field));
    // a key that game code fills at run time, or the key of no text, shows nothing by default
    let texts = if key.is_empty() || key == PLACEHOLDER_KEY { None } else { loc(key) };
    let [en, es] = texts.unwrap_or_default();
    json!({"key": key, "en": en, "es": es, "style": text(p.get("style")), "upper": text(p.get("caseModifier")) == "Upper"})
}

/// Widgets switched by a tag switch, by (struct, instance) of the widget pointer: the switch's default value.
fn default_active(d: &Dcb, ops: &[Value]) -> HashMap<(u32, u32), bool> {
    let mut out = HashMap::new();
    for op in ops {
        if op.as_obj().map(|o| o.struct_name.as_str()) != Some("BuildingBlocks_BindingsBooleanField") || text(op.get("field")) != "IsActive" {
            continue;
        }
        let (Some(Value::Weak(ws, wi) | Value::Strong(ws, wi)), Some(input)) = (op.get("widget"), op.get("input")) else { continue };
        let Ok(input) = d.deref(input.clone(), 0, 1) else { continue };
        if input.as_obj().map(|o| o.struct_name.as_str()) == Some("BuildingBlocks_BindingsBooleanFromTagSwitch") {
            out.insert((*ws, *wi), flag(input.get("defaultValue"), false));
        }
    }
    out
}

const FIELD_LABEL_PARAM: &str = "ParamInput0";
const FIELD_CAPTION_PARAM: &str = "ParamInput1";
const OP_LOCALIZED_FIELD: &str = "BuildingBlocks_BindingsLocalizedField";
const OP_STRING_FIELD: &str = "BuildingBlocks_BindingsStringField";
const INPUT_LOCALIZED_VARIABLE: &str = "BuildingBlocks_BindingsLocalizedVariable";
const INPUT_STRING_VARIABLE: &str = "BuildingBlocks_BindingsStringVariable";

/// The key a text variable is read under, `None` for any other input or a variable with no key.
fn variable_key(input: &Value) -> Option<&str> {
    let variable = matches!(input.as_obj().map(|o| o.struct_name.as_str()), Some(INPUT_LOCALIZED_VARIABLE | INPUT_STRING_VARIABLE));
    Some(text(input.get("binding"))).filter(|k| variable && !k.is_empty())
}

/// The text bindings of the widgets, by (struct, instance) of the widget pointer: the key the game pushes the text of a label
/// (`label`) or of a caption (`caption`) under.  INFERRED: the first parameter of a label-and-caption pair is its label and the second
/// its caption (the lift panel's "your location" pair has a placeholder caption and a second parameter bound to the panel's location).
/// Only a text variable read as it is counts; a text computed from other values (a switch, a boolean) is left to the game.
fn text_bindings(d: &Dcb, ops: &[Value]) -> HashMap<(u32, u32), Map<String, Json>> {
    let mut out: HashMap<(u32, u32), Map<String, Json>> = HashMap::new();
    for op in ops {
        let name = op.as_obj().map(|o| o.struct_name.as_str());
        if name != Some(OP_LOCALIZED_FIELD) && name != Some(OP_STRING_FIELD) {
            continue;
        }
        let part = match text(op.get("field")) {
            FIELD_LABEL_PARAM => "label",
            FIELD_CAPTION_PARAM => "caption",
            _ => continue,
        };
        let (Some(Value::Weak(ws, wi) | Value::Strong(ws, wi)), Some(input)) = (op.get("widget"), op.get("input")) else { continue };
        let Ok(input) = d.deref(input.clone(), 0, 1) else { continue };
        if let Some(key) = variable_key(&input) {
            out.entry((*ws, *wi)).or_default().insert(part.into(), json!(key));
        }
    }
    out
}

/// The widgets of a canvas in scene order; `parent` is the position of the parent widget, -1 for a top-level one.
fn widgets(d: &Dcb, canvas: &Value, ids: &[Value], pal: &HashMap<&'static str, Rgba>, loc: TextOf) -> Vec<Json> {
    let items = canvas.get("scene").and_then(Value::as_list).unwrap_or(&[]);
    let ops = canvas.get("operations").and_then(Value::as_list).unwrap_or(&[]);
    let switched = default_active(d, ops);
    let bound = text_bindings(d, ops);
    let pos_of = |id: &Value| ids.iter().position(|x| x == id);
    let key_of = |v: &Value| match v {
        Value::Strong(s, i) | Value::Weak(s, i) => Some((*s, *i)),
        _ => None,
    };
    let mut out = vec![];
    for (n, w) in items.iter().enumerate() {
        let Some(st) = w.as_obj().map(|o| o.struct_name.as_str()) else { continue };
        let kind = st.strip_prefix(CANVAS_STRUCT_PREFIX).unwrap_or(st);
        let sizing = w.get("sizing");
        let parent = w.get("parent").and_then(|p| match p {
            Value::Weak(s, i) | Value::Strong(s, i) if *s != NULL_INDEX => pos_of(&Value::Strong(*s, *i)),
            _ => None,
        });
        let active = ids.get(n).and_then(key_of).and_then(|k| switched.get(&k).copied()).unwrap_or_else(|| flag(w.get("isActive"), true));
        let flex = d.deref(w.get("layoutPolicy").cloned().unwrap_or(Value::Null), 0, 1).ok().filter(|f| text(f.get("direction")) != "");
        let item = d.deref(w.get("layoutPolicyItem").cloned().unwrap_or(Value::Null), 0, 1).ok().filter(|i| i.as_obj().is_some());
        let (grow, shrink) = item.map_or((0.0, 0.0), |i| (num(i.get("growProportion"), 0.0), num(i.get("shrinkProportion"), 0.0)));
        let bg = w.get("background").filter(|b| flag(b.get("enable"), false));
        let pad = w.get("padding");
        let mut o = Map::new();
        o.insert("kind".into(), json!(kind));
        o.insert("name".into(), json!(text(w.get("name"))));
        o.insert("parent".into(), json!(parent.map_or(-1, |p| p as i64)));
        o.insert("active".into(), json!(active));
        o.insert("w".into(), size_of(sizing.and_then(|s| s.get("width"))));
        o.insert("h".into(), size_of(sizing.and_then(|s| s.get("height"))));
        o.insert("pad".into(), json!(["top", "right", "bottom", "left"].map(|k| num(pad.and_then(|p| p.get(k)), 0.0))));
        o.insert("anchor".into(), json!(vec_of(w.get("anchor"), ["x", "y"])));
        o.insert("pivot".into(), json!(vec_of(w.get("pivot"), ["x", "y"])));
        o.insert("pos".into(), json!(vec_of(w.get("position"), ["x", "y"])));
        o.insert("layer".into(), json!(num(w.get("layer"), 0.0)));
        o.insert("alpha".into(), json!(num(w.get("alpha"), 1.0)));
        o.insert("inLayout".into(), json!(flag(w.get("affectsLayout"), true)));
        o.insert("grow".into(), json!(grow));
        o.insert("shrink".into(), json!(shrink));
        o.insert(
            "flex".into(),
            flex.map_or(Json::Null, |f| {
                json!({"dir": text(f.get("direction")), "main": text(f.get("axisJustification")), "cross": text(f.get("crossAxisJustification")),
                       "item": text(f.get("itemAlignment")), "col": num(f.get("columnSpacing"), 0.0), "row": num(f.get("rowSpacing"), 0.0)})
            }),
        );
        // a widget with renderer None draws no background
        o.insert("bg".into(), bg.filter(|_| text(w.get("rendererType")) != "None").and_then(|b| colour(d, b.get("color"), pal)).map_or(Json::Null, |c| json!(c)));
        if kind == "WidgetImage" {
            o.insert("image".into(), json!(text(w.get("imagePath"))));
            o.insert("tint".into(), colour(d, w.get("color"), pal).map_or(Json::Null, |c| json!(c)));
        }
        if kind == "ComponentLabelCaptionPair" {
            let label = label_of(w.get("labelProperties"), "label", loc);
            let caption = label_of(w.get("captionProperties"), "caption", loc);
            // a bound text fills a label that has none of its own (a placeholder), it never replaces a text the canvas gives
            let binds: Map<String, Json> = ids
                .get(n)
                .and_then(key_of)
                .and_then(|k| bound.get(&k))
                .into_iter()
                .flatten()
                .filter(|(part, _)| (if part.as_str() == "label" { &label } else { &caption })["key"] == PLACEHOLDER_KEY)
                .map(|(p, k)| (p.clone(), k.clone()))
                .collect();
            if !binds.is_empty() {
                o.insert("bind".into(), Json::Object(binds));
            }
            o.insert("label".into(), label);
            o.insert("caption".into(), caption);
        }
        if kind == "ComponentGeneralButtonLarge" {
            o.insert("label".into(), label_of(w.get("labelProperties"), "label", loc));
        }
        out.push(Json::Object(o));
    }
    out
}

/// The default picture of the class's canvas as JSON (see the module doc), `None` when the class has no canvas.
pub fn canvas_json(d: &Dcb, class: &str, loc: TextOf) -> Option<Json> {
    let rec_index = class_canvas(d, class)?;
    let rec = d.record(rec_index).ok()?;
    let canvas = d.record_data(&rec, 1).ok()?;
    let top = d.record_data(&rec, 0).ok()?;
    let ids = top.get("scene").and_then(Value::as_list).unwrap_or(&[]).to_vec();
    let (brand_rec, brand) = pick_brand(d, &canvas)?;
    let pal = palette(d, brand_rec);
    let size = canvas.get("size");
    let colours: Map<String, Json> = PALETTE_ORDER.iter().filter_map(|n| pal.get(n).map(|c| (n.to_string(), json!(c)))).collect();
    Some(json!({
        "class": class,
        "canvas": d.record_name(rec_index).ok()?.rsplit('.').next().unwrap_or(""),
        "w": num(size.and_then(|s| s.get("x")), 0.0),
        "h": num(size.and_then(|s| s.get("y")), 0.0),
        "brand": brand,
        "brandInferred": true,
        "palette": colours,
        "widgets": widgets(d, &canvas, &ids, &pal, loc),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn palette_order_has_no_repeats() {
        let mut names = PALETTE_ORDER.to_vec();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), PALETTE_ORDER.len());
    }

    #[test]
    fn solid_and_style_colours_resolve() {
        let pal: HashMap<&'static str, Rgba> = HashMap::from([("Base", [10.0, 20.0, 30.0, 1.0])]);
        let style = Value::Obj(p4k_formats::dcb::Obj {
            struct_name: "BuildingBlocks_ColorStyle".into(),
            fields: vec![("color".into(), Value::Str("Base".into())), ("alpha".into(), Value::Float(0.5))],
        });
        assert_eq!(colour_of(&style, &pal), Some([10.0, 20.0, 30.0, 0.5]));
        let unknown = Value::Obj(p4k_formats::dcb::Obj {
            struct_name: "BuildingBlocks_ColorStyle".into(),
            fields: vec![("color".into(), Value::Str("Nope".into()))],
        });
        assert_eq!(colour_of(&unknown, &pal), None);
        assert_eq!(colour_of(&Value::Null, &pal), None);
    }

    #[test]
    fn labels_resolve_both_languages_and_skip_placeholders() {
        let loc = |k: &str| (k == "@a").then(|| ["Call".to_string(), "Llamar".to_string()]);
        let props = |key: &str, show: bool| {
            Value::Obj(p4k_formats::dcb::Obj {
                struct_name: "P".into(),
                fields: vec![
                    ("show".into(), Value::Bool(show)),
                    ("label".into(), Value::Str(key.into())),
                    ("style".into(), Value::Str("Heading4".into())),
                    ("caseModifier".into(), Value::Str("Upper".into())),
                ],
            })
        };
        let one = label_of(Some(&props("@a", true)), "label", &loc);
        assert_eq!((one["en"].as_str(), one["es"].as_str(), one["upper"].as_bool()), (Some("Call"), Some("Llamar"), Some(true)));
        assert_eq!(label_of(Some(&props(PLACEHOLDER_KEY, true)), "label", &loc)["en"], "");
        assert_eq!(label_of(Some(&props("@missing", true)), "label", &loc)["es"], "");
        assert!(label_of(Some(&props("@a", false)), "label", &loc).is_null());
        assert!(label_of(None, "label", &loc).is_null());
    }

    #[test]
    fn only_a_plain_text_variable_gives_a_key() {
        let obj = |name: &str, binding: &str| Value::Obj(p4k_formats::dcb::Obj { struct_name: name.into(), fields: vec![("binding".into(), Value::Str(binding.into()))] });
        assert_eq!(variable_key(&obj(INPUT_LOCALIZED_VARIABLE, "place.name")), Some("place.name"));
        assert_eq!(variable_key(&obj(INPUT_STRING_VARIABLE, "other")), Some("other"));
        assert_eq!(variable_key(&obj(INPUT_STRING_VARIABLE, "")), None);
        assert_eq!(variable_key(&obj("BuildingBlocks_BindingsLocalizedFromBoolean", "x")), None);
        assert_eq!(variable_key(&Value::Null), None);
    }

    #[test]
    fn sizes_and_vectors_read_with_defaults() {
        let sz = Value::Obj(p4k_formats::dcb::Obj {
            struct_name: "S".into(),
            fields: vec![("value".into(), Value::Float(0.5)), ("behavior".into(), Value::Str("Percent".into()))],
        });
        assert_eq!(size_of(Some(&sz)), json!({"v": 0.5, "m": "Percent"}));
        assert_eq!(size_of(None), json!({"v": 0.0, "m": ""}));
        assert_eq!(vec_of(None, ["x", "y"]), [0.0, 0.0]);
    }
}

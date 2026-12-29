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
//! What is drawn (INFERRED: the data gives the pieces, not which one an idle screen shows): a canvas that holds a sub-canvas
//! with `Attract` in its name shows that one (a kiosk nobody uses), otherwise the canvas itself.  The style entries of the brand
//! the class names (`defaultStyle`, else the picked one) are applied to the widgets (switch them on and off, give pictures,
//! texts, sizes, places and nested canvases), and the widgets of nested canvases are listed under the widget that holds them;
//! popups, dialogs and error overlays are left out.
//!
//! The default state: a widget is active as authored, except where an `IsActive` binding says otherwise for the states the class's
//! interaction state machine starts in (CONFIRMED on the records: a tag switch reads `StateType.<type>.TagGUID`, a flag
//! `state.<type>.<name>`); a tag switch of a state the class does not give takes its default value.  Text that game code pushes at run
//! time (the location) stays empty, but the widget says under which key (`bind`, the name of the binding), so that a viewer can give it.
//!
//! A key may end in the states a viewer knows the entity to be in (`~` and hashes in hex, oldest first), each the CRC-32 of a
//! state's name in lower case, as the game sends it over the network.  A hash that names a state of one state type of the class's
//! machine makes that the state the screen is drawn in; one that names none, or states of several types, is left out.
//!
//! A digital sign shows the canvas its component names (`DigitalSignageComponentParams.defaultCanvas`), since the canvas of its view
//! is an empty frame.  A list whose data the canvas holds itself (static
//! variables) is given its rows; one the game fills stays empty.  Not drawn: the templates a list makes its rows from (their parent is no widget of the scene), a designer's
//! helpers (see `is_helper`), the choices of one place only the running game picks between (see `alternatives`), and a screen where nothing is left to draw, which the class then does not have.

use p4k_formats::dcb::{guid_str, Dcb, Obj, Value};
use p4k_formats::xmlq::crc32_str;
use regex::Regex;
use serde_json::{json, Map, Value as Json};
use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

const COMPONENT_NAME: &str = "UIBuildingBlocksEntityComponentParams";
const WEAPON_COMPONENT: &str = "SCItemWeaponComponentParams";
const SIGNAGE_COMPONENT: &str = "DigitalSignageComponentParams";
const STATE_COMPONENT: &str = "SInteractionStateMachineParams";
/// The state types of a state machine whose flags a canvas reads by name.
const METHOD_STATES: &str = "States";
/// The bindings a canvas reads the states under: the tag of a state type's state, and a flag per state.
const TAG_BINDING: (&str, &str) = ("statetype.", ".tagguid");
const FLAG_BINDING: &str = "state.";
const INPUT_TAG_SWITCH: &str = "BuildingBlocks_BindingsBooleanFromTagSwitch";
const INPUT_INVERT: &str = "BuildingBlocks_BindingsBooleanInvert";
const INPUT_AND: &str = "BuildingBlocks_BindingsBooleanEvaluateAnd";
const INPUT_OR: &str = "BuildingBlocks_BindingsBooleanEvaluateOr";
const INPUT_FLAG: &str = "BuildingBlocks_BindingsBooleanVariable";
/// The flag that hides a door panel's button and state icon, in lower case: not set unless the game says so (INFERRED: the button is
/// there as authored).
const HIDE_DOOR_BUTTON: &str = "ui_hidedoorbutton";
const INPUT_NUMBER_OF_FLAG: &str = "BuildingBlocks_BindingsIntegerFromBoolean";
const INPUT_ARITHMETIC: &str = "BuildingBlocks_BindingsIntegerArithmatic";
const INPUT_TEXT_SWITCH: &str = "BuildingBlocks_BindingsLocalizationFromIntegerSwitch";
const ADD: &str = "Add";
/// How deep the inputs of a binding are read.
const BINDING_DEPTH: usize = 6;
/// A text switch hangs deeper: switch, sum, number, flags.
const SWITCH_DEPTH: usize = 10;
/// The name starts of the widgets a designer keeps beside the screen.
const HELPER_PREFIXES: [&str; 3] = ["_", "REF", "DEBUG"];
/// The part of a text key that marks a debug text, in lower case.
const DEBUG_KEY: &str = "debug";
const WIDGET_DISPLAY: &str = "DisplayWidget";
/// The width and height the editor gives a new widget.
const NEW_WIDGET_SIZE: f64 = 64.0;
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
/// The part of a sub-canvas's name that marks the screen of a kiosk nobody uses.
const ATTRACT_NAME: &str = "Attract";
/// Sub-canvases with one of these in their name are dialogs shown on demand, never by default.
const HIDDEN_CANVASES: [&str; 7] = [
    "Popup",
    "PopUp",
    "Modal",
    "Offline",
    "Tooltip",
    "ContextMenu",
    "Confirm",
];
/// How many canvases deep nested canvases are read.
const MAX_CANVAS_DEPTH: usize = 4;
/// A widget that a looping animation shows for less than this share of its cycle is a passing effect, left out of the still picture.
const PASSING_SHARE: f64 = 0.5;
/// An alpha above this shows the widget.
const SHOWN_ALPHA: f64 = 0.05;
const WIDGET_CANVAS: &str = "WidgetCanvas";
const WIDGET_BODY: &str = "WidgetBodyBackground";
const WIDGET_TEXT: &str = "WidgetText";
/// The binding key of the rounds on a weapon's screen, and of the same written with at least two digits (the canvases that bind the count
/// through a localized integer ask for `defaultNZeros` 2).
pub const AMMO_KEY: &str = "weapon.ammo";
pub const AMMO_PADDED_KEY: &str = "weapon.ammo.2";
/// The end of the names of the displays that bind the count that way (CONFIRMED on the records: the LMGs' `*_ammo_display`).
const AMMO_DISPLAY_SUFFIX: &str = "_ammo_display";
/// A text of a weapon's screen with one of these keys is the maker's name, which is always there.
const MAKER_KEY_PREFIX: &str = "@manufacturer_";
/// The text the ASAD rifle's count is authored with.
const ZEROS_KEY: &str = "@text_ui_units_000";
const AMMO_WORD: &str = "ammo";
/// The widgets named like the count that are not it: the ghost zeros behind it.
const NOT_AMMO_WORD: &str = "zero";
const WIDGET_TEXT_FIELD: &str = "WidgetTextField";
const WIDGET_IMAGE: &str = "WidgetImage";
const WIDGET_SHAPE: &str = "WidgetCustomShape";
const WIDGET_CIRCLE: &str = "WidgetCircle";
const LABEL_PAIR: &str = "ComponentLabelCaptionPair";
const BUTTON_PREFIX: &str = "ComponentGeneralButton";
const LIST_ITEM: &str = "ComponentGeneralListItem";
const WIDGET_SEPARATOR: &str = "WidgetSeparator";
/// The tags a component has by its kind, which style conditions ask for (`general-button-primary`, `general-button-secondary`;
/// INFERRED from the names of the tags).
const KIND_TAGS: [(&str, &str); 2] = [
    (BUTTON_PREFIX, "1d21c62c-0169-47eb-b715-2e6a64ce2ed3"),
    (
        "ComponentGeneralButtonSecondary",
        "cf236683-1f17-41ee-a0d2-0e23c5f1c552",
    ),
];
const MODIFIER_PREFIX: &str = "BuildingBlocks_FieldModifier";
const CONDITION_PREFIX: &str = "BuildingBlocks_StyleSelectorCondition";
/// The direction of an animation that runs there and back.
const ALTERNATE: &str = "Alternate";
/// The type a `Type` condition gives a text (a text field's own text is one).
const TEXT_TYPE: &str = "Text";
/// Placeholder text key of a text that game code fills in.
pub(crate) const PLACEHOLDER_KEY: &str = "@LOC_PLACEHOLDER";

/// The text of a key in English and Spanish, its line breaks as such; `None` for a key the language files do not have.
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
        Some(Value::Ref(i, guid)) if *i != NULL_INDEX => {
            (0..d.n_rec).find(|&r| d.record_guid_bytes(r).is_ok_and(|b| guid_str(b) == *guid))
        }
        _ => None,
    }
}

fn vec_of(v: Option<&Value>, keys: [&str; 2]) -> [f64; 2] {
    [
        num(v.and_then(|o| o.get(keys[0])), 0.0),
        num(v.and_then(|o| o.get(keys[1])), 0.0),
    ]
}

/// What an entity class says about its screen.
struct Screen {
    canvas: usize,
    /// the style record its component names
    style: Option<usize>,
    states: States,
    /// The class is a weapon: the screen is its ammo counter.
    weapon: bool,
}

/// The screen an entity class shows, `None` without a canvas.  The view is `_default`, else the layer's default view, else its
/// first one (a commodity kiosk names none: `Attract`, `Open`); a sign's own canvas comes before its view's.
fn class_screen(
    d: &Dcb,
    class: &str,
    recorded: &[u32],
    placed: Option<usize>,
    resolve: &dyn Fn(Option<&Value>) -> Option<usize>,
) -> Option<Screen> {
    let rec = d
        .record(
            *d.find_records(&format!("EntityClassDefinition.{class}"), true)
                .first()?,
        )
        .ok()?;
    let component = |name| {
        d.record_components(&rec, &[name], 5)
            .ok()
            .and_then(|c| c.into_iter().next())
    };
    let comp = component(COMPONENT_NAME)?;
    let layers = comp.get("layers")?.as_list()?;
    let layer = layers
        .iter()
        .find(|l| text(l.get("layerName")) == MAIN_LAYER)
        .or_else(|| layers.first())?;
    let views = layer.get("views").and_then(Value::as_list).unwrap_or(&[]);
    let view = views
        .iter()
        .find(|v| text(v.get("name")) == DEFAULT_VIEW)
        .or_else(|| {
            layer
                .get("defaultView")
                .filter(|v| v.get("component").is_some())
        })
        .or_else(|| views.first())?;
    let sign = component(SIGNAGE_COMPONENT).and_then(|c| resolve(c.get("defaultCanvas")));
    let canvas = placed
        .or(sign)
        .or_else(|| resolve(view.get("component")?.get("canvas")))?;
    let states = component(STATE_COMPONENT)
        .map(|m| States::of(&m, recorded))
        .unwrap_or_default();
    Some(Screen {
        canvas,
        style: resolve(comp.get("defaultStyle")),
        states,
        weapon: component(WEAPON_COMPONENT).is_some(),
    })
}

/// The states a class's state machine starts in, by state type.
#[derive(Default)]
struct States {
    /// the UI tag of the starting state, of the state types that have one
    tags: HashMap<String, String>,
    /// the name of the starting state, of the state types read as flags
    names: HashMap<String, String>,
}

/// The states of a state type, by the hash a recorded state is told by (see the module doc).
fn state_of(kind: &Value, hash: u32) -> Option<&Value> {
    kind.get("States")
        .and_then(Value::as_list)
        .unwrap_or(&[])
        .iter()
        .find(|s| crc32_str(&text(s.get("StateName")).to_ascii_lowercase()) == hash)
}

impl States {
    fn of(machine: &Value, recorded: &[u32]) -> States {
        let mut out = States::default();
        let types = machine
            .get("StateTypes")
            .and_then(Value::as_list)
            .unwrap_or(&[]);
        let mut now: Vec<Option<&Value>> = types.iter().map(|t| t.get("DefaultState")).collect();
        for &hash in recorded {
            let mut named = types
                .iter()
                .enumerate()
                .filter_map(|(i, t)| state_of(t, hash).map(|s| (i, s)));
            if let (Some((i, state)), None) = (named.next(), named.next()) {
                now[i] = Some(state);
            }
        }
        for (t, start) in types.iter().zip(now) {
            let (kind, Some(start)) = (text(t.get("StateTypeName")), start) else {
                continue;
            };
            if let Some(tag) = start
                .get("uiBindingsTag")
                .and_then(ref_guid)
                .filter(|g| g.chars().any(|c| c != '0' && c != '-'))
            {
                out.tags.insert(kind.to_ascii_lowercase(), tag.into());
            }
            if text(t.get("bindingsMethod")) == METHOD_STATES
                && !text(start.get("StateName")).is_empty()
            {
                out.names.insert(
                    kind.to_ascii_lowercase(),
                    text(start.get("StateName")).into(),
                );
            }
        }
        out
    }

    /// What a boolean binding input gives at the start, `None` when only the running game says.
    fn value(&self, input: &Value) -> Option<bool> {
        let parts = || {
            input
                .get("inputs")
                .and_then(Value::as_list)
                .unwrap_or(&[])
                .iter()
                .map(|i| self.value(i))
        };
        // `all` of the parts, or with `any` set any of them, unknown parts left open
        let joined = |any: bool| {
            let values: Vec<_> = parts().collect();
            if values.contains(&Some(any)) {
                Some(any)
            } else {
                values.iter().all(Option::is_some).then_some(!any)
            }
        };
        match input.as_obj()?.struct_name.as_str() {
            INPUT_TAG_SWITCH => {
                let default = flag(input.get("defaultValue"), false);
                // the canvases write the binding in either case
                let key =
                    text(input.get("input").and_then(|i| i.get("binding"))).to_ascii_lowercase();
                let kind = key
                    .split_once(TAG_BINDING.0)
                    .and_then(|(_, k)| k.strip_suffix(TAG_BINDING.1));
                let tag = kind.and_then(|k| self.tags.get(k));
                let excepted = tag.is_some_and(|t| {
                    input
                        .get("exceptions")
                        .and_then(Value::as_list)
                        .unwrap_or(&[])
                        .iter()
                        .filter_map(ref_guid)
                        .any(|g| g == t)
                });
                Some(default != excepted)
            }
            INPUT_INVERT => input.get("input").and_then(|i| self.value(i)).map(|v| !v),
            INPUT_AND => joined(false),
            INPUT_OR => joined(true),
            INPUT_FLAG => {
                let binding = text(input.get("binding"));
                if binding.eq_ignore_ascii_case(HIDE_DOOR_BUTTON) {
                    return Some(false);
                }
                let (kind, state) = binding.split_once(FLAG_BINDING)?.1.split_once('.')?;
                self.names
                    .get(&kind.to_ascii_lowercase())
                    .map(|start| start.eq_ignore_ascii_case(state))
            }
            _ => None,
        }
    }

    /// What a whole number computed from flags gives for a screen nobody uses, where a flag the states leave open is not set
    /// (INFERRED: nothing is running); `None` for a number only the running game has.
    fn number(&self, input: &Value) -> Option<i64> {
        match input.as_obj()?.struct_name.as_str() {
            INPUT_NUMBER_OF_FLAG => {
                let set = input
                    .get("input")
                    .and_then(|i| self.value(i))
                    .unwrap_or(false);
                let (computed, fixed) = if set {
                    ("inputTrue", "isTrue")
                } else {
                    ("inputFalse", "isFalse")
                };
                input
                    .get(computed)
                    .and_then(|i| self.number(i))
                    .or_else(|| input.get(fixed)?.as_f64().map(|n| n as i64))
            }
            // the sum of the two inputs, or of the one there is and the amount
            INPUT_ARITHMETIC if text(input.get("type")) == ADD => {
                let side = |k: &str| {
                    input
                        .get(k)
                        .filter(|i| i.as_obj().is_some())
                        .map(|i| self.number(i))
                };
                match (side("inputL"), side("inputR")) {
                    (Some(l), Some(r)) => l?.checked_add(r?),
                    (Some(one), None) | (None, Some(one)) => {
                        one?.checked_add(input.get("amount")?.as_f64()? as i64)
                    }
                    (None, None) => None,
                }
            }
            _ => None,
        }
    }

    /// The text key a switch on such a number picks at the start.
    fn switched_text<'a>(&self, input: &'a Value) -> Option<&'a str> {
        if input.as_obj()?.struct_name != INPUT_TEXT_SWITCH {
            return None;
        }
        let n = self.number(input.get("input")?)?;
        let cases = input.get("values").and_then(Value::as_list).unwrap_or(&[]);
        let case = cases
            .iter()
            .find(|c| c.get("first").and_then(Value::as_f64) == Some(n as f64));
        Some(text(case.map_or_else(
            || input.get("defaultValue"),
            |c| c.get("second"),
        )))
        .filter(|k| !k.is_empty())
    }
}

/// The canvas record an entity class shows by default, `None` when the class has no such canvas.
pub fn class_canvas(d: &Dcb, class: &str) -> Option<usize> {
    class_screen(d, class, &[], None, &|v| ref_index(d, v)).map(|s| s.canvas)
}

/// The GUID a reference value holds, `None` for a null one.
fn ref_guid(v: &Value) -> Option<&str> {
    match v {
        Value::Ref(i, guid) if *i != NULL_INDEX => Some(guid),
        _ => None,
    }
}

/// The records by GUID, so that the many references of a canvas and its styles are not each searched through the whole database.
fn guid_index(d: &Dcb) -> HashMap<String, usize> {
    (0..d.n_rec)
        .filter_map(|r| Some((guid_str(d.record_guid_bytes(r).ok()?), r)))
        .collect()
}

/// The palette of a style record: `PALETTE_ORDER` name -> colour.
fn palette(d: &Dcb, style: usize) -> HashMap<&'static str, Rgba> {
    let mut out = HashMap::new();
    let Some(list) = d.record(style).ok().and_then(|r| d.record_data(&r, 3).ok()) else {
        return out;
    };
    for (name, c) in PALETTE_ORDER.iter().zip(
        list.get("colorStyles")
            .and_then(Value::as_list)
            .unwrap_or(&[]),
    ) {
        let col = c.get("color");
        let ch = |k| num(col.and_then(|o| o.get(k)), PALETTE_COLOUR_MAX);
        out.insert(
            *name,
            [ch("r"), ch("g"), ch("b"), ch("a") / PALETTE_COLOUR_MAX],
        );
    }
    out
}

/// The style whose palette the canvas is drawn with, with its short name.  INFERRED: the first brand of the canvas named like
/// `PREFERRED_BRAND`, else its first brand; a canvas with no brands takes its own `style`, else the first of its `defaultStyles`, else the
/// style record `FALLBACK_STYLE`.
fn pick_brand(
    d: &Dcb,
    canvas: &Value,
    resolve: &dyn Fn(Option<&Value>) -> Option<usize>,
) -> Option<(usize, String)> {
    let brands: Vec<usize> = canvas
        .get("brandStyles")
        .and_then(Value::as_list)
        .unwrap_or(&[])
        .iter()
        .filter_map(|b| resolve(b.get("brandIdentifier")))
        .collect();
    let name = |i: usize| {
        d.record_name(i)
            .map(|n| n.rsplit('.').next().unwrap_or("").to_string())
            .unwrap_or_default()
    };
    let own = || {
        let defaults = canvas
            .get("defaultStyles")
            .and_then(Value::as_list)
            .unwrap_or(&[]);
        std::iter::once(canvas.get("style"))
            .chain(defaults.iter().map(|s| Some(s.get("style").unwrap_or(s))))
            .find_map(resolve)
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

/// A size with the value and the behaviour a style gave, each in place of the widget's own, and fixed sizes scaled.
fn size_of(
    v: Option<&Value>,
    value: Option<&Value>,
    behaviour: Option<&Value>,
    scale: f64,
) -> Json {
    let m = behaviour
        .and_then(Value::as_str)
        .unwrap_or_else(|| text(v.and_then(|o| o.get("behavior"))));
    let n = num(value.or_else(|| v.and_then(|o| o.get("value"))), 0.0);
    json!({"v": if m == "Fixed" { n * scale } else { n }, "m": m})
}

/// A shape of a vector picture names the palette colour it is drawn in by its id: `colorstyle:<name>_opacity:<percent>` (the
/// colon can be written `_x3A_`).
const COLOURED_SHAPE: &str = r#"<[a-zA-Z]+\s[^<>]*?id="colorstyle(?::|_x3A_)([A-Za-z0-9]+?)_opacity(?::|_x3A_)(\d+)[^"]*"[^<>]*?>"#;
const PERCENT: f64 = 100.0;
/// The paint attributes of such a shape that the palette colour replaces.
const PAINT: &str = r#"\s(fill|stroke|fill-opacity|stroke-opacity)="([^"]*)""#;
const NO_PAINT: &str = "none";

/// A vector picture with its shapes in the palette colours their ids name (`colour` gives a name's colour); `None` when no
/// shape changes.
pub fn recolour_svg(svg: &str, colour: impl Fn(&str) -> Option<Rgba>) -> Option<String> {
    static SHAPE: OnceLock<Regex> = OnceLock::new();
    static ATTRIBUTE: OnceLock<Regex> = OnceLock::new();
    let shape = SHAPE.get_or_init(|| Regex::new(COLOURED_SHAPE).unwrap());
    let attribute = ATTRIBUTE.get_or_init(|| Regex::new(PAINT).unwrap());
    let mut changed = false;
    let out = shape.replace_all(svg, |m: &regex::Captures| {
        let (tag, percent) = (&m[0], m[2].parse::<f64>().unwrap_or(PERCENT));
        let Some(c) = colour(&m[1]) else {
            return tag.to_string();
        };
        changed = true;
        // what the shape paints stays what it painted: its line only when it has no fill
        let paints = |name: &str| {
            attribute
                .captures_iter(tag)
                .find(|a| &a[1] == name)
                .map(|a| a[2] != *NO_PAINT)
        };
        let (fill, stroke) = (
            paints("fill") != Some(false),
            paints("stroke") == Some(true),
        );
        let rgb = format!("rgb({},{},{})", c[0].round(), c[1].round(), c[2].round());
        let opacity = c[3] * percent / PERCENT;
        let mut paint = if fill {
            format!(r#" fill="{rgb}" fill-opacity="{opacity}""#)
        } else {
            format!(r#" fill="{NO_PAINT}""#)
        };
        if stroke {
            paint.push_str(&format!(r#" stroke="{rgb}" stroke-opacity="{opacity}""#));
        }
        let bare = attribute.replace_all(tag, "");
        let end = if bare.ends_with("/>") {
            bare.len() - 2
        } else {
            bare.len() - 1
        };
        format!("{}{paint}{}", &bare[..end], &bare[end..])
    });
    changed.then(|| out.into_owned())
}

/// Adds to a size of `size_of` the least and the most the widget's `sizing` enables on that axis (`Width` or `Height`), as `min` and
/// `max` sizes of their own; fixed ones scaled.
pub(crate) fn with_limits(mut size: Json, sizing: Option<&Value>, axis: &str, scale: f64) -> Json {
    for (field, bound) in [("min", "Min"), ("max", "Max")] {
        if sizing.and_then(|s| s.get(&format!("enable{bound}{axis}"))) == Some(&Value::Bool(true)) {
            size[field] = size_of(
                sizing.and_then(|s| s.get(&format!("{field}{axis}"))),
                None,
                None,
                scale,
            );
        }
    }
    size
}

/// What the style entries of a canvas give a widget, by field name.
type Given = HashMap<String, Value>;

/// The parts of a widget the style conditions look at.
struct Face<'a> {
    kind: &'a str,
    tags: Vec<&'a str>,
    parent: Option<usize>,
}

/// The object a pointer or an element of a class array names, with `depth` more levels of its own pointers read; other values as they are.
fn read(d: &Dcb, v: &Value, depth: usize) -> Option<Value> {
    match v {
        Value::Strong(s, i) | Value::Weak(s, i) | Value::ClassRef(s, i) if *s != NULL_INDEX => {
            d.read_instance(*s as usize, *i as usize, 0, depth).ok()
        }
        v => Some(v.clone()),
    }
}

/// Whether one condition holds for the widget `face`, whose parents are in `all`.
fn holds(d: &Dcb, c: &Value, face: &Face, all: &[Face]) -> bool {
    let Some(c) = read(d, c, 1) else { return false };
    let Some(name) = c.as_obj().map(|o| o.struct_name.as_str()) else {
        return false;
    };
    let has = |v: Option<&Value>| v.and_then(ref_guid).is_some_and(|g| face.tags.contains(&g));
    let list = |k: &str| c.get(k).and_then(Value::as_list).unwrap_or(&[]).to_vec();
    let all_of = |conditions: &[Value], f: &Face| conditions.iter().all(|x| holds(d, x, f, all));
    match name.strip_prefix(CONDITION_PREFIX).unwrap_or(name) {
        "Tag" => has(c.get("tag")),
        "NotTag" => !has(c.get("tag")),
        "AllOfTag" => list("tags").iter().all(|t| has(Some(t))),
        "Type" => text(c.get("type")) == face.kind.strip_prefix("Widget").unwrap_or(face.kind),
        "AnyOfCondition" => list("conditions").iter().any(|x| holds(d, x, face, all)),
        "Parent" => face
            .parent
            .and_then(|p| all.get(p))
            .is_some_and(|p| all_of(&list("conditions"), p)),
        "Ancestor" => {
            let (conditions, breaks) = (list("conditions"), list("breakConditions"));
            let mut at = face.parent;
            while let Some(p) = at.and_then(|p| all.get(p)) {
                if all_of(&conditions, p) {
                    return true;
                }
                if !breaks.is_empty() && all_of(&breaks, p) {
                    break;
                }
                at = p.parent;
            }
            false
        }
        _ => false,
    }
}

/// A flex layout policy as the pages take it, its spacings times `scale`; `wrap` is left empty when the caller does not break lines.
pub(crate) fn flex_json(f: &Value, scale: f64, wrap: bool) -> Json {
    json!({"dir": text(f.get("direction")), "main": text(f.get("axisJustification")), "cross": text(f.get("crossAxisJustification")),
           "item": text(f.get("itemAlignment")), "col": num(f.get("columnSpacing"), 0.0) * scale, "row": num(f.get("rowSpacing"), 0.0) * scale,
           "wrap": if wrap { text(f.get("wrap")) } else { "" }})
}

/// The kinds of typed modifier values: how the name of the value's struct ends, and the field it writes.
const TYPED_FIELDS: [(&str, &str); 17] = [
    ("CanvasReferenceRecord", "canvas"),
    ("FontStyleRecord", "FontStyle"),
    // a limit's behaviour ends like the size's own
    ("MinWidthBehavior", "MinWidthBehavior"),
    ("MaxWidthBehavior", "MaxWidthBehavior"),
    ("WidthBehavior", "WidthBehavior"),
    ("HeightBehavior", "HeightBehavior"),
    ("ModularKitCaseModifier", "ModularKitCaseModifier"),
    ("CaseModifier", "CaseModifier"),
    ("SvgScalingBehavior", "SvgScalingBehavior"),
    ("ImageScalingBehavior", "ImageScalingBehavior"),
    ("FlexDirection", "FlexDirection"),
    ("FlexCrossAxisJustification", "FlexCrossAxisJustification"),
    ("FlexAxisJustification", "FlexAxisJustification"),
    ("FlexItemAlignment", "FlexItemAlignment"),
    ("FlexWrap", "FlexWrap"),
    ("HorizontalAlignment", "HorizontalAlignment"),
    ("VerticalAlignment", "VerticalAlignment"),
];

/// The field a typed modifier value writes and what it writes there: the value's struct says which field it is.
pub(crate) fn enumerated_field(typed: &Value) -> Option<(&'static str, &Value)> {
    let kind = typed.as_obj().map_or("", |o| o.struct_name.as_str());
    let field = TYPED_FIELDS.iter().find(|(end, _)| kind.ends_with(end))?.1;
    Some((field, typed.get("value")?))
}

/// Puts what one modifier sets into `out`, under its field's name.
fn apply(d: &Dcb, modifier: &Value, out: &mut Given) {
    let Some(m) = read(d, modifier, 3) else {
        return;
    };
    let Some(name) = m.as_obj().map(|o| o.struct_name.as_str()) else {
        return;
    };
    match name.strip_prefix(MODIFIER_PREFIX).unwrap_or(name) {
        "Boolean" | "Number" | "String" | "Localization" => {
            if let Some(v) = m.get("value") {
                out.insert(text(m.get("field")).to_string(), v.clone());
            }
        }
        "Color" => {
            if let Some(v) = m.get("color") {
                out.insert(text(m.get("field")).to_string(), v.clone());
            }
        }
        // the field is itself the typed value: its struct says which field it is
        "Enumerated" | "RecordRef" => {
            let Some(f) = m.get("field").and_then(|f| read(d, f, 2)) else {
                return;
            };
            if let Some((field, v)) = enumerated_field(&f) {
                out.insert(field.to_string(), v.clone());
            }
        }
        _ => {}
    }
}

/// The style entries of the brand's styles in a canvas, as (condition lists, modifiers).
fn style_entries(
    d: &Dcb,
    canvas: &Value,
    brand: usize,
    resolve: &dyn Fn(Option<&Value>) -> Option<usize>,
) -> Vec<(Vec<Value>, Vec<Value>)> {
    let brands = canvas
        .get("brandStyles")
        .and_then(Value::as_list)
        .unwrap_or(&[]);
    let chosen = brands
        .iter()
        .find(|b| resolve(b.get("brandIdentifier")) == Some(brand));
    let list = |v: &Value, k: &str| v.get(k).and_then(Value::as_list).unwrap_or(&[]).to_vec();
    chosen
        .map(|b| list(b, "entries"))
        .unwrap_or_default()
        .iter()
        .filter_map(|e| read(d, e, 1))
        .map(|e| (list(&e, "conditionsList"), list(&e, "modifiers")))
        .collect()
}

/// What the entries that hold for `face` set.
fn styled(d: &Dcb, entries: &[(Vec<Value>, Vec<Value>)], face: &Face, all: &[Face]) -> Given {
    let mut out = Given::new();
    for (lists, modifiers) in entries {
        let matched = lists.iter().any(|l| {
            let Some(l) = read(d, l, 1) else { return false };
            let conditions = l.get("conditions").and_then(Value::as_list).unwrap_or(&[]);
            !conditions.is_empty() && conditions.iter().all(|c| holds(d, c, face, all))
        });
        if matched {
            modifiers.iter().for_each(|m| apply(d, m, &mut out));
        }
    }
    out
}

/// A label or caption of a Component widget: key, both texts, style name and upper-case flag.
fn label_of(props: Option<&Value>, key_field: &str, loc: TextOf) -> Json {
    let Some(p) = props.filter(|p| flag(p.get("show"), true)) else {
        return Json::Null;
    };
    let key = text(p.get(key_field));
    // a key that game code fills at run time, or the key of no text, shows nothing by default
    let texts = if key.is_empty() || key == PLACEHOLDER_KEY {
        None
    } else {
        loc(key)
    };
    let [en, es] = texts.unwrap_or_default();
    json!({"key": key, "en": en, "es": es, "style": text(p.get("style")), "upper": text(p.get("caseModifier")) == "Upper"})
}

/// A label or caption left to the game (a placeholder) with the text a switch picks at the start, in the label's own style.
fn picked(
    mut label: Json,
    widget: Option<(u32, u32)>,
    part: &'static str,
    keys: &HashMap<((u32, u32), &'static str), String>,
    loc: TextOf,
) -> Json {
    let key = widget
        .and_then(|w| keys.get(&(w, part)))
        .filter(|_| label["key"] == PLACEHOLDER_KEY);
    if let Some(key) = key {
        let [en, es] = loc(key).unwrap_or_default();
        label["key"] = json!(key);
        label["en"] = json!(en);
        label["es"] = json!(es);
    }
    label
}

/// A text of its own (a `Text` widget, or one a style gives): its key, both texts and upper-case flag.
fn text_of_widget(key: &str, upper: bool, loc: TextOf) -> Json {
    let [en, es] = if key.is_empty() || key == PLACEHOLDER_KEY {
        [String::new(), String::new()]
    } else {
        loc(key).unwrap_or_default()
    };
    json!({"key": key, "en": en, "es": es, "style": "", "upper": upper})
}

/// What a widget that writes a text carries beside its label: the text's colour (the painter's default without one), alignment and
/// size in canvas units (the label style's without one).
fn lettering(o: &mut Map<String, Json>, colour: Option<Rgba>, align: &str, size: f64) {
    if let Some(c) = colour {
        o.insert("color".into(), json!(c));
    }
    o.insert("textAlign".into(), json!(align));
    if size > 0.0 {
        o.insert("size".into(), json!(size));
    }
}

/// Widgets switched by a binding, by (struct, instance) of the widget pointer: what it gives in the starting `states`, `None` when
/// only the running game says (no power, an override).
fn default_active(d: &Dcb, ops: &[Value], states: &States) -> HashMap<(u32, u32), Option<bool>> {
    let mut out = HashMap::new();
    for op in ops {
        if op.as_obj().map(|o| o.struct_name.as_str())
            != Some("BuildingBlocks_BindingsBooleanField")
            || text(op.get("field")) != "IsActive"
        {
            continue;
        }
        let (Some(Value::Weak(ws, wi) | Value::Strong(ws, wi)), Some(input)) =
            (op.get("widget"), op.get("input"))
        else {
            continue;
        };
        let Ok(input) = d.deref(input.clone(), 0, BINDING_DEPTH) else {
            continue;
        };
        out.insert((*ws, *wi), states.value(&input));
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
    let variable = matches!(
        input.as_obj().map(|o| o.struct_name.as_str()),
        Some(INPUT_LOCALIZED_VARIABLE | INPUT_STRING_VARIABLE)
    );
    Some(text(input.get("binding"))).filter(|k| variable && !k.is_empty())
}

/// The share of its cycle in which an animation with these (moment 0 to 1, alpha) keyframes shows its widget: the alpha runs
/// straight from one keyframe to the next and holds before the first and after the last.
fn shown_share(keys: &[(f64, f64)]) -> f64 {
    let (Some(first), Some(last)) = (keys.first(), keys.last()) else {
        return 1.0;
    };
    let span = |from: f64, to: f64, a: f64, b: f64| {
        let len = (to - from).max(0.0);
        match (a > SHOWN_ALPHA, b > SHOWN_ALPHA) {
            (true, true) => len,
            (false, false) => 0.0,
            (up, _) => {
                let cross = (SHOWN_ALPHA - a) / (b - a);
                len * if up { cross } else { 1.0 - cross }
            }
        }
    };
    let between: f64 = keys
        .windows(2)
        .map(|k| span(k[0].0, k[1].0, k[0].1, k[1].1))
        .sum();
    span(0.0, first.0, first.1, first.1) + between + span(last.0, 1.0, last.1, last.1)
}

/// The looping animation of a widget: its cycle in seconds, the wait before it starts, whether every other cycle runs backwards, and
/// its keyframes as (moment 0 to 1, field, modifier).
struct Looping {
    duration: f64,
    delay: f64,
    alternate: bool,
    keys: Vec<(f64, String, Value)>,
}

fn looping(d: &Dcb, widget: &Value) -> Option<Looping> {
    let read = |v: Option<&Value>| v.and_then(|v| d.deref(v.clone(), 0, 4).ok());
    let animation =
        read(widget.get("animation")).filter(|a| flag(a.get("loopIndefinitely"), false))?;
    let timeline = read(animation.get("animationTimeline"))?;
    let mut keys = vec![];
    for k in timeline
        .get("keyframes")
        .and_then(Value::as_list)
        .unwrap_or(&[])
    {
        let Some(k) = read(Some(k)) else { continue };
        for m in k.get("modifiers").and_then(Value::as_list).unwrap_or(&[]) {
            let Some(m) = read(Some(m)) else { continue };
            let m = read(m.get("modifier")).unwrap_or(m);
            keys.push((
                num(k.get("percent"), 0.0),
                text(m.get("field")).to_string(),
                m,
            ));
        }
    }
    keys.sort_by(|a, b| a.0.total_cmp(&b.0));
    Some(Looping {
        duration: num(animation.get("duration"), 0.0),
        delay: num(animation.get("delay"), 0.0),
        alternate: text(animation.get("direction")) == ALTERNATE,
        keys,
    })
}

/// Whether the widget is only seen in passing: its looping animation hides it for most of the cycle (a ripple, a flash).  INFERRED:
/// the still picture of a screen leaves such a widget out, and shows every other one as authored.
fn passing(animation: Option<&Looping>) -> bool {
    let keys: Vec<(f64, f64)> = animation
        .map_or(&[][..], |a| &a.keys)
        .iter()
        .filter(|k| k.1 == "Alpha")
        .map(|k| (k.0, num(k.2.get("value"), 1.0)))
        .collect();
    shown_share(&keys) < PASSING_SHARE
}

/// What the animated fields of a widget are measured against: its own values, and the scale of the canvas it is in.
struct Base {
    pos: [f64; 2],
    offset: [f64; 2],
    turn: f64,
    fixed: [bool; 2],
    scale: f64,
}

/// The animation as the painter reads it: a track of (moment, value) per animated property; `None` when no field it animates is one
/// the painter moves.  Places and turns are given as what they add to the widget's still value (a place is the sum of two fields).
fn animation_json(
    a: &Looping,
    base: &Base,
    colour: &dyn Fn(&Value) -> Option<Rgba>,
) -> Option<Json> {
    let mut tracks: Map<String, Json> = Map::new();
    for (at, field, m) in &a.keys {
        let n = || m.get("value").and_then(Value::as_f64);
        let size = |axis: usize| n().map(|v| v * if base.fixed[axis] { base.scale } else { 1.0 });
        let (name, value) = match field.as_str() {
            "Alpha" => ("alpha", n().map(Json::from)),
            "AnchorX" => ("anchorX", n().map(Json::from)),
            "AnchorY" => ("anchorY", n().map(Json::from)),
            "ScaleX" => ("scaleX", n().map(Json::from)),
            "ScaleY" => ("scaleY", n().map(Json::from)),
            "SizeX" => ("width", size(0).map(Json::from)),
            "SizeY" => ("height", size(1).map(Json::from)),
            "PosX" => ("posX", n().map(|v| json!((v - base.pos[0]) * base.scale))),
            "PosY" => ("posY", n().map(|v| json!((v - base.pos[1]) * base.scale))),
            "PosXOffset" => (
                "offsetX",
                n().map(|v| json!((v - base.offset[0]) * base.scale)),
            ),
            "PosYOffset" => (
                "offsetY",
                n().map(|v| json!((v - base.offset[1]) * base.scale)),
            ),
            "OrientationZ" => ("turn", n().map(|v| json!(v - base.turn))),
            "Progress" => ("progress", n().map(Json::from)),
            "FillColor" => ("color", m.get("color").and_then(colour).map(|c| json!(c))),
            _ => continue,
        };
        let Some(value) = value else { continue };
        if let Json::Array(track) = tracks.entry(name).or_insert_with(|| json!([])) {
            track.push(json!([at, value]));
        }
    }
    (a.duration > 0.0 && !tracks.is_empty()).then(|| json!({"duration": a.duration, "delay": a.delay, "alternate": a.alternate, "tracks": tracks}))
}

/// The base of a canvas's still picture, the one brands without an animation of their own show.
const STILL_BASE: &str = "Root";
/// The widget that holds a brand's own animated attract picture.
const ATTRACT_ANIMATION: &str = "Attract Animation";
/// The text a canvas shows when its service fails (a "Service Error!" across a sign).
const ERROR_TEXT: &str = "Error";
/// The states of a terminal that asks for a login are its widgets named like this; the one nobody uses waits at the login.
const STATE_PREFIX: &str = "Master_";
const LOGIN_STATE: &str = "Master_LoginScreen";
const FRAME_STATE: &str = "Master_Corners";

/// Switches off what the idle screen does not show beside what it does (INFERRED, from how the canvases are built):
/// * a brand with an attract animation that draws something shows that in place of the canvas's plain still picture;
/// * a terminal with a login shows the login, not every state it can be in at once.
fn drop_other_states(widgets: &mut [Json]) {
    let named = |w: &Json, name: &str| w["name"] == name && w["active"] == true;
    let draws = |w: &Json| {
        w["active"] == true
            && (w.get("image").is_some()
                || w["label"]["en"].as_str().is_some_and(|t| !t.is_empty()))
    };
    let under = |widgets: &[Json], mut i: usize, top: usize| {
        for _ in 0..widgets.len() {
            match widgets[i]["parent"].as_u64() {
                Some(p) if p as usize == top => return true,
                Some(p) => i = p as usize,
                None => return false,
            }
        }
        false
    };
    let mut off: Vec<usize> = (0..widgets.len())
        .filter(|&i| widgets[i]["kind"] == WIDGET_TEXT && named(&widgets[i], ERROR_TEXT))
        .collect();
    for (a, holder) in widgets
        .iter()
        .enumerate()
        .filter(|(_, w)| named(w, ATTRACT_ANIMATION))
    {
        if (0..widgets.len()).any(|i| draws(&widgets[i]) && under(widgets, i, a)) {
            off.extend((0..widgets.len()).filter(|&i| {
                named(&widgets[i], STILL_BASE) && widgets[i]["parent"] == holder["parent"]
            }));
        }
    }
    if widgets.iter().any(|w| named(w, LOGIN_STATE)) {
        off.extend((0..widgets.len()).filter(|&i| {
            let name = widgets[i]["name"].as_str().unwrap_or("");
            name.starts_with(STATE_PREFIX) && name != LOGIN_STATE && name != FRAME_STATE
        }));
    }
    for i in off {
        widgets[i]["active"] = json!(false);
    }
}

/// A text field that says what a plain text beside it (of the same parent) already says is not drawn (INFERRED: attract screens
/// hold the same prompt as both, which would be written twice over each other).
fn drop_doubled_texts(widgets: &mut [Json]) {
    let said = |w: &Json, kind: &str| {
        (w["kind"] == kind && w["active"] == true)
            .then(|| {
                w["label"]["key"]
                    .as_str()
                    .filter(|k| !k.is_empty() && *k != PLACEHOLDER_KEY)
                    .map(|k| (w["parent"].as_i64(), k.to_string()))
            })
            .flatten()
    };
    let texts: Vec<_> = widgets
        .iter()
        .filter_map(|w| said(w, WIDGET_TEXT))
        .collect();
    for w in widgets.iter_mut() {
        if said(w, WIDGET_TEXT_FIELD).is_some_and(|field| texts.contains(&field)) {
            w["active"] = json!(false);
        }
    }
}

/// The text bindings of the widgets, by (struct, instance) of the widget pointer: the key the game pushes the text of a label
/// (`label`) or of a caption (`caption`) under.  INFERRED: the first parameter of a label-and-caption pair is its label and the second
/// its caption (the lift panel's "your location" pair has a placeholder caption and a second parameter bound to the panel's location).
/// Only a text variable read as it is counts; a text computed from other values (a switch, a boolean) is left to the game.
fn text_bindings(d: &Dcb, ops: &[Value]) -> HashMap<(u32, u32), Map<String, Json>> {
    let mut out: HashMap<(u32, u32), Map<String, Json>> = HashMap::new();
    for_text_params(d, ops, 1, |widget, part, input| {
        if let Some(key) = variable_key(input) {
            out.entry(widget)
                .or_default()
                .insert(part.into(), json!(key));
        }
    });
    out
}

/// The text keys the switches of a canvas pick at the start for the labels and captions, by widget pointer and part.
fn switched_texts(
    d: &Dcb,
    ops: &[Value],
    states: &States,
) -> HashMap<((u32, u32), &'static str), String> {
    let mut out = HashMap::new();
    for_text_params(d, ops, SWITCH_DEPTH, |widget, part, input| {
        if let Some(key) = states.switched_text(input) {
            out.insert((widget, part), key.to_string());
        }
    });
    out
}

/// Calls `f` for every binding of a label's or a caption's text, with the widget pointer, the part and the input read `depth` deep.
fn for_text_params(
    d: &Dcb,
    ops: &[Value],
    depth: usize,
    mut f: impl FnMut((u32, u32), &'static str, &Value),
) {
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
        let (Some(Value::Weak(ws, wi) | Value::Strong(ws, wi)), Some(input)) =
            (op.get("widget"), op.get("input"))
        else {
            continue;
        };
        let Ok(input) = d.deref(input.clone(), 0, depth) else {
            continue;
        };
        f((*ws, *wi), part, &input);
    }
}

/// What reading the widgets of a canvas and its nested canvases needs.
struct Reader<'a> {
    d: &'a Dcb,
    pal: &'a HashMap<&'static str, Rgba>,
    loc: TextOf<'a>,
    brand: usize,
    resolve: &'a dyn Fn(Option<&Value>) -> Option<usize>,
    states: &'a States,
}

impl Reader<'_> {
    /// Appends the widgets of a canvas in scene order to `out`; the top-level ones get `under` as parent, and fixed sizes, places
    /// and text sizes are multiplied by `scale`.
    fn widgets(
        &self,
        canvas: &Value,
        ids: &[Value],
        under: i64,
        scale: f64,
        depth: usize,
        out: &mut Vec<Json>,
    ) {
        let (d, pal, loc) = (self.d, self.pal, self.loc);
        let items = canvas.get("scene").and_then(Value::as_list).unwrap_or(&[]);
        let ops = canvas
            .get("operations")
            .and_then(Value::as_list)
            .unwrap_or(&[]);
        let switched = default_active(d, ops, self.states);
        let bound = text_bindings(d, ops);
        let switched_keys = switched_texts(d, ops, self.states);
        let entries = style_entries(d, canvas, self.brand, self.resolve);
        let pos_of = |id: &Value| ids.iter().position(|x| x == id);
        let key_of = |v: &Value| match v {
            Value::Strong(s, i) | Value::Weak(s, i) => Some((*s, *i)),
            _ => None,
        };
        let faces: Vec<Face> = items
            .iter()
            .map(|w| {
                let st = w.as_obj().map_or("", |o| o.struct_name.as_str());
                let kind = st.strip_prefix(CANVAS_STRUCT_PREFIX).unwrap_or(st);
                let tags = w
                    .get("styleTags")
                    .and_then(Value::as_list)
                    .unwrap_or(&[])
                    .iter()
                    .filter_map(ref_guid)
                    .chain(KIND_TAGS.iter().filter(|k| k.0 == kind).map(|k| k.1))
                    .collect();
                let parent = w.get("parent").and_then(|p| match p {
                    Value::Weak(s, i) | Value::Strong(s, i) if *s != NULL_INDEX => {
                        pos_of(&Value::Strong(*s, *i))
                    }
                    _ => None,
                });
                Face { kind, tags, parent }
            })
            .collect();
        let debugging = debug_holders(items, &faces);
        let open = |n: usize| {
            ids.get(n)
                .and_then(key_of)
                .is_some_and(|k| switched.get(&k) == Some(&None))
        };
        let choices = alternatives(items, &faces, open);
        let base = out.len();
        let mut nested: Vec<(usize, usize, f64, f64)> = vec![];
        for (n, w) in items.iter().enumerate() {
            if w.as_obj().is_none() {
                out.push(json!({"kind": "", "parent": under, "active": false}));
                continue;
            }
            let face = &faces[n];
            let kind = face.kind;
            let given = styled(d, &entries, face, &faces);
            let got = |k: &str| given.get(k);
            let sizing = w.get("sizing");
            let parent = face.parent.map_or(under, |p| (base + p) as i64);
            // a widget a run-time state switches is taken to be off where it is a text or in a nested canvas (INFERRED: the idle screen
            // is in no such state), and as authored otherwise
            let authored = || flag(got("IsActive").or_else(|| w.get("isActive")), true);
            let switched_on = match ids
                .get(n)
                .and_then(key_of)
                .and_then(|k| switched.get(&k).copied())
            {
                Some(Some(value)) => value,
                Some(None) if depth > 0 || kind == WIDGET_TEXT || kind == WIDGET_TEXT_FIELD => {
                    false
                }
                _ => authored(),
            };
            let animation = looping(d, w);
            let passes = passing(animation.as_ref());
            // a list's row template hangs under a widget the scene does not list
            let template = face.parent.is_none()
                && matches!(w.get("parent"), Some(Value::Weak(s, _) | Value::Strong(s, _)) if *s != NULL_INDEX);
            let exported = flag(w.get("exportNode"), true);
            let helper =
                is_helper(text(w.get("name")), exported) || !exported && debugging.contains(&n);
            let switched_on = switched_on && !template && !helper && !choices.contains(&n);
            let active = switched_on && !passes;
            let flex = d
                .deref(w.get("layoutPolicy").cloned().unwrap_or(Value::Null), 0, 1)
                .ok()
                .filter(|f| !text(f.get("direction")).is_empty());
            let item = d
                .deref(
                    w.get("layoutPolicyItem").cloned().unwrap_or(Value::Null),
                    0,
                    1,
                )
                .ok()
                .filter(|i| i.as_obj().is_some());
            let (grow, shrink) = item.map_or((0.0, 0.0), |i| {
                (
                    num(i.get("growProportion"), 0.0),
                    num(i.get("shrinkProportion"), 0.0),
                )
            });
            let bg = w
                .get("background")
                .filter(|b| flag(got("EnableBackground").or_else(|| b.get("enable")), false));
            let pad = w.get("padding");
            let at = |part: &str, axis: &str, name: &str| {
                num(
                    got(name).or_else(|| w.get(part).and_then(|p| p.get(axis))),
                    0.0,
                )
            };
            let mut o = Map::new();
            o.insert("kind".into(), json!(kind));
            o.insert("name".into(), json!(text(w.get("name"))));
            o.insert("parent".into(), json!(parent));
            o.insert("active".into(), json!(active));
            if switched_on && passes {
                // the still picture leaves it out, the moving one shows it in its turn
                o.insert("passing".into(), json!(true));
            }
            // the body background fills its parent whatever size the data gives it (INFERRED: it is given 64 x 64, and whole layouts hang under it)
            let fill = (kind == WIDGET_BODY
                || holds_a_larger_box(items, &faces, n) && got("SizeX").or(got("SizeY")).is_none())
            .then(|| json!({"v": 1.0, "m": "Percent"}));
            let sized = |axis: &str, key: &str, value: &str, behaviour: &str| {
                with_limits(
                    size_of(
                        sizing.and_then(|s| s.get(key)),
                        got(value),
                        got(behaviour),
                        scale,
                    ),
                    sizing,
                    axis,
                    scale,
                )
            };
            o.insert(
                "w".into(),
                fill.clone()
                    .unwrap_or_else(|| sized("Width", "width", "SizeX", "WidthBehavior")),
            );
            o.insert(
                "h".into(),
                fill.unwrap_or_else(|| sized("Height", "height", "SizeY", "HeightBehavior")),
            );
            o.insert(
                "pad".into(),
                json!(["top", "right", "bottom", "left"]
                    .map(|k| num(pad.and_then(|p| p.get(k)), 0.0) * scale)),
            );
            o.insert("anchor".into(), json!(vec_of(w.get("anchor"), ["x", "y"])));
            o.insert("pivot".into(), json!(vec_of(w.get("pivot"), ["x", "y"])));
            o.insert(
                "pos".into(),
                json!([("x", "PosX", "PosXOffset"), ("y", "PosY", "PosYOffset")]
                    .map(|(a, p, q)| (at("position", a, p) + at("positionOffset", a, q)) * scale)),
            );
            let stretch = [("x", "ScaleX"), ("y", "ScaleY")].map(|(a, p)| {
                num(
                    got(p).or_else(|| w.get("scale").and_then(|s| s.get(a))),
                    1.0,
                )
            });
            if stretch != [1.0, 1.0] {
                o.insert("scale".into(), json!(stretch));
            }
            let turn: f64 = ["orientation", "orientationOffset"]
                .iter()
                .map(|k| num(w.get(k).and_then(|o| o.get("z")), 0.0))
                .sum();
            if turn != 0.0 {
                o.insert("rot".into(), json!(turn));
            }
            o.insert("layer".into(), json!(num(w.get("layer"), 0.0)));
            o.insert(
                "alpha".into(),
                json!(num(got("Alpha").or_else(|| w.get("alpha")), 1.0)),
            );
            o.insert("inLayout".into(), json!(flag(w.get("affectsLayout"), true)));
            o.insert("grow".into(), json!(grow));
            o.insert("shrink".into(), json!(shrink));
            o.insert(
                "flex".into(),
                flex.map_or(Json::Null, |f| flex_json(&f, scale, true)),
            );
            // a widget with renderer None draws no background
            o.insert(
                "bg".into(),
                bg.filter(|_| text(w.get("rendererType")) != "None")
                    .and_then(|b| colour(d, b.get("color"), pal))
                    .map_or(Json::Null, |c| json!(c)),
            );
            let tint = colour(d, got("FillColor").or_else(|| w.get("color")), pal);
            let upper = |own: Option<&Value>| text(got("CaseModifier").or(own)) == "Upper";
            if let Some(animation) = animation.as_ref().filter(|_| switched_on) {
                let base = Base {
                    pos: ["x", "y"]
                        .map(|a| at("position", a, if a == "x" { "PosX" } else { "PosY" })),
                    offset: ["x", "y"].map(|a| {
                        at(
                            "positionOffset",
                            a,
                            if a == "x" { "PosXOffset" } else { "PosYOffset" },
                        )
                    }),
                    turn: num(w.get("orientation").and_then(|o| o.get("z")), 0.0),
                    fixed: ["w", "h"].map(|k| o[k]["m"] == "Fixed"),
                    scale,
                };
                if let Some(moving) = animation_json(animation, &base, &|c| {
                    colour_of(&d.deref(c.clone(), 0, 2).ok()?, pal)
                }) {
                    o.insert("anim".into(), moving);
                }
            }
            match kind {
                WIDGET_IMAGE | WIDGET_SHAPE => {
                    let (field, set) = if kind == WIDGET_IMAGE {
                        ("imagePath", "ImagePath")
                    } else {
                        ("svgPath", "SvgPath")
                    };
                    let path = text(got(set).or_else(|| w.get(field)));
                    if !path.is_empty() {
                        o.insert("image".into(), json!(path));
                        o.insert("tint".into(), json!(tint));
                    }
                    if !path.is_empty() && kind == WIDGET_SHAPE {
                        // a shape keeps its proportions, and one with a colour other than white is painted in it
                        o.insert("contain".into(), json!(true));
                        if let Some(c) =
                            tint.filter(|c| c[..3].iter().any(|&x| x < PALETTE_COLOUR_MAX))
                        {
                            o.insert("color".into(), json!([c[0], c[1], c[2], 1.0]));
                        }
                    }
                }
                WIDGET_CIRCLE => {
                    let part = |on: &str, field: &str| {
                        flag(w.get(on), false)
                            .then(|| colour(d, w.get(field), pal))
                            .flatten()
                    };
                    o.insert("circle".into(), json!({"fill": part("doFill", "fillColor"), "stroke": part("doStroke", "strokeColor"), "width": num(w.get("strokeWidth"), 1.0) * scale}));
                }
                WIDGET_TEXT => {
                    let px = num(got("FontSize").or_else(|| w.get("fontSize")), 0.0) * scale;
                    o.insert(
                        "label".into(),
                        text_of_widget(
                            text(got("Text").or_else(|| w.get("locString"))),
                            upper(w.get("caseModifier")),
                            loc,
                        ),
                    );
                    lettering(&mut o, tint, text(w.get("textAlignment")), px);
                }
                WIDGET_TEXT_FIELD => {
                    // the field's own text is a widget the data does not list: a style reaches it as a `Text` whose parent is the field
                    let mut with_self: Vec<Face> = faces
                        .iter()
                        .map(|f| Face {
                            kind: f.kind,
                            tags: f.tags.clone(),
                            parent: f.parent,
                        })
                        .collect();
                    with_self.push(Face {
                        kind: TEXT_TYPE,
                        tags: vec![],
                        parent: Some(n),
                    });
                    let inner = with_self
                        .last()
                        .map(|f| styled(d, &entries, f, &with_self))
                        .unwrap_or_default();
                    let props = w.get("labelProperties");
                    let key = text(
                        inner
                            .get("Text")
                            .or_else(|| got("Text"))
                            .or_else(|| props.and_then(|p| p.get("label"))),
                    );
                    let mut label = label_of(props, "label", loc);
                    if !label.is_null() {
                        let up = text(
                            inner
                                .get("CaseModifier")
                                .or_else(|| props.and_then(|p| p.get("caseModifier"))),
                        ) == "Upper";
                        let mut own = text_of_widget(key, up, loc);
                        own["style"] = label["style"].take();
                        label = own;
                    }
                    o.insert("label".into(), label);
                    lettering(
                        &mut o,
                        tint,
                        text(w.get("textAlignment")),
                        num(inner.get("FontSize"), 0.0) * scale,
                    );
                }
                LABEL_PAIR | LIST_ITEM => {
                    let label = picked(
                        label_of(w.get("labelProperties"), "label", loc),
                        ids.get(n).and_then(key_of),
                        "label",
                        &switched_keys,
                        loc,
                    );
                    let caption = picked(
                        label_of(w.get("captionProperties"), "caption", loc),
                        ids.get(n).and_then(key_of),
                        "caption",
                        &switched_keys,
                        loc,
                    );
                    // a bound text fills a label that has none of its own (a placeholder), it never replaces a text the canvas gives
                    let binds: Map<String, Json> = ids
                        .get(n)
                        .and_then(key_of)
                        .and_then(|k| bound.get(&k))
                        .into_iter()
                        .flatten()
                        .filter(|(part, _)| {
                            (if part.as_str() == "label" {
                                &label
                            } else {
                                &caption
                            })["key"]
                                == PLACEHOLDER_KEY
                        })
                        .map(|(p, k)| (p.clone(), k.clone()))
                        .collect();
                    if !binds.is_empty() {
                        o.insert("bind".into(), Json::Object(binds));
                    }
                    o.insert("label".into(), label);
                    // a list item's caption is the component's stock text, which the game replaces (INFERRED): not written
                    if kind == LABEL_PAIR {
                        o.insert("caption".into(), caption);
                    }
                }
                k if k.starts_with(BUTTON_PREFIX) => {
                    let label = label_of(w.get("labelProperties"), "label", loc);
                    o.insert(
                        "label".into(),
                        picked(
                            label,
                            ids.get(n).and_then(key_of),
                            "label",
                            &switched_keys,
                            loc,
                        ),
                    );
                }
                WIDGET_CANVAS if (active || passes && switched_on) && depth < MAX_CANVAS_DEPTH => {
                    if let Some(sub) = (self.resolve)(got("canvas").or_else(|| w.get("canvas"))) {
                        let width = sizing.and_then(|s| s.get("width"));
                        let slot =
                            (text(width.and_then(|v| v.get("behavior"))) == "Fixed").then(|| {
                                num(
                                    got("SizeX").or_else(|| width.and_then(|v| v.get("value"))),
                                    0.0,
                                )
                            });
                        nested.push((base + n, sub, slot.unwrap_or(0.0), scale));
                    }
                }
                // drawn by a style kit the canvas does not hold; the viewer draws it as a line
                WIDGET_SEPARATOR => {
                    o.insert("rule".into(), json!(true));
                }
                _ => {}
            }
            out.push(Json::Object(o));
        }
        // the nested canvases after all of this one's widgets, so that the parents above stay the positions in this list
        for (parent, rec_index, slot, scale) in nested {
            let name = d
                .record_name(rec_index)
                .map(|n| n.into_owned())
                .unwrap_or_default();
            if HIDDEN_CANVASES.iter().any(|h| name.contains(h)) {
                continue;
            }
            let Some((canvas, ids)) = read_canvas(d, rec_index) else {
                continue;
            };
            let width = num(canvas.get("size").and_then(|s| s.get("x")), 0.0);
            // a canvas in a box of a fixed width is scaled to it
            let inner = if slot > 0.0 && width > 0.0 {
                scale * slot / width
            } else {
                scale
            };
            self.widgets(&canvas, &ids, parent as i64, inner, depth + 1, out);
        }
    }
}

/// A widget the canvas does not export and names as a designer's reference picture or debug mark (INFERRED: the names; many exported
/// pictures also sit in widgets that are not exported, so the flag alone does not say it).
fn is_helper(name: &str, exported: bool) -> bool {
    let name = name.to_ascii_uppercase();
    !exported && HELPER_PREFIXES.iter().any(|p| name.starts_with(p))
}

/// The widgets of a canvas that hold, at any depth, a text with a debug key.
fn debug_holders(items: &[Value], faces: &[Face]) -> HashSet<usize> {
    let mut out = HashSet::new();
    for (n, w) in items.iter().enumerate() {
        let key = w
            .get("locString")
            .or_else(|| w.get("labelProperties").and_then(|p| p.get("label")));
        if !text(key).to_ascii_lowercase().contains(DEBUG_KEY) {
            continue;
        }
        let mut at = faces[n].parent;
        while let Some(p) = at {
            if !out.insert(p) {
                break;
            }
            at = faces.get(p).and_then(|f| f.parent);
        }
    }
    out
}

/// The pictures that share their parent, size and image with another one and that only the running game switches (`open`), as the
/// signs of a lift lobby's slots do, each a part of one sheet: which one shows is not known, so none is drawn (INFERRED).
fn alternatives(items: &[Value], faces: &[Face], open: impl Fn(usize) -> bool) -> HashSet<usize> {
    let mut sheets: HashMap<String, Vec<usize>> = HashMap::new();
    for (n, w) in items.iter().enumerate().filter(|(n, _)| open(*n)) {
        let image = text(w.get("imagePath"));
        let size = ["width", "height"].map(|k| {
            num(
                w.get("sizing")
                    .and_then(|s| s.get(k))
                    .and_then(|v| v.get("value")),
                0.0,
            )
        });
        if !image.is_empty() {
            sheets
                .entry(format!("{:?}{size:?}{image}", faces[n].parent))
                .or_default()
                .push(n);
        }
    }
    sheets
        .into_values()
        .filter(|p| p.len() > 1)
        .flatten()
        .collect()
}

/// Whether widget `n` is a plain box left at a new widget's size, in the corner, that holds a fixed box larger than itself: a layout
/// that was meant to fill its parent (INFERRED, as for the body background: the screen it holds would otherwise hang half outside).
fn holds_a_larger_box(items: &[Value], faces: &[Face], n: usize) -> bool {
    let sized = |w: &Value, key: &str| {
        let size = w.get("sizing").and_then(|s| s.get(key));
        (text(size.and_then(|v| v.get("behavior"))) == "Fixed")
            .then(|| num(size.and_then(|v| v.get("value")), 0.0))
    };
    let both = |w: &Value| Some([sized(w, "width")?, sized(w, "height")?]);
    let w = &items[n];
    let in_corner = ["anchor", "pivot", "position", "positionOffset"]
        .iter()
        .all(|k| vec_of(w.get(k), ["x", "y"]) == [0.0, 0.0]);
    faces[n].kind == WIDGET_DISPLAY
        && in_corner
        && both(w) == Some([NEW_WIDGET_SIZE; 2])
        && items.iter().zip(faces).any(|(c, f)| {
            f.parent == Some(n) && both(c).is_some_and(|s| s.iter().all(|&v| v > NEW_WIDGET_SIZE))
        })
}

/// Whether anything of the widgets is drawn: a picture, a text, a circle, a fill or a border, on an active widget under active ones.
/// A weapon's screen with only what a capture can tell: the text the game fills with the count is bound (and switched on, as the game
/// switches it on while the weapon is held: INFERRED) to `AMMO_KEY` (`padded`: to `AMMO_PADDED_KEY`), and every other text is switched
/// off, the maker's name apart, as warnings, heat and fire modes are states of the running game that nothing records.
fn weapon_screen(widgets: &mut [Json], padded: bool) {
    let key = if padded { AMMO_PADDED_KEY } else { AMMO_KEY };
    for w in widgets {
        let text = w["kind"].as_str().is_some_and(|k| k == WIDGET_TEXT || k == WIDGET_TEXT_FIELD);
        let Some(map) = w.as_object_mut().filter(|_| text) else {
            continue;
        };
        let name = map.get("name").and_then(Json::as_str).unwrap_or("").to_ascii_lowercase();
        let said = map.get("label").and_then(|l| l["key"].as_str()).unwrap_or("").to_string();
        let count = (said == PLACEHOLDER_KEY || said == ZEROS_KEY) && name.contains(AMMO_WORD) && !name.contains(NOT_AMMO_WORD);
        if count {
            map.remove("label");
            map.insert("bind".into(), json!({ "label": key }));
        }
        if count || !said.starts_with(MAKER_KEY_PREFIX) {
            map.insert("active".into(), json!(count));
            map.remove("passing");
        }
    }
}

fn draws_something(widgets: &[Json]) -> bool {
    let on = |w: &Json| w["active"] == true || w["passing"] == true;
    let shown = |mut i: usize| {
        for _ in 0..widgets.len() {
            if !on(&widgets[i]) {
                return false;
            }
            match widgets[i]["parent"].as_u64() {
                Some(p) if (p as usize) < widgets.len() => i = p as usize,
                _ => return true,
            }
        }
        false
    };
    let said = |w: &Json, k: &str| w[k]["en"].as_str().is_some_and(|t| !t.is_empty());
    widgets.iter().enumerate().any(|(i, w)| {
        let marked = ["image", "circle"].iter().any(|k| w.get(k).is_some())
            || !w["bg"].is_null()
            || !w["border"].is_null();
        (marked || said(w, "label") || said(w, "caption") || w.get("bind").is_some()) && shown(i)
    })
}

/// A widget that draws a copy of another one: of a target kept in the canvas's library (templates such as a screen's background)
/// or of a widget of the scene (the freight elevator kiosk's further crates).
const WIDGET_CLONE: &str = "BuildingBlocks_WidgetClone";
/// The struct index of the pointers made up for the copied children of a clone; no record holds it.
const COPIED: u32 = u32::MAX - 1;
/// The most widgets a canvas has with its clones copied out: clones inside their own target would never end.
const MAX_CLONED_WIDGETS: usize = 4096;
/// What a clone says of its own; the rest is its target's.
const CLONE_FIELDS: [&str; 14] = [
    "animation",
    "name",
    "parent",
    "isActive",
    "position",
    "positionOffset",
    "orientation",
    "orientationOffset",
    "scale",
    "anchor",
    "pivot",
    "layer",
    "alpha",
    "affectsLayout",
];
/// The lists a clone adds to its target's.
const CLONE_LISTS: [&str; 2] = ["styleTags", "inlineStyles"];

fn pointer_of(v: Option<&Value>) -> Option<(u32, u32)> {
    match v {
        Some(Value::Strong(s, i) | Value::Weak(s, i)) if *s != NULL_INDEX => Some((*s, *i)),
        _ => None,
    }
}

fn set_field(o: &mut Obj, name: &str, value: Value) {
    match o.fields.iter_mut().find(|(k, _)| k == name) {
        Some(field) => field.1 = value,
        None => o.fields.push((name.to_string(), value)),
    }
}

/// Whether a clone has a size of its own, not the one the editor gives a new widget.
fn sized_itself(clone: &Value) -> bool {
    let Some(sizing) = clone.get("sizing") else {
        return false;
    };
    ["width", "height"].iter().any(|axis| {
        sizing.get(axis).is_some_and(|a| {
            num(a.get("value"), NEW_WIDGET_SIZE) != NEW_WIDGET_SIZE
                || !matches!(text(a.get("behavior")), "" | "Fixed")
        })
    })
}

/// The widget a clone stands for: its target at the clone's place, with the clone's size where it has one.  INFERRED: the records
/// give a clone its place, and mostly the size of a new widget where the copy is to have its target's.
fn as_clone(target: &Value, clone: &Value) -> Value {
    let Some(mut out) = target.as_obj().cloned() else {
        return clone.clone();
    };
    for name in CLONE_FIELDS {
        if let Some(v) = clone.get(name) {
            set_field(&mut out, name, v.clone());
        }
    }
    for name in CLONE_LISTS {
        let both: Vec<Value> = [target, clone]
            .iter()
            .flat_map(|w| w.get(name).and_then(Value::as_list).unwrap_or(&[]))
            .cloned()
            .collect();
        set_field(&mut out, name, Value::List(both));
    }
    if let Some(sizing) = clone.get("sizing").filter(|_| sized_itself(clone)) {
        set_field(&mut out, "sizing", sizing.clone());
    }
    Value::Obj(out)
}

/// The widgets of a canvas, scene and library, to copy from: each with its pointer, and the widgets directly under each pointer.
struct Sources<'a> {
    all: Vec<(&'a Value, Option<(u32, u32)>)>,
    kids: HashMap<(u32, u32), Vec<usize>>,
}

impl<'a> Sources<'a> {
    fn new(scene: &'a [Value], ids: &[Value], library: &'a [Value], library_ids: &[Value]) -> Self {
        let all: Vec<_> = scene
            .iter()
            .zip(ids)
            .chain(library.iter().zip(library_ids))
            .map(|(w, id)| (w, pointer_of(Some(id))))
            .collect();
        let mut kids: HashMap<(u32, u32), Vec<usize>> = HashMap::new();
        for (n, (w, _)) in all.iter().enumerate() {
            if let Some(parent) = pointer_of(w.get("parent")) {
                kids.entry(parent).or_default().push(n);
            }
        }
        Sources { all, kids }
    }

    fn find(&self, pointer: (u32, u32)) -> Option<&'a Value> {
        self.all
            .iter()
            .find(|(_, id)| *id == Some(pointer))
            .map(|(w, _)| *w)
    }
}

/// The widgets being written out: the scene and the copies added to it, with their pointers.
struct Copies {
    out: Vec<Value>,
    ids: Vec<Value>,
    made: u32,
}

impl Copies {
    /// A pointer no record holds, for one more copy.
    fn pointer(&mut self) -> (u32, u32) {
        self.made += 1;
        (COPIED, self.made)
    }

    /// Appends a copy of `widget` under `parent` and returns the copy's pointer.
    fn add(&mut self, mut widget: Obj, parent: (u32, u32), edit: &dyn Fn(&mut Obj)) -> (u32, u32) {
        let id = self.pointer();
        set_field(&mut widget, "parent", Value::Weak(parent.0, parent.1));
        edit(&mut widget);
        self.out.push(Value::Obj(widget));
        self.ids.push(Value::Strong(id.0, id.1));
        id
    }

    /// Appends copies of everything under `source` under `to`; `edit` sees each with the pointer it is copied from.
    fn under(
        &mut self,
        from: &Sources,
        source: (u32, u32),
        to: (u32, u32),
        edit: &dyn Fn((u32, u32), &mut Obj),
    ) {
        let mut open = vec![(source, to)];
        while let Some((source, to)) = open.pop() {
            for &k in from.kids.get(&source).map_or(&[][..], Vec::as_slice) {
                if self.out.len() >= MAX_CLONED_WIDGETS {
                    return;
                }
                let (child, id) = from.all[k];
                let Some(copy) = child.as_obj().cloned() else {
                    continue;
                };
                let added = self.add(copy, to, &|w| {
                    if let Some(id) = id {
                        edit(id, w);
                    }
                });
                if let Some(id) = id {
                    open.push((id, added));
                }
            }
        }
    }
}

/// The widgets of a scene with every clone made into a copy of its target, and the target's children copied under it (after the
/// scene's own widgets), with their pointers.
fn with_clones(from: &Sources, scene: &[Value], ids: &[Value]) -> Copies {
    let is_clone = |w: &Value| w.as_obj().is_some_and(|o| o.struct_name == WIDGET_CLONE);
    let mut copies = Copies {
        out: scene.to_vec(),
        ids: ids.to_vec(),
        made: 0,
    };
    let mut n = 0;
    while n < copies.out.len() {
        let target = is_clone(&copies.out[n])
            .then(|| pointer_of(copies.out[n].get("target")))
            .flatten();
        let Some((source, widget)) = target.and_then(|t| Some((t, from.find(t)?))) else {
            n += 1;
            continue;
        };
        copies.out[n] = as_clone(widget, &copies.out[n]);
        if let Some(to) = pointer_of(copies.ids.get(n)) {
            copies.under(from, source, to, &|_, _| {});
        }
        // a copy that is a clone itself is looked at again, unless there is no room to go on
        if !is_clone(&copies.out[n]) || copies.out.len() >= MAX_CLONED_WIDGETS {
            n += 1;
        }
    }
    copies
}

const WIDGET_LIST: &str = "BuildingBlocks_WidgetList";

/// The data a canvas holds itself for a list: how many rows, and the values of each of its variables by name.
#[derive(Default)]
struct Rows {
    count: usize,
    values: HashMap<String, Vec<Value>>,
}

/// The static data of the variable `name` (a `BuildingBlocks_StaticVariableArray` of the canvas), `None` for a list the game fills.
fn static_rows(d: &Dcb, canvas: &Value, name: &str) -> Option<Rows> {
    let read = |v: &Value| d.deref(v.clone(), 0, BINDING_DEPTH).ok();
    let array = canvas
        .get("staticVariables")?
        .as_list()?
        .iter()
        .filter_map(read)
        .find(|a| text(a.get("name")) == name)?;
    let mut rows = Rows::default();
    for variable in array.get("value")?.get("structureVariables")?.as_list()? {
        let Some(variable) = read(variable) else {
            continue;
        };
        let values = variable.get("values").and_then(Value::as_list);
        let count = values.map_or_else(
            || num(variable.get("numElements"), 0.0) as usize,
            <[Value]>::len,
        );
        rows.count = rows.count.max(count);
        if let Some(values) = values {
            rows.values
                .insert(text(variable.get("name")).to_string(), values.to_vec());
        }
    }
    (rows.count > 0).then_some(rows)
}

/// Writes row `n`'s values into the texts of a copied widget, where `bound` says which variable its label or caption reads.
fn fill_row(widget: &mut Obj, bound: Option<&Map<String, Json>>, rows: &Rows, n: usize) {
    for (part, key) in bound.into_iter().flatten() {
        let Some(value) = key
            .as_str()
            .and_then(|k| rows.values.get(k))
            .and_then(|v| v.get(n))
        else {
            continue;
        };
        let field = format!("{part}Properties");
        let Some(mut properties) = widget
            .fields
            .iter()
            .find(|f| f.0 == field)
            .and_then(|f| f.1.as_obj().cloned())
        else {
            continue;
        };
        set_field(&mut properties, part, value.clone());
        set_field(widget, &field, Value::Obj(properties));
    }
}

/// Adds the rows of the lists whose data the canvas holds itself: a copy of the list's target and of what is under it for each
/// element, with that element's texts.  A list the game fills at run time stays empty.
fn add_rows(d: &Dcb, canvas: &Value, from: &Sources, copies: &mut Copies) {
    let ops = canvas
        .get("operations")
        .and_then(Value::as_list)
        .unwrap_or(&[]);
    let lists: Vec<_> = (0..copies.out.len())
        .filter(|&n| {
            let w = copies.out[n].as_obj();
            w.is_some_and(|o| o.struct_name == WIDGET_LIST)
        })
        .filter_map(|n| {
            let w = &copies.out[n];
            let target = pointer_of(w.get("target"))?;
            let rows = static_rows(d, canvas, text(w.get("arrayVariable")))?;
            Some((pointer_of(copies.ids.get(n))?, target, rows))
        })
        .collect();
    if lists.is_empty() {
        return;
    }
    let bound = text_bindings(d, ops);
    for (list, target, rows) in lists {
        let Some(template) = from.find(target).and_then(Value::as_obj) else {
            continue;
        };
        for n in 0..rows.count {
            if copies.out.len() >= MAX_CLONED_WIDGETS {
                return;
            }
            let fill = |id: (u32, u32), w: &mut Obj| fill_row(w, bound.get(&id), &rows, n);
            let row = copies.add(template.clone(), list, &|w| fill(target, w));
            copies.under(from, target, row, &fill);
        }
    }
}

/// A canvas record's data and the pointers of its widgets, its clones copied out.
fn read_canvas(d: &Dcb, rec_index: usize) -> Option<(Value, Vec<Value>)> {
    let rec = d.record(rec_index).ok()?;
    let canvas = d.record_data(&rec, 1).ok()?;
    let top = d.record_data(&rec, 0).ok()?;
    let list = |v: &Value, key: &str| v.get(key).and_then(Value::as_list).unwrap_or(&[]).to_vec();
    let (scene, ids) = (list(&canvas, "scene"), list(&top, "scene"));
    let (library, library_ids) = (list(&canvas, "library"), list(&top, "library"));
    let from = Sources::new(&scene, &ids, &library, &library_ids);
    let mut copies = with_clones(&from, &scene, &ids);
    add_rows(d, &canvas, &from, &mut copies);
    let mut canvas = canvas.as_obj()?.clone();
    set_field(&mut canvas, "scene", Value::List(copies.out));
    Some((Value::Obj(canvas), copies.ids))
}

/// The sub-canvas of a canvas that shows a screen nobody uses, when it has one.
fn attract_of(
    d: &Dcb,
    canvas: &Value,
    resolve: &dyn Fn(Option<&Value>) -> Option<usize>,
) -> Option<usize> {
    canvas
        .get("scene")
        .and_then(Value::as_list)?
        .iter()
        .filter(|w| {
            w.as_obj()
                .is_some_and(|o| o.struct_name.ends_with(WIDGET_CANVAS))
        })
        .filter_map(|w| resolve(w.get("canvas")))
        .find(|&r| d.record_name(r).is_ok_and(|n| n.contains(ATTRACT_NAME)))
}

/// Parts a canvas key's class from the style the placed entity gives itself.
const STYLE_MARK: char = '@';
/// Parts the class from a canvas the placed entity gives its screen, before any style.
const CANVAS_MARK: char = '+';

/// Parts a canvas key from the recorded states of the entity (see the module doc).
const RECORDED_MARK: char = '~';
/// The most recorded states a key is read with.
const MAX_RECORDED: usize = 32;

/// A key without its recorded states, and those.
fn recorded_of(key: &str) -> (&str, Vec<u32>) {
    let Some((key, states)) = key.split_once(RECORDED_MARK) else {
        return (key, vec![]);
    };
    let hashes = states
        .split(',')
        .filter_map(|h| u32::from_str_radix(h, 16).ok())
        .take(MAX_RECORDED);
    (key, hashes.collect())
}

/// The key of the screen of an entity of `class` with a style of its own (`style`, a record GUID), else the class.
pub fn screen_key(class: String, canvas: Option<&str>, style: Option<&str>) -> String {
    let marked = |key: String, mark: char, own: Option<&str>| match own {
        Some(g) => format!("{key}{mark}{g}"),
        None => key,
    };
    marked(marked(class, CANVAS_MARK, canvas), STYLE_MARK, style)
}

/// The screen an entity shows, for a module that draws it with values of its own (`bbtransit`).
pub(crate) struct ShownScreen {
    pub canvas: usize,
    pub canvas_name: String,
    pub size: [f64; 2],
    /// The style record the screen is drawn in, and its short name.
    pub style: String,
    pub brand: String,
    pub brand_inferred: bool,
}

/// What `canvas_json` would draw for `class_key` (a class, maybe with a canvas and a style of its own).
pub(crate) fn screen_of(d: &Dcb, class_key: &str) -> Option<ShownScreen> {
    let (key, recorded) = recorded_of(class_key);
    let (class, own) = key
        .split_once(STYLE_MARK)
        .map_or((key, None), |(c, g)| (c, Some(g)));
    let (class, placed) = class
        .split_once(CANVAS_MARK)
        .map_or((class, None), |(c, g)| (c, Some(g)));
    let guids = guid_index(d);
    let resolve = |v: Option<&Value>| v.and_then(ref_guid).and_then(|g| guids.get(g).copied());
    let at = |g: &str| guids.get(g).copied();
    let screen = class_screen(d, class, &recorded, placed.and_then(at), &resolve)?;
    let (canvas, _) = read_canvas(d, screen.canvas)?;
    let style = match own.and_then(at).or(screen.style) {
        Some(s) => s,
        None => pick_brand(d, &canvas, &resolve)?.0,
    };
    let style = d.record_name(style).ok()?.into_owned();
    let size = canvas.get("size");
    let name = d.record_name(screen.canvas).ok()?;
    Some(ShownScreen {
        canvas: screen.canvas,
        canvas_name: name.into_owned(),
        size: ["x", "y"].map(|a| num(size.and_then(|s| s.get(a)), 0.0)),
        brand: style.rsplit('.').next().unwrap_or("").to_owned(),
        style,
        brand_inferred: own.is_none(),
    })
}

/// The default picture of the class's canvas as JSON (see the module doc), `None` when the class has no canvas.
pub fn canvas_json(d: &Dcb, key: &str, loc: TextOf) -> Option<Json> {
    let (key, recorded) = recorded_of(key);
    let (class, own) = key
        .split_once(STYLE_MARK)
        .map_or((key, None), |(c, g)| (c, Some(g)));
    let (class, placed) = class
        .split_once(CANVAS_MARK)
        .map_or((class, None), |(c, g)| (c, Some(g)));
    let guids = guid_index(d);
    let resolve = |v: Option<&Value>| v.and_then(ref_guid).and_then(|g| guids.get(g).copied());
    let screen = class_screen(
        d,
        class,
        &recorded,
        placed.and_then(|g| guids.get(g).copied()),
        &resolve,
    )?;
    let mut rec_index = screen.canvas;
    let style = own.and_then(|g| guids.get(g).copied()).or(screen.style);
    let (mut canvas, mut ids) = read_canvas(d, rec_index)?;
    // the brand is the class's own style, else one picked from the canvas the class names
    let (brand_rec, brand) = match style {
        Some(s) => (
            s,
            d.record_name(s)
                .ok()?
                .rsplit('.')
                .next()
                .unwrap_or("")
                .to_string(),
        ),
        None => pick_brand(d, &canvas, &resolve)?,
    };
    if let Some(sub) = attract_of(d, &canvas, &resolve) {
        (rec_index, (canvas, ids)) = (sub, read_canvas(d, sub)?);
    }
    let pal = palette(d, brand_rec);
    let size = canvas.get("size");
    let colours: Map<String, Json> = PALETTE_ORDER
        .iter()
        .filter_map(|n| pal.get(n).map(|c| (n.to_string(), json!(c))))
        .collect();
    let mut widgets = vec![];
    Reader {
        d,
        pal: &pal,
        loc,
        brand: brand_rec,
        resolve: &resolve,
        states: &screen.states,
    }
    .widgets(&canvas, &ids, -1, 1.0, 0, &mut widgets);
    drop_doubled_texts(&mut widgets);
    drop_other_states(&mut widgets);
    if screen.weapon {
        let name = d.record_name(rec_index).ok()?;
        weapon_screen(&mut widgets, name.ends_with(AMMO_DISPLAY_SUFFIX));
    }
    if !draws_something(&widgets) {
        return None;
    }
    Some(json!({
        "class": key,
        "canvas": d.record_name(rec_index).ok()?.rsplit('.').next().unwrap_or(""),
        "w": num(size.and_then(|s| s.get("x")), 0.0),
        "h": num(size.and_then(|s| s.get("y")), 0.0),
        "brand": brand,
        "brandInferred": own.is_none(),
        "palette": colours,
        "widgets": widgets,
    }))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    fn widget(name: &str, parent: i64, image: bool) -> Json {
        let mut w = json!({"name": name, "parent": parent, "active": true});
        if image {
            w["image"] = json!("a.svg");
        }
        w
    }

    #[test]
    fn a_weapons_screen_keeps_the_count_and_no_other_state() {
        let text = |name: &str, key: &str, active: bool| json!({"kind": "WidgetText", "name": name, "active": active, "label": {"key": key}});
        let mut widgets = [
            text("text_AmmoCount", "@LOC_PLACEHOLDER", false),
            text("text_WeaponOverheated", "@warning", true),
            text("band_Name", "@manufacturer_NameX", true),
            text("text_Ammo_Lead_Zero", "@LOC_PLACEHOLDER", true),
            json!({"kind": "WidgetImage", "name": "frame", "active": true}),
        ];
        weapon_screen(&mut widgets, false);
        assert_eq!(widgets.clone().map(|w| w["active"] == true), [true, false, true, false, true]);
        assert_eq!(widgets[0]["bind"]["label"], AMMO_KEY);
        assert!(widgets[0].get("label").is_none());
        let mut padded = [text("ammo_counter", "@LOC_PLACEHOLDER", true)];
        weapon_screen(&mut padded, true);
        assert_eq!(padded[0]["bind"]["label"], AMMO_PADDED_KEY);
    }

    #[test]
    fn a_flex_layout_says_how_its_lines_break() {
        let f = Value::Obj(Obj {
            struct_name: "Flex".into(),
            fields: [("direction", "Row"), ("wrap", "Wrap")]
                .map(|(k, v)| (k.into(), Value::Str(v.into())))
                .into(),
        });
        assert_eq!(flex_json(&f, 1.0, true)["wrap"], "Wrap");
        assert_eq!(flex_json(&f, 1.0, false)["wrap"], "");
    }

    #[test]
    fn a_typed_modifier_value_says_which_field_it_writes() {
        let typed = |name: &str| {
            Value::Obj(Obj {
                struct_name: name.into(),
                fields: vec![("value".into(), Value::Str("Fixed".into()))],
            })
        };
        for (name, field) in [
            ("X_WidthBehavior", "WidthBehavior"),
            ("X_HeightBehavior", "HeightBehavior"),
            ("X_SvgScalingBehavior", "SvgScalingBehavior"),
        ] {
            assert_eq!(
                enumerated_field(&typed(name)).map(|(f, v)| (f, v.as_str())),
                Some((field, Some("Fixed"))),
                "{name}"
            );
        }
        assert!(enumerated_field(&typed("X_Other")).is_none());
    }

    #[test]
    fn a_clone_is_a_copy_of_its_target_with_its_children() {
        let obj = |kind: &str, fields: Vec<(&str, Value)>| {
            Value::Obj(Obj {
                struct_name: kind.into(),
                fields: fields.into_iter().map(|(k, v)| (k.into(), v)).collect(),
            })
        };
        let size = |v: f64| {
            let axis = || {
                obj(
                    "V",
                    vec![
                        ("value", Value::Float(v)),
                        ("behavior", Value::Str("Fixed".into())),
                    ],
                )
            };
            obj("Size", vec![("width", axis()), ("height", axis())])
        };
        let name = |n: &str| ("name", Value::Str(n.into()));
        let scene = [
            obj("Display", vec![name("Screen")]),
            obj(
                "BuildingBlocks_WidgetClone",
                vec![
                    name("Copy"),
                    ("parent", Value::Weak(1, 0)),
                    ("target", Value::Weak(1, 9)),
                    ("sizing", size(NEW_WIDGET_SIZE)),
                ],
            ),
        ];
        let library = [obj("Panel", vec![name("Panel"), ("sizing", size(1920.0))])];
        let child = obj("Text", vec![name("Caption"), ("parent", Value::Weak(1, 9))]);
        let scene = [scene[0].clone(), scene[1].clone(), child];
        let ids = [0, 1, 2].map(|i| Value::Strong(1, i));
        let from = Sources::new(&scene, &ids, &library, &[Value::Strong(1, 9)]);
        let Copies { out, ids, .. } = with_clones(&from, &scene, &ids);
        assert_eq!(out.len(), 4);
        assert_eq!(ids.len(), 4);
        let copy = out[1].as_obj().unwrap();
        assert_eq!(
            (copy.struct_name.as_str(), text(copy.get("name"))),
            ("Panel", "Copy")
        );
        assert_eq!(
            num(
                copy.get("sizing")
                    .and_then(|s| s.get("width"))
                    .and_then(|w| w.get("value")),
                0.0
            ),
            1920.0
        );
        assert_eq!(pointer_of(out[3].get("parent")), Some((1, 1)));
        assert_eq!(text(out[3].get("name")), "Caption");
    }

    #[test]
    fn a_clone_of_a_widget_of_the_scene_is_a_copy_too() {
        let obj = |kind: &str, fields: Vec<(&str, Value)>| {
            Value::Obj(Obj {
                struct_name: kind.into(),
                fields: fields.into_iter().map(|(k, v)| (k.into(), v)).collect(),
            })
        };
        let scene = [
            obj("Image", vec![]),
            obj(WIDGET_CLONE, vec![("target", Value::Weak(1, 0))]),
        ];
        let ids = [Value::Strong(1, 0), Value::Strong(1, 1)];
        let out = with_clones(&Sources::new(&scene, &ids, &[], &[]), &scene, &ids).out;
        assert_eq!(out.len(), 2);
        assert_eq!(out[1].as_obj().unwrap().struct_name, "Image");
    }

    #[test]
    fn a_row_of_static_data_takes_its_own_texts() {
        let properties = Value::Obj(Obj {
            struct_name: "Label".into(),
            fields: vec![("label".into(), Value::Str(PLACEHOLDER_KEY.into()))],
        });
        let mut row = Obj {
            struct_name: "Item".into(),
            fields: vec![("labelProperties".into(), properties)],
        };
        let rows = Rows {
            count: 2,
            values: HashMap::from([(
                "left".into(),
                vec![Value::Str("@a".into()), Value::Str("@b".into())],
            )]),
        };
        let bound = json!({"label": "left"});
        fill_row(&mut row, bound.as_object(), &rows, 1);
        let label = Value::Obj(row);
        assert_eq!(
            text(label.get("labelProperties").and_then(|p| p.get("label"))),
            "@b"
        );
    }

    #[test]
    fn a_brands_own_attract_animation_replaces_the_plain_still_picture() {
        let mut with = [
            widget(STILL_BASE, -1, false),
            widget(ATTRACT_ANIMATION, -1, false),
            widget("Picture", 1, true),
        ];
        drop_other_states(&mut with);
        assert_eq!(with[0]["active"], false);
        let mut empty = [
            widget(STILL_BASE, -1, false),
            widget(ATTRACT_ANIMATION, -1, false),
            widget("Holder", 1, false),
        ];
        drop_other_states(&mut empty);
        assert_eq!(empty[0]["active"], true);
    }

    #[test]
    fn a_login_terminal_waits_at_its_login() {
        let mut w = [
            widget(LOGIN_STATE, -1, false),
            widget("Master_InfoScreen", -1, false),
            widget(FRAME_STATE, -1, false),
        ];
        drop_other_states(&mut w);
        assert_eq!(w.map(|w| w["active"] == true), [true, false, true]);
    }

    #[test]
    fn an_animation_gives_a_track_per_property() {
        let number = |v: f64| {
            Value::Obj(p4k_formats::dcb::Obj {
                struct_name: "BuildingBlocks_FieldModifierNumber".into(),
                fields: vec![("value".into(), Value::Float(v))],
            })
        };
        let a = Looping {
            duration: 2.0,
            delay: 0.0,
            alternate: false,
            keys: vec![
                (0.0, "PosX".into(), number(10.0)),
                (1.0, "Alpha".into(), number(0.5)),
                (1.0, "Unknown".into(), number(1.0)),
            ],
        };
        let base = Base {
            pos: [4.0, 0.0],
            offset: [0.0, 0.0],
            turn: 0.0,
            fixed: [true, true],
            scale: 2.0,
        };
        let got = animation_json(&a, &base, &|_| None).unwrap();
        assert_eq!(
            got["tracks"],
            json!({"posX": [[0.0, 12.0]], "alpha": [[1.0, 0.5]]})
        );
    }

    #[test]
    fn a_ripple_is_passing_and_a_pulse_is_not() {
        assert!(shown_share(&[(0.0, 0.0), (0.4, 0.0), (0.51, 0.5), (0.51, 0.0)]) < PASSING_SHARE);
        assert!(shown_share(&[(0.0, 0.3), (0.1, 1.0), (0.99, 0.3)]) > PASSING_SHARE);
        assert_eq!(shown_share(&[]), 1.0);
    }

    #[test]
    fn a_prompt_said_twice_is_written_once() {
        let widget = |kind: &str, parent: i64| json!({"kind": kind, "parent": parent, "active": true, "label": {"key": "@a"}});
        let mut all = [
            widget(WIDGET_TEXT, 1),
            widget(WIDGET_TEXT_FIELD, 1),
            widget(WIDGET_TEXT_FIELD, 2),
        ];
        drop_doubled_texts(&mut all);
        assert_eq!(all.map(|w| w["active"] == true), [true, false, true]);
    }

    #[test]
    fn a_screen_of_an_entity_with_a_canvas_or_style_of_its_own_has_a_key_of_its_own() {
        assert_eq!(screen_key("Kiosk".into(), None, Some("a-b")), "Kiosk@a-b");
        assert_eq!(
            screen_key("Kiosk".into(), Some("c-d"), Some("a-b")),
            "Kiosk+c-d@a-b"
        );
        assert_eq!(screen_key("Kiosk".into(), None, None), "Kiosk");
    }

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
            fields: vec![
                ("color".into(), Value::Str("Base".into())),
                ("alpha".into(), Value::Float(0.5)),
            ],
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
        assert_eq!(
            (
                one["en"].as_str(),
                one["es"].as_str(),
                one["upper"].as_bool()
            ),
            (Some("Call"), Some("Llamar"), Some(true))
        );
        assert_eq!(
            label_of(Some(&props(PLACEHOLDER_KEY, true)), "label", &loc)["en"],
            ""
        );
        assert_eq!(
            label_of(Some(&props("@missing", true)), "label", &loc)["es"],
            ""
        );
        assert!(label_of(Some(&props("@a", false)), "label", &loc).is_null());
        assert!(label_of(None, "label", &loc).is_null());
    }

    #[test]
    fn only_a_plain_text_variable_gives_a_key() {
        let obj = |name: &str, binding: &str| {
            Value::Obj(p4k_formats::dcb::Obj {
                struct_name: name.into(),
                fields: vec![("binding".into(), Value::Str(binding.into()))],
            })
        };
        assert_eq!(
            variable_key(&obj(INPUT_LOCALIZED_VARIABLE, "place.name")),
            Some("place.name")
        );
        assert_eq!(
            variable_key(&obj(INPUT_STRING_VARIABLE, "other")),
            Some("other")
        );
        assert_eq!(variable_key(&obj(INPUT_STRING_VARIABLE, "")), None);
        assert_eq!(
            variable_key(&obj("BuildingBlocks_BindingsLocalizedFromBoolean", "x")),
            None
        );
        assert_eq!(variable_key(&Value::Null), None);
    }

    #[test]
    fn shapes_named_after_a_palette_colour_take_it() {
        let svg = r##"<svg><path id="colorstyle:Base_opacity:20" fill="#FFFFFF" d="M0"/><rect id="colorstyle_x3A_Accent1_opacity_x3A_50_0001" fill="none" stroke="#000" width="2"/><path fill="#111"/></svg>"##;
        let colour = |name: &str| {
            (name == "Base")
                .then_some([10.0, 20.0, 30.0, 1.0])
                .or((name == "Accent1").then_some([1.0, 2.0, 3.0, 1.0]))
        };
        assert_eq!(
            recolour_svg(svg, colour).unwrap(),
            r##"<svg><path id="colorstyle:Base_opacity:20" d="M0" fill="rgb(10,20,30)" fill-opacity="0.2"/><rect id="colorstyle_x3A_Accent1_opacity_x3A_50_0001" width="2" fill="none" stroke="rgb(1,2,3)" stroke-opacity="0.5"/><path fill="#111"/></svg>"##
        );
        assert_eq!(
            recolour_svg("<svg><path fill=\"#111\"/></svg>", colour),
            None
        );
    }

    #[test]
    fn a_size_carries_the_limits_its_widget_enables() {
        let size = |v: f32| {
            Value::Obj(p4k_formats::dcb::Obj {
                struct_name: "S".into(),
                fields: vec![
                    ("value".into(), Value::Float(v.into())),
                    ("behavior".into(), Value::Str("Percent".into())),
                ],
            })
        };
        let sizing = Value::Obj(p4k_formats::dcb::Obj {
            struct_name: "S".into(),
            fields: vec![
                ("enableMinWidth".into(), Value::Bool(true)),
                ("minWidth".into(), size(0.5)),
                ("enableMaxWidth".into(), Value::Bool(false)),
                ("maxWidth".into(), size(1.0)),
            ],
        });
        let got = with_limits(
            json!({"v": 0.0, "m": "Percent"}),
            Some(&sizing),
            "Width",
            1.0,
        );
        assert_eq!(
            got,
            json!({"v": 0.0, "m": "Percent", "min": {"v": 0.5, "m": "Percent"}})
        );
    }

    #[test]
    fn sizes_and_vectors_read_with_defaults() {
        let sz = Value::Obj(p4k_formats::dcb::Obj {
            struct_name: "S".into(),
            fields: vec![
                ("value".into(), Value::Float(0.5)),
                ("behavior".into(), Value::Str("Percent".into())),
            ],
        });
        assert_eq!(
            size_of(Some(&sz), None, None, 0.5),
            json!({"v": 0.5, "m": "Percent"})
        );
        assert_eq!(size_of(None, None, None, 1.0), json!({"v": 0.0, "m": ""}));
        // a style's value and behaviour win, and only fixed sizes are scaled
        assert_eq!(
            size_of(
                Some(&sz),
                Some(&Value::Float(200.0)),
                Some(&Value::Str("Fixed".into())),
                0.5
            ),
            json!({"v": 100.0, "m": "Fixed"})
        );
        assert_eq!(vec_of(None, ["x", "y"]), [0.0, 0.0]);
    }

    /// A DataCore with no structs and no records: enough for values that are given inline.
    pub(crate) fn empty_dcb() -> Dcb {
        let mut bytes = vec![0; 4096];
        bytes[4] = 8;
        Dcb::open(bytes).expect("an empty DataCore opens")
    }

    fn obj(name: &str, fields: &[(&str, Value)]) -> Value {
        Value::Obj(p4k_formats::dcb::Obj {
            struct_name: name.into(),
            fields: fields
                .iter()
                .map(|(k, v)| (k.to_string(), v.clone()))
                .collect(),
        })
    }

    #[test]
    fn style_conditions_look_at_the_widget_and_its_parents() {
        let d = empty_dcb();
        let all = [
            Face {
                kind: "WidgetCard",
                tags: vec![],
                parent: None,
            },
            Face {
                kind: "WidgetTextField",
                tags: vec![],
                parent: Some(0),
            },
        ];
        let kind = |k: &str| {
            obj(
                "BuildingBlocks_StyleSelectorConditionType",
                &[("type", Value::Str(k.into()))],
            )
        };
        let under = |name: &str, k: &str| {
            obj(
                &format!("{CONDITION_PREFIX}{name}"),
                &[("conditions", Value::List(vec![kind(k)]))],
            )
        };
        assert!(holds(&d, &kind("TextField"), &all[1], &all));
        assert!(!holds(&d, &kind("Card"), &all[1], &all));
        assert!(holds(&d, &under("Parent", "Card"), &all[1], &all));
        assert!(holds(&d, &under("Ancestor", "Card"), &all[1], &all));
        assert!(!holds(&d, &under("Parent", "Card"), &all[0], &all));
        assert!(!holds(&d, &obj("Unknown", &[]), &all[1], &all));
    }

    #[test]
    fn a_modifier_sets_its_field() {
        let d = empty_dcb();
        let mut out = Given::new();
        apply(
            &d,
            &obj(
                "BuildingBlocks_FieldModifierNumber",
                &[
                    ("field", Value::Str("Alpha".into())),
                    ("value", Value::Float(0.5)),
                ],
            ),
            &mut out,
        );
        let canvas = obj(
            "BuildingBlocks_FieldCanvasReferenceRecord",
            &[("value", Value::Str("x".into()))],
        );
        apply(
            &d,
            &obj(
                "BuildingBlocks_FieldModifierRecordRef",
                &[("field", canvas)],
            ),
            &mut out,
        );
        assert_eq!(
            (out.get("Alpha"), out.get("canvas")),
            (Some(&Value::Float(0.5)), Some(&Value::Str("x".into())))
        );
    }

    #[test]
    fn a_widget_bound_to_a_state_has_no_default() {
        let d = empty_dcb();
        let op = |widget: u32, input: Value| {
            let fields = [
                ("field", Value::Str("IsActive".into())),
                ("widget", Value::Weak(1, widget)),
                ("input", input),
            ];
            obj("BuildingBlocks_BindingsBooleanField", &fields)
        };
        let switch = obj(INPUT_TAG_SWITCH, &[("defaultValue", Value::Bool(true))]);
        let out = default_active(
            &d,
            &[op(1, switch), op(2, obj("Other", &[]))],
            &States::default(),
        );
        assert_eq!(
            (out.get(&(1, 1)), out.get(&(1, 2))),
            (Some(&Some(true)), Some(&None))
        );
    }

    #[test]
    fn a_recorded_state_replaces_the_state_the_machine_starts_in() {
        let str_ = |s: &str| Value::Str(s.into());
        let state = |name: &str| obj("S", &[("StateName", str_(name))]);
        let kind = |name: &str, states: &[&str]| {
            let list = states.iter().map(|s| state(s)).collect();
            obj(
                "T",
                &[
                    ("StateTypeName", str_(name)),
                    ("bindingsMethod", str_(METHOD_STATES)),
                    ("States", Value::List(list)),
                ],
            )
        };
        let types = vec![
            kind("Open", &["Shut", "Ajar", "Both"]),
            kind("Lock", &["Locked", "Both"]),
        ];
        let machine = obj("M", &[("StateTypes", Value::List(types))]);
        let hash = |name: &str| crc32_str(name);
        let states = States::of(
            &machine,
            &[hash("shut"), hash("locked"), hash("ajar"), hash("both"), 7],
        );
        // the last one of a type wins; a name of two types and a hash of no state say nothing
        assert_eq!(states.names["open"], "Ajar");
        assert_eq!(states.names["lock"], "Locked");
        assert!(States::of(&machine, &[]).names.is_empty());
        let (key, recorded) = recorded_of("Panel@guid~0000000a,zz,b");
        assert_eq!((key, recorded), ("Panel@guid", vec![10, 11]));
    }

    #[test]
    fn bindings_read_the_states_the_machine_starts_in() {
        let str_ = |s: &str| Value::Str(s.into());
        let state = |name: &str, tag: &str| {
            obj(
                "S",
                &[
                    ("StateName", str_(name)),
                    ("uiBindingsTag", Value::Ref(0, tag.into())),
                ],
            )
        };
        let kind = |name: &str, method: &str, start: Value| {
            obj(
                "T",
                &[
                    ("StateTypeName", str_(name)),
                    ("bindingsMethod", str_(method)),
                    ("DefaultState", start),
                ],
            )
        };
        let types = vec![
            kind("Power", "UiTag", state("Off", "a1")),
            kind("Login", METHOD_STATES, state("Out", "00")),
        ];
        let states = States::of(&obj("M", &[("StateTypes", Value::List(types))]), &[]);
        let read = |key: &str| {
            obj(
                "BuildingBlocks_BindingsStringVariable",
                &[("binding", str_(key))],
            )
        };
        let switch = |default: bool| {
            let fields = [
                ("defaultValue", Value::Bool(default)),
                ("exceptions", Value::List(vec![Value::Ref(1, "a1".into())])),
                ("input", read("Terminal/StateType.Power.TagGUID")),
            ];
            obj(INPUT_TAG_SWITCH, &fields)
        };
        assert_eq!(
            (states.value(&switch(false)), states.value(&switch(true))),
            (Some(true), Some(false))
        );
        let lower = [
            ("exceptions", Value::List(vec![Value::Ref(1, "a1".into())])),
            ("input", read("statetype.power.tagguid")),
        ];
        assert_eq!(states.value(&obj(INPUT_TAG_SWITCH, &lower)), Some(true));
        let flagged = |key: &str| obj(INPUT_FLAG, &[("binding", str_(key))]);
        assert_eq!(states.value(&flagged("state.Login.Out")), Some(true));
        assert_eq!(
            states.value(&flagged("Terminal/state.login.In")),
            Some(false)
        );
        let unknown = flagged("state.Bar.Done");
        assert_eq!(states.value(&unknown), None);
        let join = |name: &str, parts: [Value; 2]| {
            states.value(&obj(name, &[("inputs", Value::List(parts.to_vec()))]))
        };
        assert_eq!(
            join(INPUT_AND, [switch(true), unknown.clone()]),
            Some(false)
        );
        assert_eq!(join(INPUT_AND, [switch(false), unknown.clone()]), None);
        assert_eq!(join(INPUT_OR, [switch(false), unknown.clone()]), Some(true));
        assert_eq!(join(INPUT_OR, [switch(true), switch(true)]), Some(false));
        assert_eq!(
            states.value(&obj(INPUT_INVERT, &[("input", switch(true))])),
            Some(true)
        );
    }

    #[test]
    fn a_text_switch_picks_the_idle_case() {
        let flag_of = |name: &str| obj(INPUT_FLAG, &[("binding", Value::Str(name.into()))]);
        let count = |yes: f64, name: &str| {
            obj(
                INPUT_NUMBER_OF_FLAG,
                &[
                    ("isTrue", Value::Float(yes)),
                    ("isFalse", Value::Float(0.0)),
                    ("input", flag_of(name)),
                ],
            )
        };
        let sum = obj(
            INPUT_ARITHMETIC,
            &[
                ("type", Value::Str(ADD.into())),
                ("amount", Value::Float(5.0)),
                ("inputL", count(0.0, "state.a.ready")),
                ("inputR", count(1.0, "state.a.cycling")),
            ],
        );
        let case = |first: f64, second: &str| {
            obj(
                "Pair",
                &[
                    ("first", Value::Float(first)),
                    ("second", Value::Str(second.into())),
                ],
            )
        };
        let switch = obj(
            INPUT_TEXT_SWITCH,
            &[
                ("input", sum),
                ("defaultValue", Value::Str("@none".into())),
                (
                    "values",
                    Value::List(vec![case(0.0, "@go"), case(1.0, "@busy")]),
                ),
            ],
        );
        let states = States::default();
        assert_eq!(states.switched_text(&switch), Some("@go"));
        assert_eq!(states.value(&flag_of("ui_HideDoorButton")), Some(false));
        assert_eq!(states.value(&flag_of("ui_HideLockControls")), None);
    }

    #[test]
    fn a_designers_helper_is_one_that_is_not_exported_and_named_so() {
        assert!(
            is_helper("_debug", false)
                && is_helper("REF___Magenta", false)
                && is_helper("Debug Edge", false)
        );
        assert!(!is_helper("_debug", true) && !is_helper("Tote Bag Base", false));
    }

    #[test]
    fn a_new_sized_box_around_a_larger_one_fills_its_parent() {
        let size = |v: f32| {
            obj(
                "S",
                &[
                    ("value", Value::Float(v.into())),
                    ("behavior", Value::Str("Fixed".into())),
                ],
            )
        };
        let boxed = |v: f32| {
            obj(
                "W",
                &[(
                    "sizing",
                    obj("S", &[("width", size(v)), ("height", size(v))]),
                )],
            )
        };
        let items = [boxed(64.0), boxed(500.0)];
        let face = |parent| Face {
            kind: WIDGET_DISPLAY,
            tags: vec![],
            parent,
        };
        let faces = [face(None), face(Some(0))];
        assert!(holds_a_larger_box(&items, &faces, 0));
        assert!(!holds_a_larger_box(&items, &faces, 1));
        assert!(!holds_a_larger_box(&[boxed(64.0), boxed(8.0)], &faces, 0));
    }

    #[test]
    fn choices_of_one_sheet_are_those_only_the_game_switches() {
        let of = |image: &str| obj("W", &[("imagePath", Value::Str(image.into()))]);
        let items = [of("a"), of("a"), of("b"), of("a")];
        let face = || Face {
            kind: WIDGET_IMAGE,
            tags: vec![],
            parent: None,
        };
        let faces = [face(), face(), face(), face()];
        assert_eq!(
            alternatives(&items, &faces, |n| n < 3),
            HashSet::from([0, 1])
        );
    }

    #[test]
    fn a_debug_text_marks_what_holds_it() {
        let text_of = |k: &str| obj("W", &[("locString", Value::Str(k.into()))]);
        let face = |parent| Face {
            kind: WIDGET_TEXT,
            tags: vec![],
            parent,
        };
        let items = [
            text_of(""),
            text_of(""),
            text_of("@a_DEBUG_1"),
            text_of("@b"),
        ];
        let faces = [face(None), face(Some(0)), face(Some(1)), face(None)];
        assert_eq!(debug_holders(&items, &faces), HashSet::from([0, 1]));
    }

    #[test]
    fn a_screen_with_nothing_to_draw_is_none() {
        let mut all = [widget("Root", -1, false), widget("Picture", 0, true)];
        assert!(draws_something(&all));
        all[0]["active"] = json!(false);
        assert!(!draws_something(&all));
        assert!(!draws_something(&[widget("Box", -1, false)]));
    }
}
